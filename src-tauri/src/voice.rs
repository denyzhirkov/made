//! Голосовой ввод: одна запись за раз, от нажатия до текста.
//! Микрофон и распознавание приходят через `Ports`.

use crate::strings::{say, t};
use std::{
    fs::{self, DirBuilder},
    io, mem,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use crate::{
    error::{Code, Error, Result},
    job::Job,
    sound,
};

const LIMIT: Duration = Duration::from_secs(5 * 60);
/// Сколько запись, остановленная по времени, ждёт `stop`. Дольше ждать некому.
const UNCLAIMED: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_millis(50);

pub trait Tape: Send {
    /// `false`, если запись прекратилась сама.
    fn alive(&mut self) -> bool;
    fn level(&self) -> f32;
    /// После возврата файл дописан. Удаление тоже останавливает запись.
    fn stop(&self);
}

pub trait Ports: Send + Sync + 'static {
    /// Доступ к микрофону. Может ждать человека, пока `waiting` возвращает `true`.
    fn allowed(&self, waiting: &dyn Fn() -> bool) -> Result<bool>;
    fn record(&self, file: &Path) -> Result<Box<dyn Tape>>;
    fn recognize(&self, job: &Job, samples: &[f32]) -> Result<String>;
    fn on_level(&self, level: f32);
    /// Запись остановилась сама и ждёт `stop`.
    fn on_ended(&self);
}

pub struct Voice {
    state: Mutex<State>,
    ports: Box<dyn Ports>,
    dir: PathBuf,
    limit: Duration,
    unclaimed: Duration,
}

#[derive(Default)]
struct State {
    /// Номер записи: по нему отменённая узнаёт, что её место заняла другая.
    turn: u64,
    phase: Phase,
}

#[derive(Default)]
enum Phase {
    #[default]
    Idle,
    Starting,
    Recording(Take),
    Recognizing(Arc<Job>),
}

struct Take {
    /// Стоит раньше файла: сначала остановить запись, потом удалить.
    tape: Box<dyn Tape>,
    file: TempFile,
}

/// Файл с голосом живёт не дольше своей записи, чем бы она ни кончилась.
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.0) {
            if e.kind() != io::ErrorKind::NotFound {
                eprintln!("запись голоса не удалена: {e}");
            }
        }
    }
}

/// Возвращает голос в покой, если начало или распознавание прервала ошибка или паника.
struct Reset<'a>(&'a Voice, u64);

impl Drop for Reset<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if state.turn == self.1 && matches!(state.phase, Phase::Starting | Phase::Recognizing(_)) {
            state.phase = Phase::Idle;
        }
    }
}

fn cancelled() -> Error {
    t("Запись отменена", "Recording cancelled").into()
}

impl Voice {
    /// `dir` принадлежит только записям: остаток от прошлого запуска удаляется.
    pub fn new(dir: PathBuf, ports: Box<dyn Ports>) -> Self {
        match fs::remove_dir_all(&dir) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                eprintln!("старые записи голоса не удалены: {e}");
            }
            _ => {}
        }
        Self {
            state: Mutex::default(),
            ports,
            dir,
            limit: LIMIT,
            unclaimed: UNCLAIMED,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn starting(&self, turn: u64) -> bool {
        let state = self.lock();
        state.turn == turn && matches!(state.phase, Phase::Starting)
    }

    pub fn start(self: &Arc<Self>) -> Result<()> {
        let turn = {
            let mut state = self.lock();
            match state.phase {
                Phase::Idle => {}
                Phase::Recognizing(_) => {
                    return Err(t(
                        "Прошлая запись ещё распознаётся",
                        "The previous recording is still being transcribed",
                    )
                    .into())
                }
                _ => return Err(t("Запись уже идёт", "Already recording").into()),
            }
            state.phase = Phase::Starting;
            state.turn += 1;
            state.turn
        };
        let reset = Reset(self, turn);

        let allowed = self.ports.allowed(&|| self.starting(turn))?;
        if !self.starting(turn) {
            return Err(cancelled());
        }
        if !allowed {
            return Err(Error {
                code: Code::NoMicrophone,
                message: t(
                    "macOS не даёт MADE доступ к микрофону",
                    "macOS won't let MADE use the microphone",
                )
                .into(),
            });
        }
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|e| {
                say!(
                    "Некуда сохранить запись: {e}",
                    "Nowhere to save the recording: {e}"
                )
            })?;
        let file = TempFile(self.dir.join(format!("{turn}.wav")));
        let tape = self.ports.record(&file.0)?;
        let take = Take { tape, file };
        {
            let mut state = self.lock();
            if state.turn != turn || !matches!(state.phase, Phase::Starting) {
                drop(state);
                return Err(cancelled());
            }
            state.phase = Phase::Recording(take);
            // Под блокировкой: сразу после неё может начаться распознавание, его сбивать нельзя.
            mem::forget(reset);
        }
        let voice = self.clone();
        thread::spawn(move || voice.watch(turn));
        Ok(())
    }

    /// Передаёт громкость и останавливает запись, когда вышло время или пропал микрофон.
    fn watch(&self, turn: u64) {
        let started = Instant::now();
        loop {
            thread::sleep(TICK);
            let level = {
                let mut state = self.lock();
                if state.turn != turn {
                    return;
                }
                let Phase::Recording(take) = &mut state.phase else {
                    return;
                };
                if started.elapsed() < self.limit && take.tape.alive() {
                    Some(take.tape.level())
                } else {
                    take.tape.stop();
                    None
                }
            };
            match level {
                Some(level) => self.ports.on_level(level),
                None => break,
            }
        }
        self.ports.on_ended();
        thread::sleep(self.unclaimed);
        let mut state = self.lock();
        if state.turn == turn && matches!(state.phase, Phase::Recording(_)) {
            let unclaimed = mem::take(&mut state.phase);
            drop(state);
            drop(unclaimed);
        }
    }

    /// Пустая строка: речи не было.
    pub fn stop(&self) -> Result<String> {
        let job = Arc::new(Job::default());
        let (take, turn) = {
            let mut state = self.lock();
            match mem::replace(&mut state.phase, Phase::Recognizing(job.clone())) {
                Phase::Recording(take) => (take, state.turn),
                other => {
                    let message = match other {
                        Phase::Idle => t("Запись не идёт", "Not recording"),
                        Phase::Starting => {
                            t("Запись ещё не началась", "Recording hasn't started yet")
                        }
                        _ => t("Запись уже распознаётся", "Already transcribing"),
                    };
                    state.phase = other;
                    return Err(message.into());
                }
            }
        };
        let _reset = Reset(self, turn);

        take.tape.stop();
        let bytes = fs::read(&take.file.0);
        drop(take);
        let samples = sound::read_wav(&bytes?)?;
        let text = if sound::is_silent(&samples) {
            Ok(String::new())
        } else {
            self.ports.recognize(&job, &samples)
        };
        if job.stopped() {
            return Err(cancelled());
        }
        text
    }

    pub fn cancel(&self) {
        let phase = mem::take(&mut self.lock().phase);
        if let Phase::Recognizing(job) = phase {
            job.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        env, process,
        sync::{
            atomic::{AtomicBool, AtomicU32, Ordering::SeqCst},
            mpsc,
        },
    };

    use super::*;

    #[derive(Default)]
    struct World {
        denied: AtomicBool,
        /// Человек ещё не ответил про микрофон.
        asking: AtomicBool,
        silent: AtomicBool,
        broken: AtomicBool,
        unplugged: AtomicBool,
        /// Распознавание идёт, пока его не отменят.
        slow: AtomicBool,
        panics: AtomicBool,
        levels: AtomicU32,
        ended: AtomicU32,
    }

    struct Fake(Arc<World>);
    struct FakeTape(Arc<World>);

    impl Tape for FakeTape {
        fn alive(&mut self) -> bool {
            !self.0.unplugged.load(SeqCst)
        }
        fn level(&self) -> f32 {
            0.5
        }
        fn stop(&self) {}
    }

    impl Ports for Fake {
        fn allowed(&self, waiting: &dyn Fn() -> bool) -> Result<bool> {
            while self.0.asking.load(SeqCst) && waiting() {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(!self.0.denied.load(SeqCst))
        }
        fn record(&self, file: &Path) -> Result<Box<dyn Tape>> {
            let loud = !self.0.silent.load(SeqCst);
            let mut wav = b"RIFF\0\0\0\0WAVEdata\0\0\0\0".to_vec();
            for i in 0..16_000 {
                let sample = if loud && i % 40 < 20 { 9000i16 } else { 0 };
                wav.extend(sample.to_le_bytes());
            }
            fs::write(file, wav)?;
            if self.0.broken.load(SeqCst) {
                return Err("нет микрофона".into());
            }
            Ok(Box::new(FakeTape(self.0.clone())))
        }
        fn recognize(&self, job: &Job, _: &[f32]) -> Result<String> {
            assert!(!self.0.panics.load(SeqCst), "проверка паники");
            while self.0.slow.load(SeqCst) && !job.stopped() {
                thread::sleep(Duration::from_millis(5));
            }
            Ok("текст".into())
        }
        fn on_level(&self, _: f32) {
            self.0.levels.fetch_add(1, SeqCst);
        }
        fn on_ended(&self) {
            self.0.ended.fetch_add(1, SeqCst);
        }
    }

    fn voice(limit: Duration) -> (Arc<Voice>, Arc<World>) {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!("made-voice-{}-{}", process::id(), NEXT.fetch_add(1, SeqCst));
        let world = Arc::new(World::default());
        let mut voice = Voice::new(env::temp_dir().join(name), Box::new(Fake(world.clone())));
        voice.limit = limit;
        (Arc::new(voice), world)
    }

    /// Запись останавливается сама и почти сразу перестаёт ждать.
    fn quick_voice() -> (Arc<Voice>, Arc<World>) {
        let (voice, world) = voice(Duration::from_millis(60));
        let mut voice = Arc::into_inner(voice).unwrap();
        voice.unclaimed = Duration::from_millis(300);
        (Arc::new(voice), world)
    }

    fn files(voice: &Voice) -> usize {
        fs::read_dir(&voice.dir).map_or(0, |dir| dir.count())
    }

    fn until(what: impl Fn() -> bool) {
        let started = Instant::now();
        while !what() {
            assert!(started.elapsed() < Duration::from_secs(5), "не дождались");
            thread::sleep(Duration::from_millis(5));
        }
    }

    /// Запускает в потоке и отдаёт результат через канал.
    fn later<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> mpsc::Receiver<T> {
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || tx.send(work()));
        rx
    }

    #[test]
    fn records_one_at_a_time_and_leaves_no_file() {
        let (voice, world) = voice(LIMIT);
        assert!(voice.stop().is_err());
        voice.start().unwrap();
        assert_eq!(voice.start().unwrap_err().message, "Запись уже идёт");
        assert_eq!(files(&voice), 1);
        until(|| world.levels.load(SeqCst) > 1);
        assert_eq!(voice.stop().unwrap(), "текст");
        assert_eq!(files(&voice), 0);
        assert!(voice.stop().is_err());
        world.silent.store(true, SeqCst);
        voice.start().unwrap();
        assert_eq!(voice.stop().unwrap(), "");
    }

    #[test]
    fn refusal_and_failures_return_to_idle() {
        let (voice, world) = voice(LIMIT);
        world.denied.store(true, SeqCst);
        assert_eq!(voice.start().unwrap_err().code, Code::NoMicrophone);
        world.denied.store(false, SeqCst);
        world.broken.store(true, SeqCst);
        assert_eq!(voice.start().unwrap_err().message, "нет микрофона");
        assert_eq!(files(&voice), 0);
        world.broken.store(false, SeqCst);
        world.panics.store(true, SeqCst);
        voice.start().unwrap();
        let failing = voice.clone();
        assert!(thread::spawn(move || failing.stop()).join().is_err());
        assert_eq!(files(&voice), 0);
        world.panics.store(false, SeqCst);
        voice.start().unwrap();
        assert_eq!(voice.stop().unwrap(), "текст");
    }

    #[test]
    fn cancel_works_in_every_phase() {
        let (voice, world) = voice(LIMIT);
        voice.cancel();

        world.asking.store(true, SeqCst);
        let waiting = voice.clone();
        let started = later(move || waiting.start());
        until(|| matches!(voice.lock().phase, Phase::Starting));
        assert!(voice.stop().is_err());
        voice.cancel();
        assert_eq!(started.recv().unwrap(), Err(cancelled()));
        world.asking.store(false, SeqCst);

        voice.start().unwrap();
        voice.cancel();
        assert_eq!(files(&voice), 0);

        world.slow.store(true, SeqCst);
        voice.start().unwrap();
        let recognizing = voice.clone();
        let stopped = later(move || recognizing.stop());
        until(|| matches!(voice.lock().phase, Phase::Recognizing(_)));
        assert!(voice.start().is_err());
        voice.cancel();
        // Следующая запись начинается сразу, и прошлая её не задевает.
        voice.start().unwrap();
        assert_eq!(stopped.recv().unwrap(), Err(cancelled()));
        world.slow.store(false, SeqCst);
        assert_eq!(voice.stop().unwrap(), "текст");
        assert_eq!(files(&voice), 0);
    }

    #[test]
    fn ends_by_itself_and_waits_for_stop() {
        let (voice, world) = voice(Duration::from_millis(120));
        voice.start().unwrap();
        until(|| world.ended.load(SeqCst) == 1);
        assert_eq!(voice.stop().unwrap(), "текст");
        world.unplugged.store(true, SeqCst);
        voice.start().unwrap();
        until(|| world.ended.load(SeqCst) == 2);
        assert_eq!(voice.stop().unwrap(), "текст");
    }

    #[test]
    fn leftovers_of_a_crash_are_removed() {
        let (voice, _) = voice(LIMIT);
        fs::create_dir_all(&voice.dir).unwrap();
        fs::write(voice.dir.join("7.wav"), "голос").unwrap();
        let again = Voice::new(voice.dir.clone(), Box::new(Fake(Arc::default())));
        assert_eq!(files(&again), 0);
    }

    #[test]
    fn page_reload_frees_the_recording() {
        let (voice, _) = voice(LIMIT);
        voice.start().unwrap();
        // Новая страница о записи не знает, поэтому при загрузке запись отменяют.
        voice.cancel();
        assert_eq!(files(&voice), 0);
        voice.start().unwrap();
        assert_eq!(voice.stop().unwrap(), "текст");
    }

    #[test]
    fn unclaimed_recording_is_dropped() {
        let (voice, world) = quick_voice();
        voice.start().unwrap();
        until(|| world.ended.load(SeqCst) == 1);
        assert_eq!(files(&voice), 1);
        until(|| matches!(voice.lock().phase, Phase::Idle));
        until(|| files(&voice) == 0);
        voice.start().unwrap();
        voice.cancel();
    }

    #[test]
    fn unusable_folder_breaks_only_the_recording() {
        let dir = env::temp_dir().join(format!("made-voice-file-{}", process::id()));
        fs::write(&dir, "не папка").unwrap();
        let voice = Arc::new(Voice::new(dir.clone(), Box::new(Fake(Arc::default()))));
        assert!(voice.start().is_err());
        assert!(matches!(voice.lock().phase, Phase::Idle));
        fs::remove_file(dir).unwrap();
        voice.start().unwrap();
        assert_eq!(voice.stop().unwrap(), "текст");
    }
}
