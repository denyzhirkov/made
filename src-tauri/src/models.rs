//! Модели распознавания: выбор человека и файлы на диске. Скачиваются только по его
//! просьбе. Качает системный curl, сумму считает системный shasum.

use crate::strings::{say, t};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{error::Result, job::Job};

const PROGRESS_EVERY: Duration = Duration::from_millis(200);
/// Так начинаются имена файлов, занятых распознаванием.
const IN_USE: &str = "in-use-";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Id {
    Tiny,
    Whisper,
    Gigaam,
}

pub struct Source {
    pub id: Id,
    pub file: &'static str,
    pub url: &'static str,
    /// Сумма и размер того, что скачивается.
    pub sha256: &'static str,
    pub download: u64,
    /// Размер готового файла. Отличается, если скачивается архив gzip.
    pub size: u64,
}

impl Source {
    fn share(&self, bytes: u64) -> f64 {
        (bytes as f64 / self.download as f64).min(1.)
    }
}

/// Хранится между запусками.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub chosen: Option<Id>,
    pub asked: bool,
}

/// `VoiceFile` в `src/api.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Status {
    Missing,
    Loading { done: f64 },
    Ready,
    Failed { message: String },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Model {
    id: Id,
    megabytes: u64,
    file: Status,
}

/// `Voice` в `src/api.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Overview {
    models: Vec<Model>,
    #[serde(flatten)]
    choice: Choice,
}

/// Что модели сообщают наружу.
pub trait Outside: Send + Sync + 'static {
    fn save(&self, choice: Choice) -> Result<()>;
    fn on_change(&self, overview: Overview);
}

pub struct Models {
    dir: PathBuf,
    /// В порядке показа.
    sources: &'static [Source],
    outside: Box<dyn Outside>,
    /// Выбор, отмена и удаление идут по одному.
    acting: Mutex<()>,
    state: Mutex<State>,
}

struct State {
    choice: Choice,
    loading: Option<Loading>,
    thread: Option<JoinHandle<()>>,
    failed: Option<(Id, String)>,
}

struct Loading {
    id: Id,
    job: Arc<Job>,
    done: f64,
    /// Когда окно последний раз узнало о ходе.
    told: Instant,
}

/// Файл модели на время распознавания: вторая ссылка на него переживёт удаление модели.
pub struct Borrowed {
    pub id: Id,
    pub path: PathBuf,
}

impl Drop for Borrowed {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Models {
    pub fn new(
        dir: PathBuf,
        sources: &'static [Source],
        choice: Choice,
        outside: Box<dyn Outside>,
    ) -> Self {
        // Ссылки от прошлого запуска держали бы место на диске и после удаления модели.
        for entry in fs::read_dir(&dir).into_iter().flatten().flatten() {
            if entry.file_name().to_string_lossy().starts_with(IN_USE) {
                let _ = fs::remove_file(entry.path());
            }
        }
        Self {
            dir,
            sources,
            outside,
            acting: Mutex::default(),
            state: Mutex::new(State {
                choice,
                loading: None,
                thread: None,
                failed: None,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    fn source(&self, id: Id) -> &Source {
        let mut all = self.sources.iter();
        all.find(|s| s.id == id).expect("в таблице есть все модели")
    }

    fn path(&self, source: &Source) -> PathBuf {
        self.dir.join(source.file)
    }

    fn part(&self, source: &Source) -> PathBuf {
        self.dir.join(format!("{}.part", source.file))
    }

    fn unpacked(&self, source: &Source) -> PathBuf {
        self.dir.join(format!("{}.unpacked", source.file))
    }

    /// Имя без `.part` файл получает только после сверки суммы.
    fn ready(&self, source: &Source) -> bool {
        size(&self.path(source)) == source.size
    }

    pub fn overview(&self) -> Overview {
        let state = self.lock();
        let status = |source: &Source| match (&state.loading, &state.failed) {
            (Some(l), _) if l.id == source.id => Status::Loading { done: l.done },
            _ if self.ready(source) => Status::Ready,
            (_, Some((id, message))) if *id == source.id => Status::Failed {
                message: message.clone(),
            },
            _ => Status::Missing,
        };
        let models = self.sources.iter().map(|source| Model {
            id: source.id,
            megabytes: source.download / 1_000_000,
            file: status(source),
        });
        Overview {
            models: models.collect(),
            choice: state.choice,
        }
    }

    fn changed(&self) {
        self.outside.on_change(self.overview());
    }

    /// Какой моделью распознавать: выбранной, а пока её нет, другой скачанной.
    fn usable(&self) -> Option<&Source> {
        let chosen = self.lock().choice.chosen;
        chosen
            .map(|id| self.source(id))
            .into_iter()
            .chain(self.sources)
            .find(|source| self.ready(source))
    }

    pub fn any_ready(&self) -> bool {
        self.usable().is_some()
    }

    /// `None`, если ни одной модели нет.
    pub fn borrow(&self) -> Result<Option<Borrowed>> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let Some(source) = self.usable() else {
            return Ok(None);
        };
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = self.dir.join(format!("{IN_USE}{n}-{}", source.file));
        fs::hard_link(self.path(source), &path)?;
        Ok(Some(Borrowed {
            id: source.id,
            path,
        }))
    }

    fn set_choice(&self, choice: Choice) -> Result<()> {
        self.outside.save(choice)?;
        self.lock().choice = choice;
        Ok(())
    }

    /// Запоминает выбор и начинает скачивание, если файла нет. Скачивание другой модели
    /// прекращает. `None`: человек отложил выбор, прежний остаётся.
    pub fn choose(self: &Arc<Self>, id: Option<Id>) -> Result<()> {
        let _turn = lock(&self.acting);
        let before = self.lock().choice;
        self.set_choice(Choice {
            chosen: id.or(before.chosen),
            asked: true,
        })?;
        if let Some(id) = id {
            let loading = self.lock().loading.as_ref().map(|l| l.id);
            if loading.is_some_and(|other| other != id) {
                self.stop_loading();
            }
            if loading != Some(id) && !self.ready(self.source(id)) {
                self.start_loading(id);
            }
        }
        self.changed();
        Ok(())
    }

    fn start_loading(self: &Arc<Self>, id: Id) {
        let source = self.source(id);
        let job = Arc::new(Job::default());
        let mut state = self.lock();
        state.failed = None;
        state.loading = Some(Loading {
            id,
            job: job.clone(),
            done: source.share(size(&self.part(source))),
            told: Instant::now(),
        });
        let models = self.clone();
        state.thread = Some(thread::spawn(move || {
            let result = models.fetch(models.source(id), &job);
            {
                let mut state = models.lock();
                state.loading = None;
                state.failed = result
                    .err()
                    .filter(|_| !job.stopped())
                    .map(|e| (id, e.message));
            }
            models.changed();
        }));
    }

    /// Скачанное остаётся для продолжения.
    pub fn cancel(&self) {
        let _turn = lock(&self.acting);
        self.stop_loading();
    }

    fn stop_loading(&self) {
        self.kill();
        let thread = self.lock().thread.take();
        if let Some(thread) = thread {
            let _ = thread.join();
        }
    }

    /// Для выхода из приложения: завершает curl и не ждёт.
    pub fn kill(&self) {
        let job = self.lock().loading.as_ref().map(|l| l.job.clone());
        if let Some(job) = job {
            job.stop();
        }
    }

    pub fn remove(&self, id: Id) -> Result<()> {
        let _turn = lock(&self.acting);
        if self.lock().loading.as_ref().is_some_and(|l| l.id == id) {
            self.stop_loading();
        }
        let source = self.source(id);
        for path in [self.path(source), self.part(source), self.unpacked(source)] {
            match fs::remove_file(path) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    return Err(say!(
                        "Не удалось удалить модель: {e}",
                        "Couldn't delete the model: {e}"
                    )
                    .into())
                }
                _ => {}
            }
        }
        let choice = {
            let mut state = self.lock();
            if state
                .failed
                .as_ref()
                .is_some_and(|(failed, _)| *failed == id)
            {
                state.failed = None;
            }
            state.choice
        };
        if choice.chosen == Some(id) {
            let other = self.sources.iter().find(|s| self.ready(s)).map(|s| s.id);
            self.set_choice(Choice {
                chosen: other,
                ..choice
            })?;
        }
        self.changed();
        Ok(())
    }

    fn fetch(&self, source: &Source, job: &Job) -> Result<()> {
        let part = self.part(source);
        if let Some(dir) = part.parent() {
            fs::create_dir_all(dir).map_err(disk)?;
        }
        if size(&part) > source.download {
            fs::remove_file(&part).map_err(disk)?;
        }
        if size(&part) < source.download {
            self.load(source, job, &part)?;
        }
        if checksum(job, &part)? != source.sha256 {
            fs::remove_file(&part).map_err(disk)?;
            return Err(t(
                "Модель скачалась с ошибкой. Попробуй скачать заново",
                "The model was damaged in transit. Try downloading it again",
            )
            .into());
        }
        if source.download == source.size {
            return fs::rename(&part, self.path(source)).map_err(disk);
        }
        let unpacked = self.unpacked(source);
        let done = unpack(job, &part, &unpacked).and_then(|()| {
            if size(&unpacked) != source.size {
                return Err(t(
                    "Не удалось распаковать модель. Попробуй ещё раз",
                    "Couldn't unpack the model. Try again",
                )
                .into());
            }
            fs::rename(&unpacked, self.path(source)).map_err(disk)
        });
        // Архив цел, поэтому после неудачи повтор обойдётся без скачивания.
        let _ = fs::remove_file(if done.is_ok() { &part } else { &unpacked });
        done
    }

    /// Пишем файл сами, а не отдаём curl: видно ход, а если приложение упадёт,
    /// curl завершится, потому что писать станет некуда.
    fn load(&self, source: &Source, job: &Job, part: &Path) -> Result<()> {
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(part)
            .map_err(disk)?;
        let mut have = size(part);
        // `-q`: чужой ~/.curlrc мог бы добавить в запрос лишнее.
        let mut command = Command::new("/usr/bin/curl");
        command
            .args(["-q", "--fail", "--location", "--silent"])
            .args(["--connect-timeout", "20"])
            .args(["--speed-limit", "1", "--speed-time", "60"]);
        if have > 0 {
            command.args(["--continue-at", &have.to_string()]);
        }
        let (_, mut body) = job.spawn(command.arg("--").arg(source.url), Stdio::null())?;
        let mut buf = vec![0; 256 * 1024];
        let copied = loop {
            match body.read(&mut buf) {
                Ok(0) => break Ok(()),
                Ok(n) => {
                    if let Err(e) = file.write_all(&buf[..n]) {
                        break Err(disk(e));
                    }
                    have += n as u64;
                    self.progress(source, have);
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => break Err(e.into()),
            }
        };
        let status = job.wait(copied.is_ok())?;
        copied?;
        if status.success() {
            return Ok(());
        }
        if !job.stopped() {
            eprintln!("модель не скачалась: curl, {status}");
        }
        Err(match status.code() {
            Some(22) => t(
                "Сервер не отдал модель. Попробуй позже",
                "The server didn't return the model. Try later",
            ),
            Some(33) => {
                // Сервер не умеет продолжать: иначе повтор упирался бы в то же самое.
                fs::remove_file(part).map_err(disk)?;
                t(
                    "Продолжить скачивание не вышло. Попробуй начать заново",
                    "Couldn't resume the download. Try starting over",
                )
            }
            _ => t(
                "Скачивание прервалось. Проверь интернет и попробуй ещё раз",
                "The download was interrupted. Check your connection and try again",
            ),
        }
        .into())
    }

    fn progress(&self, source: &Source, have: u64) {
        {
            let mut state = self.lock();
            let Some(loading) = &mut state.loading else {
                return;
            };
            loading.done = source.share(have);
            if loading.told.elapsed() < PROGRESS_EVERY {
                return;
            }
            loading.told = Instant::now();
        }
        self.changed();
    }
}

fn size(path: &Path) -> u64 {
    fs::metadata(path).map_or(0, |m| m.len())
}

fn disk(e: io::Error) -> crate::error::Error {
    match e.kind() {
        io::ErrorKind::StorageFull => t(
            "На диске не хватает места для модели",
            "Not enough disk space for the model",
        )
        .into(),
        _ => say!(
            "Не удалось сохранить модель: {e}",
            "Couldn't save the model: {e}"
        )
        .into(),
    }
}

fn checksum(job: &Job, path: &Path) -> Result<String> {
    // Через вход, а не по имени: так путь ни в каком виде не попадёт в вывод.
    let mut shasum = Command::new("/usr/bin/shasum");
    let (_, mut stdout) = job.spawn(shasum.args(["-a", "256"]), File::open(path)?)?;
    let mut out = String::new();
    let read = stdout.read_to_string(&mut out);
    if !job.wait(read.is_ok())?.success() {
        return Err(t(
            "Не удалось проверить модель. Попробуй ещё раз",
            "Couldn't verify the model. Try again",
        )
        .into());
    }
    Ok(out.split_whitespace().next().unwrap_or_default().into())
}

fn unpack(job: &Job, from: &Path, to: &Path) -> Result<()> {
    let mut gunzip = Command::new("/usr/bin/gunzip");
    let (_, mut stdout) = job.spawn(gunzip.arg("-c"), File::open(from)?)?;
    let written = File::create(to).and_then(|mut file| io::copy(&mut stdout, &mut file));
    let status = job.wait(written.is_ok())?;
    written.map_err(disk)?;
    if !status.success() {
        return Err(t(
            "Не удалось распаковать модель. Попробуй ещё раз",
            "Couldn't unpack the model. Try again",
        )
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        env,
        io::{BufRead, BufReader},
        net::TcpListener,
        process,
        sync::atomic::{AtomicU32, Ordering::SeqCst},
        time::{Duration, Instant},
    };

    use super::{Id::*, *};

    const BODY: &[u8] = &[7; 300_000];
    const BODY_SHA: &str = "08f166476de183f7a1b2874d544d37912aaf8d19b92013e1aafe233ba231024a";

    const GZIP: &[u8] = &[
        31, 139, 8, 0, 0, 0, 0, 0, 2, 255, 187, 176, 231, 194, 190, 11, 91, 46, 108, 189, 176, 251,
        98, 15, 0, 88, 158, 3, 38, 12, 0, 0, 0,
    ];

    /// Отдаёт `BODY` с нужного места. `stall` — замереть после стольких байт.
    fn server(stall: Option<usize>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/m.bin", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let head: Vec<String> = BufReader::new(stream.try_clone().unwrap())
                    .lines()
                    .map(|l| l.unwrap())
                    .take_while(|l| !l.is_empty())
                    .collect();
                let from = head
                    .iter()
                    .find_map(|l| l.strip_prefix("Range: bytes=")?.strip_suffix('-'))
                    .map_or(0, |n| n.parse().unwrap());
                seen.lock().unwrap().push(head.join("\n"));
                let status = if from > 0 {
                    format!(
                        "206 Partial Content\r\nContent-Range: bytes {from}-{}/{}",
                        BODY.len() - 1,
                        BODY.len()
                    )
                } else {
                    "200 OK".into()
                };
                let left = &BODY[from..];
                write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    left.len()
                )
                .unwrap();
                let _ = stream.write_all(&left[..stall.unwrap_or(left.len())]);
                if stall.is_some() {
                    // Ждём, пока curl закроет соединение.
                    let _ = stream.read(&mut [0]);
                }
            }
        });
        (url, requests)
    }

    #[derive(Default)]
    struct Seen {
        saved: Mutex<Vec<Choice>>,
        events: Mutex<Vec<Overview>>,
    }

    impl Outside for Arc<Seen> {
        fn save(&self, choice: Choice) -> Result<()> {
            self.saved.lock().unwrap().push(choice);
            Ok(())
        }
        fn on_change(&self, overview: Overview) {
            self.events.lock().unwrap().push(overview);
        }
    }

    /// Все модели отдаёт один адрес, сумма первой настраивается.
    fn models(url: String, sha256: &'static str) -> (Arc<Models>, Arc<Seen>) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "made-models-{}-{}",
            process::id(),
            NEXT.fetch_add(1, SeqCst)
        );
        let url: &'static str = url.leak();
        let source = |id, file, sha256| Source {
            id,
            file,
            url,
            sha256,
            download: BODY.len() as u64,
            size: BODY.len() as u64,
        };
        let sources = vec![
            source(Whisper, "w.bin", sha256),
            source(Gigaam, "g.gguf", BODY_SHA),
        ];
        let seen = Arc::new(Seen::default());
        let dir = env::temp_dir().join(name).join("models");
        let models = Models::new(
            dir,
            sources.leak(),
            Choice::default(),
            Box::new(seen.clone()),
        );
        (Arc::new(models), seen)
    }

    fn status(models: &Models, id: Id) -> Status {
        let overview = models.overview();
        let model = overview.models.into_iter().find(|m| m.id == id);
        model.unwrap().file
    }

    fn chosen(models: &Models) -> Option<Id> {
        models.overview().choice.chosen
    }

    fn until(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(10), "не дождались");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn finish(models: &Arc<Models>, id: Id) -> Status {
        models.choose(Some(id)).unwrap();
        until(|| !matches!(status(models, id), Status::Loading { .. }));
        status(models, id)
    }

    #[test]
    fn chosen_model_is_downloaded_once_and_the_choice_is_saved() {
        let (url, requests) = server(None);
        let (models, seen) = models(url, BODY_SHA);
        assert!(!models.any_ready() && models.borrow().unwrap().is_none());
        models.choose(None).unwrap();
        assert_eq!(status(&models, Whisper), Status::Missing);
        assert_eq!(finish(&models, Whisper), Status::Ready);
        let whisper = models.source(Whisper);
        assert_eq!(fs::read(models.path(whisper)).unwrap(), BODY);
        assert!(!models.part(whisper).exists());
        models.choose(Some(Whisper)).unwrap();
        // «Не сейчас» не отменяет сделанный выбор.
        models.choose(None).unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
        let saved = seen.saved.lock().unwrap();
        let choice = |chosen| Choice {
            chosen,
            asked: true,
        };
        assert_eq!(saved[0], choice(None));
        assert!(saved[1..].iter().all(|c| *c == choice(Some(Whisper))));
        until(|| seen.events.lock().unwrap().last() == Some(&models.overview()));
    }

    #[test]
    fn overview_matches_the_contract() {
        let (models, _) = models(String::new(), BODY_SHA);
        assert_eq!(
            serde_json::to_value(models.overview()).unwrap(),
            serde_json::json!({
                "models": [
                    { "id": "whisper", "megabytes": 0, "file": { "kind": "missing" } },
                    { "id": "gigaam", "megabytes": 0, "file": { "kind": "missing" } },
                ],
                "chosen": null,
                "asked": false,
            })
        );
    }

    #[test]
    fn stopped_download_keeps_the_part_and_continues() {
        let (url, _) = server(Some(100_000));
        let (stuck, _) = models(url, BODY_SHA);
        stuck.choose(Some(Whisper)).unwrap();
        let part = stuck.part(stuck.source(Whisper));
        until(|| size(&part) > 0);
        // Выбор другой модели прекращает это скачивание.
        stuck.choose(Some(Gigaam)).unwrap();
        assert_eq!(status(&stuck, Whisper), Status::Missing);
        assert!(matches!(status(&stuck, Gigaam), Status::Loading { .. }));
        stuck.cancel();
        assert_eq!(status(&stuck, Gigaam), Status::Missing);
        let have = size(&part);

        let (url, requests) = server(None);
        let (next, _) = models(url, BODY_SHA);
        fs::create_dir_all(&next.dir).unwrap();
        fs::copy(part, next.part(next.source(Whisper))).unwrap();
        assert_eq!(finish(&next, Whisper), Status::Ready);
        assert!(requests.lock().unwrap()[0].contains(&format!("Range: bytes={have}-")));
        assert_eq!(fs::read(next.path(next.source(Whisper))).unwrap(), BODY);
    }

    #[test]
    fn archive_is_unpacked_after_the_check() {
        let (url, _) = server(None);
        let (models, _) = models(url, BODY_SHA);
        let packed = models.dir.join("a.gz");
        fs::create_dir_all(&models.dir).unwrap();
        // gzip от «модель».
        fs::write(&packed, GZIP).unwrap();
        let to = models.dir.join("a");
        unpack(&Job::default(), &packed, &to).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "модель");
        fs::write(&packed, &GZIP[..12]).unwrap();
        assert!(unpack(&Job::default(), &packed, &to).is_err());
    }

    #[test]
    fn failures_are_explained() {
        let (url, _) = server(None);
        let (damaged, _) = models(url, "не та сумма");
        assert!(matches!(finish(&damaged, Whisper), Status::Failed { .. }));
        assert_eq!(fs::read_dir(&damaged.dir).unwrap().count(), 0);

        let (offline, _) = models("http://127.0.0.1:1/m.bin".into(), BODY_SHA);
        let status = finish(&offline, Whisper);
        assert!(matches!(&status, Status::Failed { message } if message.contains("интернет")));
        offline.remove(Whisper).unwrap();
        assert_eq!(self::status(&offline, Whisper), Status::Missing);
        assert_eq!(chosen(&offline), None);
    }

    #[test]
    fn another_model_stands_in_and_removal_spares_the_borrowed_file() {
        let (url, _) = server(None);
        let (models, _) = models(url, "не та сумма");
        finish(&models, Gigaam);
        finish(&models, Whisper);
        assert_eq!(chosen(&models), Some(Whisper));
        let borrowed = models.borrow().unwrap().unwrap();
        assert_eq!(borrowed.id, Gigaam);

        models.remove(Whisper).unwrap();
        assert_eq!(chosen(&models), Some(Gigaam));
        // Остаток распаковки, прерванной падением.
        fs::write(models.unpacked(models.source(Gigaam)), "x").unwrap();
        models.remove(Gigaam).unwrap();
        assert_eq!(chosen(&models), None);
        assert!(!models.any_ready());
        assert_eq!(fs::read(&borrowed.path).unwrap(), BODY);
        drop(borrowed);
        assert_eq!(fs::read_dir(&models.dir).unwrap().count(), 0);
    }
}
