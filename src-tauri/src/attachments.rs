//! Файлы к сообщению. Агент получает путь самого файла, а к себе MADE кладёт только то,
//! у чего своего места нет: картинку из буфера и снимок из временной папки macOS.

use std::{
    env, fs,
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    thread,
    time::{Duration, SystemTime},
};

use objc2::ClassType;
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSPasteboard, NSPasteboardType, NSPasteboardTypePNG,
    NSPasteboardTypeString, NSPasteboardTypeTIFF,
};
use objc2_foundation::{
    NSArray, NSData, NSDate, NSDateFormatter, NSDictionary, NSLocale, NSString, NSURL,
};

use serde::Serialize;

use crate::{
    error::Result,
    strings::{say, t},
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const KEEP: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// Что нашлось в буфере обмена.
#[derive(Debug, PartialEq)]
pub enum Clipboard {
    Files(Vec<PathBuf>),
    /// Байты картинки. `png`: уже в нужном формате.
    Image {
        bytes: Vec<u8>,
        png: bool,
    },
    /// Пусто или текст: его вставит само поле.
    Other,
}

/// Что приложить к сообщению (`Found` в `src/api.ts`).
#[derive(Debug, PartialEq, Serialize)]
pub struct Found {
    paths: Vec<PathBuf>,
    /// Что приложить не вышло и почему.
    problem: Option<String>,
}

/// Файлы важнее всего, текст важнее картинки: у таблиц и страниц картинка лишь его снимок.
fn choose(
    files: Vec<PathBuf>,
    has_text: bool,
    image: impl FnOnce() -> Option<(Vec<u8>, bool)>,
) -> Clipboard {
    if !files.is_empty() {
        return Clipboard::Files(files);
    }
    if has_text {
        return Clipboard::Other;
    }
    match image() {
        Some((bytes, png)) => Clipboard::Image { bytes, png },
        None => Clipboard::Other,
    }
}

/// Только из главного потока и только по ⌘V.
pub fn read_clipboard() -> Clipboard {
    read(&NSPasteboard::generalPasteboard())
}

fn read(board: &NSPasteboard) -> Clipboard {
    // SAFETY: константы AppKit, живут всё время работы.
    let (string, png, tiff) = unsafe {
        (
            NSPasteboardTypeString,
            NSPasteboardTypePNG,
            NSPasteboardTypeTIFF,
        )
    };
    let has = |kind: &NSPasteboardType| {
        board
            .availableTypeFromArray(&NSArray::from_slice(&[kind]))
            .is_some()
    };
    choose(file_paths(board), has(string), || {
        // Картинка с iPhone приходит через общий буфер в JPEG или HEIC.
        let (jpeg, heic) = (
            NSString::from_str("public.jpeg"),
            NSString::from_str("public.heic"),
        );
        let kind = [png, tiff, &*jpeg, &*heic]
            .into_iter()
            .find(|kind| has(kind))?;
        Some((board.dataForType(kind)?.to_vec(), kind == png))
    })
}

fn file_paths(board: &NSPasteboard) -> Vec<PathBuf> {
    // SAFETY: читаем объекты NSURL без дополнительных настроек.
    let urls = unsafe {
        board.readObjectsForClasses_options(&NSArray::from_slice(&[NSURL::class()]), None)
    };
    let Some(urls) = urls else { return vec![] };
    urls.iter()
        .filter_map(|url| url.downcast::<NSURL>().ok())
        .filter(|url| url.isFileURL())
        // Finder кладёт ссылку на номер файла, путь из неё нужно получить отдельно.
        .filter_map(|url| url.filePathURL()?.path())
        .map(|path| path.to_string().into())
        .collect()
}

fn to_png(bytes: &[u8]) -> Option<Vec<u8>> {
    let image = NSBitmapImageRep::imageRepWithData(&NSData::with_bytes(bytes))?;
    // SAFETY: настроек нет, значит, и неверных типов в них тоже.
    let png = unsafe {
        image.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    };
    Some(png?.to_vec())
}

/// Папка для того, у чего нет своего места на диске.
#[derive(Clone)]
pub struct Pasted {
    dir: PathBuf,
    temp: PathBuf,
}

impl Pasted {
    pub fn new(data: &Path) -> Self {
        Self {
            dir: data.join("pasted"),
            temp: env::temp_dir(),
        }
    }

    pub fn save(&self, found: Clipboard) -> Result<Found> {
        let bytes = match found {
            Clipboard::Files(paths) => return Ok(self.take(paths)),
            Clipboard::Other => return Ok(self.take(vec![])),
            Clipboard::Image { bytes, png: true } => bytes,
            Clipboard::Image { bytes, png: false } => to_png(&bytes).ok_or(t(
                "Не получилось прочитать картинку из буфера обмена",
                "Couldn't read the image from the clipboard",
            ))?,
        };
        let path = self.write(&format!("image-{}.png", stamp()), &mut &bytes[..]);
        let path = path.map_err(|e| {
            say!(
                "Не получилось сохранить картинку из буфера обмена. {e}",
                "Couldn't save the image from the clipboard. {e}"
            )
        })?;
        Ok(Found {
            paths: vec![path],
            problem: None,
        })
    }

    /// Пути брошенных файлов. Снимок, который тащат прямо с угла экрана, лежит во временной
    /// папке, и macOS скоро его уберёт, поэтому такой файл копируем. Остальные не трогаем.
    /// Пропавший файл не мешает приложить остальные.
    pub fn take(&self, paths: Vec<PathBuf>) -> Found {
        let (mut kept, mut lost) = (vec![], Vec::<String>::new());
        let mut reason = String::new();
        for path in paths {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            match self.settle(path) {
                Ok(path) => kept.push(path),
                Err(e) => {
                    lost.push(name);
                    reason = e.to_string();
                }
            }
        }
        let lost = lost.join(", ");
        Found {
            paths: kept,
            problem: (!lost.is_empty()).then(|| {
                say!(
                    "Не приложено, временный файл не сохранился: {lost}. {reason}",
                    "Not attached, the temporary file could not be kept: {lost}. {reason}"
                )
            }),
        }
    }

    fn settle(&self, path: PathBuf) -> io::Result<PathBuf> {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.into());
        // У исчезнувшего файла настоящий путь уже не узнать, поэтому сверяем и как есть.
        let temporary = path.starts_with(&self.temp) || real(&path).starts_with(real(&self.temp));
        if !temporary || path.is_dir() {
            return Ok(path);
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        self.write(&name, &mut fs::File::open(&path)?)
    }

    fn write(&self, name: &str, from: &mut dyn io::Read) -> io::Result<PathBuf> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)?;
        if !self.is_own() {
            return Err(io::Error::other(t(
                "Папка pasted в данных MADE заменена ссылкой, туда MADE не пишет",
                "The pasted folder in MADE's data is a link, MADE won't write there",
            )));
        }
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700))?;
        self.clean();
        let (path, mut file) = self.create(name)?;
        let done = io::copy(from, &mut file).and_then(|_| file.flush());
        if let Err(e) = done {
            let _ = fs::remove_file(&path);
            return Err(e);
        }
        Ok(path)
    }

    /// Прежний файл с таким же именем агент мог ещё не прочитать.
    fn create(&self, name: &str) -> io::Result<(PathBuf, fs::File)> {
        let plain = Path::new(name);
        let stem = plain.file_stem().unwrap_or_default().to_string_lossy();
        let tail = plain
            .extension()
            .map(|e| format!(".{}", e.to_string_lossy()))
            .unwrap_or_default();
        let mut path = self.dir.join(name);
        for n in 2.. {
            let file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path);
            match file {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                file => return Ok((path, file?)),
            }
            path = self.dir.join(format!("{stem} {n}{tail}"));
        }
        unreachable!("свободный номер найдётся")
    }

    /// Ссылка на месте папки увела бы удаление и права в чужое место.
    fn is_own(&self) -> bool {
        fs::symlink_metadata(&self.dir).is_ok_and(|m| m.is_dir())
    }

    /// MADE работает неделями, одной уборки при запуске мало.
    pub fn keep_clean(&self) {
        let pasted = self.clone();
        thread::spawn(move || loop {
            pasted.clean();
            thread::sleep(DAY);
        });
    }

    /// Убирает то, что лежит дольше недели.
    fn clean(&self) {
        if !self.is_own() {
            return;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return;
        };
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let old = entry.metadata().is_ok_and(|m| {
                let age = m.modified().ok().and_then(|at| now.duration_since(at).ok());
                m.is_file() && age.is_some_and(|age| age > KEEP)
            });
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Местное время: по нему человек узнаёт свой снимок.
fn stamp() -> String {
    let format = NSDateFormatter::new();
    format.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(
        &NSString::from_str("en_US_POSIX"),
    )));
    format.setDateFormat(Some(&NSString::from_str("yyyy-MM-dd-HHmmss")));
    format.stringFromDate(&NSDate::now()).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Своя папка вместо данных MADE и вместо временной папки macOS.
    fn folder(name: &str) -> (PathBuf, Pasted) {
        let root = env::temp_dir().join(format!("made-files-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("temp")).unwrap();
        let pasted = Pasted {
            dir: root.join("pasted"),
            temp: root.join("temp"),
        };
        (root, pasted)
    }

    fn tiff() -> Vec<u8> {
        // Одна белая точка: заголовок, точка и восемь полей.
        let mut bytes = b"II*\0\x0a\0\0\0\xff\0\x08\0".to_vec();
        for (tag, value) in [
            (256u16, 1u32),
            (257, 1),
            (258, 8),
            (259, 1),
            (262, 1),
            (273, 8),
            (278, 1),
            (279, 1),
        ] {
            bytes.extend(tag.to_le_bytes());
            bytes.extend(4u16.to_le_bytes());
            bytes.extend(1u32.to_le_bytes());
            bytes.extend(value.to_le_bytes());
        }
        bytes.extend([0; 4]);
        bytes
    }

    #[test]
    fn files_win_over_text_and_text_over_image() {
        let image = || Some((vec![1], true));
        let files = vec![PathBuf::from("/a")];
        assert_eq!(
            choose(files.clone(), true, image),
            Clipboard::Files(files.clone())
        );
        assert_eq!(choose(vec![], true, image), Clipboard::Other);
        let found = Clipboard::Image {
            bytes: vec![1],
            png: true,
        };
        assert_eq!(choose(vec![], false, image), found);
        assert_eq!(choose(vec![], false, || None), Clipboard::Other);
    }

    /// Частный буфер: общий, где лежит то, что скопировал человек, не трогаем.
    #[test]
    fn reads_a_real_pasteboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        assert_eq!(read(&board), Clipboard::Other);

        let odd = env::temp_dir().join(format!("made, «файл» it's {}", std::process::id()));
        fs::write(&odd, "").unwrap();
        board.clearContents();
        let url = NSURL::fileURLWithPath(&NSString::from_str(&odd.to_string_lossy()));
        let kind = NSString::from_str("public.file-url");
        board.setString_forType(&url.absoluteString().unwrap(), &kind);
        // SAFETY: константы AppKit.
        let (string, tiff_kind) = unsafe { (NSPasteboardTypeString, NSPasteboardTypeTIFF) };
        board.setString_forType(&NSString::from_str("имя"), string);
        let Clipboard::Files(found) = read(&board) else {
            panic!("файл не найден");
        };
        assert_eq!(
            found[0].canonicalize().unwrap(),
            odd.canonicalize().unwrap()
        );
        fs::remove_file(&odd).unwrap();

        board.clearContents();
        board.setData_forType(Some(&NSData::with_bytes(&tiff())), tiff_kind);
        let (root, pasted) = folder("board");
        let saved = pasted.save(read(&board)).unwrap().paths;
        board.setString_forType(&NSString::from_str("текст"), string);
        assert_eq!(read(&board), Clipboard::Other);
        // SAFETY: буфер больше не нужен никому.
        unsafe {
            let _: () = objc2::msg_send![&*board, releaseGlobally];
        }

        assert!(fs::read(&saved[0]).unwrap().starts_with(b"\x89PNG"));
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&pasted.dir), mode(&saved[0])), (0o700, 0o600));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copies_only_temporary_files() {
        let (root, pasted) = folder("take");
        let (own, shot) = (root.join("own.txt"), root.join("temp/Снимок.png"));
        fs::write(&own, "своё").unwrap();
        fs::write(&shot, "снимок").unwrap();
        let taken = pasted
            .take(vec![
                own.clone(),
                shot.clone(),
                shot.clone(),
                root.join("temp"),
            ])
            .paths;
        let expected = [
            own,
            pasted.dir.join("Снимок.png"),
            pasted.dir.join("Снимок 2.png"),
            root.join("temp"),
        ];
        assert_eq!(taken, expected);
        fs::remove_file(&shot).unwrap();
        assert_eq!(fs::read_to_string(&taken[1]).unwrap(), "снимок");
        // Исчезнувший снимок назван, остальное приложено.
        let found = pasted.take(vec![shot, root.join("own.txt")]);
        assert_eq!(found.paths, [root.join("own.txt")]);
        assert!(found.problem.unwrap().contains("Снимок.png"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn keeps_saved_files_for_a_week() {
        let (root, pasted) = folder("clean");
        let old = pasted.write("old.png", &mut &b"1"[..]).unwrap();
        let fresh = pasted.write("fresh.png", &mut &b"2"[..]).unwrap();
        let age = |path: &Path, days: u32| {
            let file = fs::File::options().write(true).open(path).unwrap();
            file.set_modified(SystemTime::now() - DAY * days).unwrap();
        };
        age(&old, 8);
        age(&fresh, 6);
        pasted.write("new.png", &mut &b"3"[..]).unwrap();
        assert!(!old.exists() && fresh.exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_link_instead_of_the_folder_is_not_used() {
        let (root, pasted) = folder("link");
        let other = root.join("other");
        fs::create_dir(&other).unwrap();
        fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
        let old = other.join("old.txt");
        fs::write(&old, "").unwrap();
        let file = fs::File::options().write(true).open(&old).unwrap();
        file.set_modified(SystemTime::now() - DAY * 30).unwrap();
        std::os::unix::fs::symlink(&other, &pasted.dir).unwrap();
        pasted.clean();
        assert!(pasted.write("a.png", &mut &b"1"[..]).is_err());
        let mode = fs::metadata(&other).unwrap().permissions().mode() & 0o777;
        assert!(old.exists() && mode == 0o755);
        fs::remove_dir_all(root).unwrap();
    }
}
