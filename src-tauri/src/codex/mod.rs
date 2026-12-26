//! Codex через его `app-server`: свой процесс сервера, одно соединение с ним и
//! команды сессиям. Сервер переживает MADE, поэтому сессии не зависят от окна.

mod args;
mod asks;
mod link;
mod threads;

use std::{
    collections::HashMap,
    fs, io,
    os::unix::{fs::OpenOptionsExt, net::UnixStream, process::CommandExt},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{mpsc, Arc, Condvar, Mutex, MutexGuard},
    thread,
    time::{Duration, Instant},
};

use serde_json::{json, Map, Value};

use crate::{
    activity::{Event, EventKind},
    domain::{Provider, Session},
    driver::Driver,
    error::{Error, Result},
    hub::{Decision, Deliver, Hub},
    shell_env, steps,
    strings::{say, t},
    terminal::Program,
};
use args::Args;
use asks::Form;
use link::{Failure, Incoming, Link};
use threads::{Threads, ORIGIN};

/// Предел `sun_path` в macOS вместе с нулём в конце.
const MAX_SOCKET: usize = 103;
/// `open` в macOS с этим флагом ждёт исключительной блокировки. Её снимает закрытие файла.
const O_EXLOCK: i32 = 0x20;
/// Ждать дольше незачем: о переменах сообщает событие.
const IDLE: Duration = Duration::from_secs(60);
/// Список общий с терминалом и приложением Codex, свои сессии ищем среди последних.
const PAGE: usize = 100;
const MAX_PAGES: usize = 10;
/// Столько последних своих сессий видно. Ещё видны все загруженные на сервере.
const MAX_SESSIONS: usize = 50;
/// Субагента, о чьих настройках сервер столько раз отказался говорить, останавливаем.
const AGENT_TRIES: usize = 4;

/// Сколько чего ждать.
#[derive(Clone, Copy)]
struct Pace {
    start: Duration,
    /// Один вызов сервера.
    call: Duration,
    /// `list` идёт в общем цикле опроса, вместе с Claude Code.
    list: Duration,
    /// Подключение, которого ждёт человек.
    ready: Duration,
    /// Конец хода или подтверждение ответа.
    settle: Duration,
    /// Событие, которое приходит почти сразу за ответом.
    echo: Duration,
    /// Пауза между попытками подключиться, первая и предельная.
    pause: Duration,
    max_pause: Duration,
    /// Соединение короче этого считается неудачей.
    stable: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(15),
            call: Duration::from_secs(20),
            list: Duration::from_millis(1500),
            ready: Duration::from_secs(25),
            settle: Duration::from_secs(5),
            echo: Duration::from_secs(2),
            pause: Duration::from_millis(300),
            max_pause: Duration::from_secs(60),
            stable: Duration::from_secs(5),
        }
    }
}

pub struct Codex(Arc<Inner>);

struct Inner {
    hub: Arc<Hub>,
    /// Путь, который указал человек.
    path: Mutex<Option<PathBuf>>,
    socket: PathBuf,
    /// Файл есть, если человек уже запускал отсюда задачу. Без него процесс не нужен.
    used: PathBuf,
    /// Поверх настроек человека.
    config: Value,
    pace: Pace,
    state: Mutex<State>,
    changed: Condvar,
}

#[derive(Default)]
struct State {
    stage: Stage,
    threads: Threads,
    /// Запросы, которые ждут человека, по номеру на сервере.
    open: HashMap<String, Open>,
    /// Действующее соединение. События остальных ничего не значат.
    link: Option<Arc<Link>>,
    /// Почему не вышло подключиться в прошлый раз.
    trouble: Option<Error>,
    /// Законченных неудачей попыток подряд.
    failures: u32,
    /// Человек ждёт, следующую попытку не откладывать.
    hurry: bool,
    /// Опрос уже ждал это подключение, второй раз не нужно.
    waited: bool,
    /// Сессии уже показаны: пропажа программы их не отменяет.
    seen: bool,
}

#[derive(Default)]
enum Stage {
    #[default]
    Off,
    Connecting,
    Ready,
    /// Программа не запустилась. Сам MADE больше не пробует: запуск старой версии каждый
    /// раз вызывает окно macOS.
    Failed(Error),
}

/// Почему не вышло подключиться.
enum Trouble {
    /// Может пройти само, попробуем ещё.
    Passing(Error),
    /// Программы нет.
    Missing,
    /// Повторять самому нельзя.
    Broken(Error),
}

/// Всё, что нужно, чтобы ответить на запрос.
struct Request {
    key: String,
    id: Value,
    thread: String,
    /// Вызов, который отказ сразу закончит. `None`, если спрашивают лишь о его части.
    item: Option<String>,
    form: Form,
}

#[derive(Default)]
struct Open {
    ask: Option<String>,
    /// Ответ отправлен, ждём подтверждения сервера.
    sent: Option<mpsc::Sender<()>>,
}

impl Codex {
    pub fn new(dir: &Path, hub: Arc<Hub>) -> Self {
        Self(Arc::new(Inner {
            hub,
            path: Mutex::default(),
            socket: dir.join("codex.sock"),
            used: dir.join("codex-used"),
            config: json!({ "features.default_mode_request_user_input": true }),
            pace: Pace::default(),
            state: Mutex::default(),
            changed: Condvar::new(),
        }))
    }
}

impl Driver for Codex {
    fn provider(&self) -> Provider {
        Provider::Codex
    }

    fn binary(&self) -> Option<PathBuf> {
        self.0.binary()
    }

    /// Программу не запускаем: старую версию macOS объявляет вредоносной.
    fn set_binary(&self, path: Option<&Path>) -> Result<()> {
        if let Some(path) = path.filter(|p| !p.is_file()) {
            return Err(say!("Нет файла {}", "No such file: {}", path.display()).into());
        }
        *self.0.path.lock().expect("поток монитора упал") = path.map(Into::into);
        Ok(())
    }

    fn list(&self) -> Result<Vec<Session>> {
        self.0.list()
    }

    /// Есть ли такая модель, скажет сервер при запуске: ради настроек его не поднимаем.
    fn check_args(&self, args: &str) -> Result<bool> {
        args::read(args).map(|_| false)
    }

    fn start(&self, project: &Path, prompt: &str, args: &str) -> Result<String> {
        let args = args::read(args)?;
        if self.binary().is_none() {
            return Err(missing());
        }
        fs::write(&self.0.used, "").map_err(|e| {
            say!(
                "Не удалось записать {}: {e}",
                "Couldn't write {}: {e}",
                self.0.used.display()
            )
        })?;
        self.0.start(project, prompt, args)
    }

    fn stop(&self, short_id: &str) -> Result<()> {
        self.0.stop(short_id)
    }

    fn attach(&self, short_id: &str) -> Result<Program> {
        self.0.attach(short_id)
    }

    fn trust(&self, _: &Path) -> Result<Program> {
        Err(t(
            "Codex не просит подтверждать доверие к папке",
            "Codex doesn't ask to trust a folder",
        )
        .into())
    }
}

fn missing() -> Error {
    t(
        "Codex не найден. Установи его и попробуй ещё раз",
        "Codex not found. Install it and try again",
    )
    .into()
}

fn no_session() -> Error {
    t("Такой сессии больше нет", "That session no longer exists").into()
}

/// Кто и когда спрашивает разрешения. Настройки человека здесь не действуют.
fn guard(sandbox: (&str, Value)) -> Map<String, Value> {
    let mut all = Map::new();
    all.insert("approvalPolicy".into(), "on-request".into());
    all.insert("approvalsReviewer".into(), "user".into());
    all.insert(sandbox.0.into(), sandbox.1);
    all
}

fn turn_guard(cwd: &str) -> Map<String, Value> {
    let sandbox = json!({
        "type": "workspaceWrite",
        "writableRoots": [],
        "networkAccess": false,
        "excludeTmpdirEnvVar": false,
        "excludeSlashTmp": false,
    });
    let mut all = guard(("sandboxPolicy", sandbox));
    all.insert("cwd".into(), cwd.into());
    all
}

fn with(mut guard: Map<String, Value>, params: Value) -> Value {
    if let Value::Object(params) = params {
        guard.extend(params);
    }
    guard.into()
}

fn message(text: &str) -> Value {
    json!([{ "type": "text", "text": text }])
}

impl Inner {
    /// После паники в другом потоке состояние годится: при подключении оно собирается заново.
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn binary(&self) -> Option<PathBuf> {
        let saved = self.path.lock().expect("поток монитора упал").clone();
        saved.or_else(|| shell_env::find("codex", None))
    }

    fn list(self: &Arc<Self>) -> Result<Vec<Session>> {
        let mut state = self.lock();
        if matches!(state.stage, Stage::Off) {
            if !self.used.exists() || self.binary().is_none() {
                return Ok(vec![]);
            }
            self.connect_in_background(&mut state);
        }
        if !state.waited {
            state = self.until(state, self.pace.list, |s| {
                !matches!(s.stage, Stage::Connecting) || s.trouble.is_some()
            });
        }
        match &state.stage {
            Stage::Ready => Ok(state.threads.sessions()),
            Stage::Failed(e) => Err(e.clone()),
            Stage::Off => Ok(vec![]),
            Stage::Connecting => {
                state.waited = true;
                Err(state.trouble.clone().unwrap_or_else(|| {
                    t(
                        "Codex ещё не ответил, подключаюсь",
                        "Codex hasn't responded yet, connecting",
                    )
                    .into()
                }))
            }
        }
    }

    /// Соединение для действия человека. Оно не ждёт паузы и даёт новую попытку, даже
    /// если программа в прошлый раз не запустилась.
    fn ready(self: &Arc<Self>) -> Result<Arc<Link>> {
        let mut state = self.lock();
        if matches!(state.stage, Stage::Off | Stage::Failed(_)) {
            self.connect_in_background(&mut state);
        }
        state.hurry = true;
        self.changed.notify_all();
        let before = state.failures;
        let state = self.until(state, self.pace.ready, |s| {
            !matches!(s.stage, Stage::Connecting) || s.failures > before
        });
        match (&state.stage, &state.link) {
            (Stage::Ready, Some(link)) => Ok(link.clone()),
            (Stage::Failed(e), _) => Err(e.clone()),
            (Stage::Off, _) => Err(missing()),
            _ => Err(state.trouble.clone().unwrap_or(Failure::Lost.into())),
        }
    }

    fn until<'a>(
        &self,
        state: MutexGuard<'a, State>,
        limit: Duration,
        ready: impl Fn(&State) -> bool,
    ) -> MutexGuard<'a, State> {
        let waited = self.changed.wait_timeout_while(state, limit, |s| !ready(s));
        waited.unwrap_or_else(|e| e.into_inner()).0
    }

    fn connect_in_background(self: &Arc<Self>, state: &mut State) {
        state.stage = Stage::Connecting;
        state.trouble = None;
        state.failures = 0;
        let own = self.clone();
        thread::spawn(move || {
            let last = catch_unwind(AssertUnwindSafe(|| own.keep_connected()));
            let last = last.unwrap_or_else(|_| Stage::Failed(Failure::Lost.into()));
            let left = own.lock().link.clone();
            if let Some(link) = left {
                link.close();
                own.detach(&link);
            }
            own.lock().stage = last;
            own.changed.notify_all();
        });
    }

    /// Держит соединение и поднимает его после обрыва. Возвращается, только если
    /// пробовать самому больше нельзя.
    fn keep_connected(self: &Arc<Self>) -> Stage {
        let mut pause = self.pace.pause;
        loop {
            let outcome = self.connect().and_then(|link| {
                let synced = self.sync(&link);
                let lived = Instant::now();
                if synced.is_ok() {
                    self.serve(&link);
                }
                link.close();
                self.detach(&link);
                // Пауза растёт и тогда, когда сервер падает сразу после подключения.
                if synced.is_ok() && lived.elapsed() >= self.pace.stable {
                    pause = self.pace.pause;
                }
                synced.map_err(Trouble::Passing)
            });
            let mut state = self.lock();
            match outcome {
                Ok(()) => state.trouble = None,
                Err(Trouble::Missing) if !state.seen => return Stage::Off,
                Err(Trouble::Broken(e)) => return Stage::Failed(e),
                Err(trouble) => {
                    state.trouble = Some(match trouble {
                        Trouble::Passing(e) => e,
                        _ => missing(),
                    });
                    state.failures += 1;
                }
            }
            state.hurry = false;
            self.changed.notify_all();
            drop(self.until(state, pause, |s| s.hurry));
            pause = (pause * 2).min(self.pace.max_pause);
        }
    }

    fn connect(self: &Arc<Self>) -> std::result::Result<Arc<Link>, Trouble> {
        if self.socket.as_os_str().len() > MAX_SOCKET {
            return Err(Trouble::Broken(
                say!(
                    "Путь к сокету Codex слишком длинный для macOS: {}",
                    "The Codex socket path is too long for macOS: {}",
                    self.socket.display()
                )
                .into(),
            ));
        }
        let stream = match UnixStream::connect(&self.socket) {
            Ok(stream) => stream,
            Err(_) => self.launch()?,
        };
        self.open(stream).map_err(Trouble::Passing)
    }

    fn open(self: &Arc<Self>, stream: UnixStream) -> Result<Arc<Link>> {
        let own = Arc::downgrade(self);
        let (tx, opened) = mpsc::channel::<Arc<Link>>();
        let mut current = None;
        let link = Link::open(stream, self.pace.call, move |incoming| {
            let Some(own) = own.upgrade() else { return };
            if current.is_none() {
                current = opened.recv().ok();
            }
            if let Some(link) = &current {
                own.receive(link, incoming);
            }
        })?;
        let mut state = self.lock();
        state.link = Some(link.clone());
        state.threads = Threads::default();
        drop(state);
        let _ = tx.send(link.clone());
        let client =
            json!({ "name": ORIGIN, "title": "MADE", "version": env!("CARGO_PKG_VERSION") });
        let hello = json!({ "clientInfo": client, "capabilities": { "experimentalApi": true } });
        let greeted = link.call("initialize", hello);
        if let Err(e) = greeted.and_then(|_| link.notify("initialized")) {
            link.close();
            self.detach(&link);
            return Err(e.into());
        }
        Ok(link)
    }

    /// Забывает соединение, если оно ещё действующее. Запросы остались на сервере и
    /// придут снова после подключения.
    fn detach(&self, link: &Arc<Link>) {
        let Some(mut state) = self.current(link) else {
            return;
        };
        state.link = None;
        if matches!(state.stage, Stage::Ready) {
            state.stage = Stage::Connecting;
        }
        let open = std::mem::take(&mut state.open);
        drop(state);
        for ask in open.into_values().filter_map(|o| o.ask) {
            self.hub.withdraw(&ask);
        }
        self.changed.notify_all();
    }

    /// Состояние, если `link` ещё действует: опоздавшее от прежнего соединения не нужно.
    fn current(&self, link: &Arc<Link>) -> Option<MutexGuard<'_, State>> {
        let state = self.lock();
        let is_current = state.link.as_ref().is_some_and(|l| Arc::ptr_eq(l, link));
        is_current.then_some(state)
    }

    /// Запускает сервер отдельной группой: сигналы MADE его не касаются. Под
    /// блокировкой, чтобы два MADE не подняли два сервера.
    fn launch(&self) -> std::result::Result<UnixStream, Trouble> {
        let passing = |e: io::Error| Trouble::Passing(e.into());
        let _only = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .custom_flags(O_EXLOCK)
            .open(self.socket.with_extension("lock"))
            .map_err(passing)?;
        match UnixStream::connect(&self.socket) {
            Ok(stream) => return Ok(stream),
            Err(e) => {
                let left = e.kind() == io::ErrorKind::ConnectionRefused;
                if !left && e.kind() != io::ErrorKind::NotFound {
                    return Err(passing(e));
                }
                // Отказывает и живой сервер, у которого полна очередь, а файла нет и у
                // того, который ещё запускается.
                if self.is_served().map_err(passing)? {
                    return Err(Trouble::Passing(
                        t(
                            "Сервер Codex запущен, но не отвечает",
                            "The Codex server is running but not responding",
                        )
                        .into(),
                    ));
                }
                // Сервер умер и оставил файл, новый на нём не поднимется.
                if left {
                    fs::remove_file(&self.socket).map_err(passing)?;
                }
            }
        }
        let binary = self.binary().ok_or(Trouble::Missing)?;
        let mut child = Command::new(binary)
            .args(["app-server", "--listen", &self.address()])
            .env_clear()
            .envs(shell_env::vars())
            .current_dir(shell_env::home())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map_err(|e| {
                Trouble::Broken(
                    say!(
                        "Не удалось запустить Codex: {e}",
                        "Couldn't start Codex: {e}"
                    )
                    .into(),
                )
            })?;
        let deadline = Instant::now() + self.pace.start;
        loop {
            if let Ok(stream) = UnixStream::connect(&self.socket) {
                thread::spawn(move || child.wait());
                return Ok(stream);
            }
            // Ошибка здесь значит, что о процессе ничего не узнать, то есть его нет.
            let ended = child.try_wait().map_or(true, |status| status.is_some());
            if ended || Instant::now() > deadline {
                // Программа бывает обёрткой Node: сервер под ней — отдельный процесс.
                let group = format!("-{}", child.id());
                let _ = Command::new("/bin/kill")
                    .args(["-KILL", "--", &group])
                    .stderr(Stdio::null())
                    .status();
                let _ = child.kill();
                let _ = child.wait();
                return Err(Trouble::Broken(t(
                    "Сервер Codex не запустился. Обнови Codex и проверь, что codex открывается в терминале",
                    "The Codex server didn't start. Update Codex and check that codex opens in the terminal",
                )
                .into()));
            }
            thread::sleep(Duration::from_millis(50));
        }
    }

    /// Жив ли процесс сервера с нашим адресом.
    fn is_served(&self) -> io::Result<bool> {
        let all = Command::new("/bin/ps")
            .args(["-axww", "-o", "command="])
            // Без этого не-ASCII в пути выводится кодами.
            .env("LC_ALL", "en_US.UTF-8")
            .output()?;
        let ours = format!("app-server --listen {}", self.address());
        let all = String::from_utf8_lossy(&all.stdout);
        let found = all.lines().any(|line| line.trim_end().ends_with(&ours));
        Ok(found)
    }

    fn address(&self) -> String {
        format!("unix://{}", self.socket.display())
    }

    /// Собирает состояние заново: за время без связи могло измениться всё.
    fn sync(self: &Arc<Self>, link: &Arc<Link>) -> Result<()> {
        let mut own = vec![];
        let mut cursor = Value::Null;
        for _ in 0..MAX_PAGES {
            let page = link.call(
                "thread/list",
                json!({
                    "limit": PAGE,
                    "cursor": cursor,
                    "modelProviders": [],
                    "sortKey": "updated_at",
                    "useStateDbOnly": true,
                }),
            )?;
            let mut state = self.lock();
            for thread in page["data"].as_array().into_iter().flatten() {
                if own.len() < MAX_SESSIONS {
                    own.extend(state.threads.adopt(thread));
                }
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() || own.len() == MAX_SESSIONS {
                break;
            }
        }
        for id in &own {
            self.follow(link, id)?;
        }
        self.find_loaded(link)?;
        let mut state = self.current(link).ok_or(Failure::Lost)?;
        if link.is_closed() {
            return Err(Failure::Lost.into());
        }
        state.stage = Stage::Ready;
        state.waited = false;
        state.trouble = None;
        state.seen = true;
        drop(state);
        self.changed.notify_all();
        self.hub.changed.raise();
        Ok(())
    }

    /// Последний ход сессии, а если она загружена, то и её события и открытые запросы.
    fn follow(&self, link: &Link, id: &str) -> std::result::Result<(), Failure> {
        self.recall(link, id)?;
        if !self.lock().threads.is_loaded(id) {
            return Ok(());
        }
        let running = self.lock().threads.running(id).is_some();
        self.subscribe(link, id)?;
        if running {
            // Ход мог закончиться до подписки, и событие об этом не пришло.
            self.recall(link, id)?;
        }
        Ok(())
    }

    fn subscribe(&self, link: &Link, id: &str) -> std::result::Result<(), Failure> {
        let params = json!({ "threadId": id, "excludeTurns": true });
        let opened = link.call("thread/resume", params);
        let mut state = self.lock();
        // Отказ касается одной сессии: остальные из-за него не прячем и не повторяем.
        state.threads.follow(id);
        match opened {
            Ok(opened) => state.threads.saw_settings(id, &opened),
            Err(Failure::Refused(e)) => eprintln!("Codex не отдаёт события сессии {id}: {e}"),
            Err(e) => return Err(e),
        }
        Ok(())
    }

    fn recall(&self, link: &Link, id: &str) -> std::result::Result<(), Failure> {
        let params = json!({ "threadId": id, "limit": 1, "itemsView": "summary" });
        let turn = match link.call("thread/turns/list", params) {
            Ok(page) => page["data"][0].clone(),
            // История одной сессии не читается: остальные из-за этого не прячем.
            Err(Failure::Refused(_)) => json!({ "id": "" }),
            Err(e) => return Err(e),
        };
        let events = self.lock().threads.saw_turn(id, &turn);
        self.emit(events);
        Ok(())
    }

    /// Загруженные сессии, которых нет среди последних, и субагенты: их в списке не бывает.
    fn find_loaded(&self, link: &Link) -> std::result::Result<(), Failure> {
        let loaded = link.call("thread/loaded/list", json!({}))?;
        let mut unknown = vec![];
        for id in loaded["data"].as_array().into_iter().flatten() {
            if id.as_str().is_some_and(|id| self.lock().threads.knows(id)) {
                continue;
            }
            if let Ok(read) = link.call("thread/read", json!({ "threadId": id })) {
                unknown.push(read["thread"].clone());
            }
        }
        // Субагент может прийти раньше того, кто его запустил.
        loop {
            let before = unknown.len();
            let mut found = vec![];
            unknown.retain(|thread| {
                let text = |key: &str| thread[key].as_str().unwrap_or_default();
                let (id, parent) = (text("id"), text("parentThreadId"));
                let mut state = self.lock();
                let known = state.threads.adopt(thread).is_some()
                    || state.threads.adopt_agent(id, parent, text("preview"));
                if known {
                    state.threads.saw_status(id, &thread["status"]);
                    found.push(id.to_string());
                }
                !known
            });
            for id in &found {
                self.follow(link, id)?;
            }
            if unknown.len() == before {
                return Ok(());
            }
        }
    }

    /// Ждёт конца соединения, подхватывает сессии, которые разбудил другой клиент, и
    /// проверяет новых субагентов.
    fn serve(&self, link: &Arc<Link>) {
        loop {
            let state = self.until(self.lock(), IDLE, |s| {
                !matches!(s.stage, Stage::Ready)
                    || !s.threads.missed().is_empty()
                    || !s.threads.unchecked().is_empty()
            });
            if !matches!(state.stage, Stage::Ready) {
                return;
            }
            let (missed, agents) = (state.threads.missed(), state.threads.unchecked());
            drop(state);
            let done = missed.iter().try_for_each(|id| self.follow(link, id));
            if done.is_err() || agents.iter().any(|id| self.check_agent(link, id).is_err()) {
                return;
            }
        }
    }

    /// Субагент получает настройки хода, который его запустил. Если они другие, работать
    /// ему нельзя: на идущий ход смена настроек не действует.
    fn check_agent(&self, link: &Link, id: &str) -> std::result::Result<(), Failure> {
        self.lock().threads.checked(id);
        for attempt in 0..AGENT_TRIES {
            if self.lock().threads.is_turn_safe(id).is_some() {
                break;
            }
            if attempt > 0 {
                thread::sleep(self.pace.pause);
            }
            self.subscribe(link, id)?;
        }
        let state = self.lock();
        let threads = &state.threads;
        let (Some(turn), Some(root)) = (threads.running(id), threads.root(id)) else {
            return Ok(());
        };
        // Небезопасный ход главного начал сам человек в терминале, это его выбор. После
        // подключения о законченном ходе говорят только настройки сессии.
        let main = threads.is_turn_safe(&root);
        if !main.unwrap_or_else(|| threads.is_safe(&root)) {
            return Ok(());
        }
        let text = match threads.is_turn_safe(id) {
            Some(true) => return Ok(()),
            Some(false) => t(
                "остановлен: разрешения спрашивали бы не у тебя",
                "stopped: approvals wouldn't have come to you",
            ),
            None => t(
                "остановлен: не удалось узнать, у кого он спрашивает разрешения",
                "stopped: couldn't find out who it asks for approvals",
            ),
        };
        let (tool, input) = (steps::NOTE_TOOL.to_string(), json!({ "text": text }));
        let note = EventKind::ToolStart {
            id: format!("note-{turn}"),
            tool,
            input,
        };
        let note = threads.event(id, note);
        drop(state);
        self.emit(note);
        let params = json!({ "threadId": id, "turnId": turn });
        match link.call("turn/interrupt", params) {
            // Отказ значит, что ход уже закончился.
            Ok(_) | Err(Failure::Refused(_)) => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn emit(&self, events: impl IntoIterator<Item = Event>) {
        for event in events {
            self.hub.receive(event);
        }
    }

    fn receive(self: &Arc<Self>, link: &Arc<Link>, incoming: Incoming) {
        match incoming {
            Incoming::Notice { method, params } if method == "serverRequest/resolved" => {
                let Some(mut state) = self.current(link) else {
                    return;
                };
                let open = state.open.remove(&params["requestId"].to_string());
                drop(state);
                match open {
                    Some(Open {
                        sent: Some(sent), ..
                    }) => drop(sent.send(())),
                    Some(Open { ask: Some(ask), .. }) => self.hub.withdraw(&ask),
                    _ => {}
                }
            }
            Incoming::Notice { method, params } => {
                let Some(mut state) = self.current(link) else {
                    return;
                };
                let events = state.threads.apply(&method, &params);
                drop(state);
                self.emit(events);
            }
            Incoming::Request { id, method, params } => self.ask(link, id, &method, &params),
            Incoming::Closed => self.detach(link),
        }
        self.changed.notify_all();
    }

    fn ask(self: &Arc<Self>, link: &Arc<Link>, id: Value, method: &str, params: &Value) {
        let Some(thread) = params["threadId"].as_str() else {
            // Не вопрос к человеку: показать негде, согласиться нельзя.
            let _ = link.refuse(&id);
            return;
        };
        let key = id.to_string();
        let Some(mut state) = self.current(link) else {
            return;
        };
        // После каждой подписки сервер повторяет открытые запросы.
        if state.open.contains_key(&key) {
            return;
        }
        let changes = params["itemId"]
            .as_str()
            .and_then(|i| state.threads.changes(i));
        let read = asks::read(method, params, changes);
        let (tool, input, form) = match read {
            Some(ask) => (ask.tool.to_string(), ask.input, Some(ask.form)),
            None => (method.to_string(), params.clone(), None),
        };
        let kind = EventKind::Permission { tool, input };
        let Some(mut event) = state.threads.event(thread, kind) else {
            eprintln!("запрос Codex из незнакомой сессии: {method}");
            return;
        };
        if let Some(cwd) = params["cwd"].as_str() {
            event.cwd = cwd.into();
        }
        // Человек может ответить раньше, чем станет известен номер запроса в ядре.
        state.open.insert(key.clone(), Open::default());
        drop(state);
        let partial = ["approvalId", "networkApprovalContext"]
            .iter()
            .any(|key| !params[key].is_null());
        let item = params["itemId"].as_str().filter(|_| !partial);
        let deliver = form.map(|form| {
            let (own, link) = (self.clone(), link.clone());
            let request = Request {
                key: key.clone(),
                id,
                thread: thread.into(),
                item: item.map(Into::into),
                form,
            };
            Box::new(move |decision| own.answer(&link, &request, &decision)) as Deliver
        });
        let ask = self.hub.request(event, deliver);
        let mut state = self.current(link);
        match state.as_mut().and_then(|s| s.open.get_mut(&key)) {
            Some(open) => open.ask = ask,
            // Соединение успело оборваться.
            None => {
                drop(state);
                ask.iter().for_each(|ask| self.hub.withdraw(ask));
            }
        }
    }

    /// Успех только после того, как сервер подтвердил, что запрос закрыт.
    fn answer(
        self: &Arc<Self>,
        link: &Arc<Link>,
        request: &Request,
        decision: &Decision,
    ) -> Result<()> {
        let (tx, resolved) = mpsc::channel();
        let refused = match (&request.form, decision) {
            (Form::Verdict, Decision::Verdict { allow: false, .. }) => request.item.as_deref(),
            _ => None,
        };
        let mut state = self.current(link).ok_or(Failure::Lost)?;
        let open = state.open.get_mut(&request.key).ok_or(t(
            "На этот запрос уже ответили",
            "This request has already been answered",
        ))?;
        open.sent = Some(tx);
        let ask = open.ask.clone();
        if let Some(item) = refused {
            state.threads.watch(item);
        }
        drop(state);
        let sent = link.respond(&request.id, request.form.fill(decision));
        if sent.is_err() || resolved.recv_timeout(self.pace.settle).is_err() {
            // Неизвестно, дошёл ли ответ. После подключения открытый запрос вернётся.
            link.close();
            return Err(t(
                "Codex не подтвердил ответ. Если запрос появится снова, ответь ещё раз",
                "Codex didn't confirm the answer. If the request shows up again, answer it again",
            )
            .into());
        }
        // Дальше запрос закрыт, даже если что-то пойдёт не так.
        let after = refused.map_or(Ok(()), |item| self.was_refused(item));
        let after = after.and_then(|()| match decision {
            Decision::Verdict {
                allow: false,
                message: Some(text),
            } if !text.trim().is_empty() => {
                self.explain(link, &request.thread, text).map_err(|e| {
                    say!(
                        "Отказ принят, но сообщение не дошло. {}",
                        "The refusal went through, but your message didn't. {}",
                        e.message
                    )
                    .into()
                })
            }
            _ => Ok(()),
        });
        if after.is_err() {
            ask.iter().for_each(|ask| self.hub.withdraw(ask));
        }
        after
    }

    /// Сервер одинаково закрывает запрос и после нашего отказа, и после согласия в
    /// терминале. Отличить их можно по вызову: отклонённый сразу заканчивается.
    fn was_refused(&self, item: &str) -> Result<()> {
        let mut state = self.until(self.lock(), self.pace.echo, |s| {
            s.threads.outcome(item).is_some()
        });
        let outcome = state.threads.outcome(item).map(String::from);
        state.threads.unwatch(item);
        match outcome.as_deref() {
            Some("declined") => Ok(()),
            _ => Err(t(
                "Запрос закрыт, но отказ не подтвердился: возможно, в терминале его уже разрешили. Проверь сессию",
                "The request is closed, but the refusal wasn't confirmed: it may have been allowed in the terminal. Check the session",
            )
            .into()),
        }
    }

    /// В ответе на запрос у Codex нет места для слов, они уходят отдельным сообщением.
    fn explain(self: &Arc<Self>, link: &Link, thread: &str, text: &str) -> Result<()> {
        let state = self.lock();
        let to = match state.threads.running(thread) {
            Some(_) => thread.to_string(),
            // Субагент закончил, дальше решает тот, кто его запустил.
            None => state.threads.root(thread).ok_or_else(no_session)?,
        };
        drop(state);
        self.say(link, &to, text)
    }

    fn wait_end(&self, thread: &str) -> Result<()> {
        let state = self.until(self.lock(), self.pace.settle, |s| {
            s.threads.running(thread).is_none()
        });
        match state.threads.running(thread) {
            None => Ok(()),
            Some(_) => Err(t(
                "Codex не закончил ход вовремя",
                "Codex didn't finish the turn in time",
            )
            .into()),
        }
    }

    fn start(self: &Arc<Self>, project: &Path, prompt: &str, args: Args) -> Result<String> {
        let link = self.ready()?;
        signed_in(&link)?;
        // С записью в папку `thread/start` сам дописывает доверие к ней в настройки
        // человека. Поэтому сначала только чтение, а запись включается перед ходом.
        let config = with(args.config, self.config.clone());
        let mut params = json!({ "cwd": project, "config": config });
        if let Some(model) = &args.model {
            params["model"] = model.as_str().into();
        }
        let opened = link.call(
            "thread/start",
            with(guard(("sandbox", "read-only".into())), params),
        )?;
        let real = |path: &Path| path.canonicalize().unwrap_or(path.into());
        let cwd = opened["cwd"].as_str().unwrap_or_default();
        if real(Path::new(cwd)) != real(project) {
            return Err(say!(
                "Codex открыл другую папку: {cwd}. Задачу не запускаю",
                "Codex opened a different folder: {cwd}. The task wasn't started"
            )
            .into());
        }
        let mut model = replacement(&link, &opened)?;
        if let Some(asked) = args.model {
            // Молча заменить можно модель из настроек Codex, но не ту, что выбрали здесь.
            if model.take().is_some() || opened["model"] != *asked {
                return Err(say!(
                    "Codex не даёт тебе модель {asked}. Поменяй её в параметрах запуска Codex",
                    "Codex doesn't offer you the model {asked}. Change it in the Codex launch parameters"
                )
                .into());
            }
        }
        let mut state = self.lock();
        let id = state.threads.adopt(&opened["thread"]).ok_or(t(
            "Codex не сообщил идентификатор сессии",
            "Codex didn't report a session id",
        ))?;
        state.threads.saw_settings(&id, &opened);
        state.threads.name(&id, prompt);
        state.threads.follow(&id);
        drop(state);
        self.begin(&link, &id, prompt, model)?;
        Ok(id)
    }

    /// Работающему ходу текст добавляет, законченной сессии начинает новый.
    fn say(self: &Arc<Self>, link: &Link, id: &str, text: &str) -> Result<()> {
        let running = self.lock().threads.running(id);
        if let Some(turn) = running {
            self.check_turn(link, id)?;
            let params = json!({ "threadId": id, "expectedTurnId": turn, "input": message(text) });
            match link.call("turn/steer", params) {
                Ok(_) => return Ok(()),
                // Отказ значит, что текст не принят: ход мог закончиться только что.
                Err(e @ Failure::Refused(_)) => {
                    self.wait_end(id).map_err(|_| Error::from(e))?;
                }
                Err(e) => return Err(e.into()),
            }
            let root = self.lock().threads.root(id).ok_or_else(no_session)?;
            if root != id {
                // Субагент закончил, дальше решает тот, кто его запустил.
                return self.say(link, &root, text);
            }
        }
        signed_in(link)?;
        let opened = self.load(link, id)?;
        self.begin(link, id, text, replacement(link, &opened)?)
    }

    /// Ход, начатый в терминале с другими настройками, исправить нельзя: новые действуют
    /// только со следующего.
    fn check_turn(&self, link: &Link, id: &str) -> Result<()> {
        if self.lock().threads.is_turn_safe(id).is_none() {
            self.subscribe(link, id)?;
        }
        match self.lock().threads.is_turn_safe(id) {
            Some(true) => Ok(()),
            _ => Err(t(
                "Этот ход начат с настройками, при которых разрешения спрашивают не у тебя. Останови его или ответь в терминале",
                "This turn was started with settings that don't leave approvals to you. Stop it or reply in the terminal",
            )
            .into()),
        }
    }

    fn load(&self, link: &Link, id: &str) -> Result<Value> {
        let params = json!({ "threadId": id, "excludeTurns": true, "config": self.config });
        let opened = link.call(
            "thread/resume",
            with(guard(("sandbox", "workspace-write".into())), params),
        )?;
        let mut state = self.lock();
        state.threads.saw_settings(id, &opened);
        state.threads.follow(id);
        drop(state);
        Ok(opened)
    }

    fn begin(&self, link: &Link, id: &str, text: &str, model: Option<String>) -> Result<()> {
        self.secure(link, id, &model)?;
        let mut params = json!({ "threadId": id, "input": message(text) });
        if let Some(model) = model {
            params["model"] = model.into();
        }
        let cwd = self.cwd(id)?;
        let started = link.call("turn/start", with(turn_guard(&cwd), params))?;
        let events = self.lock().threads.saw_turn(id, &started["turn"]);
        self.emit(events);
        Ok(())
    }

    fn cwd(&self, id: &str) -> Result<String> {
        let state = self.lock();
        let cwd = state.threads.cwd(id).map(Into::into);
        cwd.ok_or_else(no_session)
    }

    /// Загруженная сессия пропускает настройки из `thread/resume`, а `turn/start` о них
    /// не отчитывается. Поэтому меняем их отдельно и до хода смотрим, что получилось.
    fn secure(&self, link: &Link, id: &str, model: &Option<String>) -> Result<()> {
        let mut params = json!({ "threadId": id });
        if let Some(model) = model {
            params["model"] = model.clone().into();
        }
        let cwd = self.cwd(id)?;
        link.call("thread/settings/update", with(turn_guard(&cwd), params))?;
        // Об изменении сообщает событие. Если менять было нечего, его не будет.
        let state = self.until(self.lock(), self.pace.echo, |s| s.threads.is_safe(id));
        if state.threads.is_safe(id) {
            return Ok(());
        }
        let got = state.threads.guard(id).map(ToString::to_string);
        let got = got.unwrap_or_default();
        Err(say!(
            "Codex не принял настройки, при которых разрешения спрашивают у тебя, поэтому задачу не запускаю. Действует: {got}",
            "Codex didn't accept the settings that leave approvals to you, so the task wasn't started. In effect: {got}"
        )
        .into())
    }

    fn stop(self: &Arc<Self>, id: &str) -> Result<()> {
        let link = self.ready()?;
        let mut running = self.lock().threads.running_in(id);
        // Главный первым: иначе он ответит на остановку субагентов новой работой.
        running.sort_by_key(|(thread, _)| thread != id);
        for (thread, turn) in &running {
            match link.call(
                "turn/interrupt",
                json!({ "threadId": thread, "turnId": turn }),
            ) {
                // Отказ значит, что ход уже закончился, это видно ниже.
                Ok(_) | Err(Failure::Refused(_)) => {}
                Err(e) => return Err(e.into()),
            }
        }
        running
            .iter()
            .try_for_each(|(thread, _)| self.wait_end(thread))
    }

    fn attach(self: &Arc<Self>, id: &str) -> Result<Program> {
        let link = self.ready()?;
        let state = self.lock();
        let cwd = state.threads.cwd(id).ok_or_else(no_session)?.into();
        let loaded = state.threads.is_loaded(id);
        drop(state);
        if !loaded {
            // Иначе настройки сессии задал бы терминал, а события шли бы мимо MADE.
            self.load(&link, id)?;
            self.secure(&link, id, &None)?;
        }
        Ok(Program {
            bin: self.binary().ok_or_else(missing)?,
            args: ["resume", "--remote", &self.address(), id]
                .map(String::from)
                .into(),
            cwd,
        })
    }
}

fn signed_in(link: &Link) -> Result<()> {
    let account = link.call("account/read", json!({}))?;
    match account["account"].is_null() && account["requiresOpenaiAuth"] == true {
        true => Err(threads::signed_out().into()),
        false => Ok(()),
    }
}

/// Модель вместо той, что в настройках, если подписка её не даёт.
fn replacement(link: &Link, opened: &Value) -> Result<Option<String>> {
    // Списка моделей другого поставщика сервер может не знать.
    if opened["modelProvider"] != "openai" {
        return Ok(None);
    }
    let list = link.call(
        "model/list",
        json!({ "limit": PAGE, "includeHidden": true }),
    )?;
    Ok(better_model(&list["data"], &opened["model"]))
}

fn better_model(list: &Value, current: &Value) -> Option<String> {
    let all = list.as_array()?;
    if all.iter().any(|m| m["model"] == *current) {
        return None;
    }
    let default = all.iter().find(|m| m["isDefault"] == true)?;
    default["model"].as_str().map(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        activity::{Activity, Ask, MAIN},
        domain::Phase,
        hub::Config,
        monitor::now_ms,
    };
    use std::{net::Shutdown, os::unix::net::UnixListener, sync::atomic::AtomicU32};
    use tungstenite::Message;

    const ID: &str = "019-thread";

    /// Сервер Codex, который отвечает по памяти теста.
    struct Fake {
        dir: PathBuf,
        /// Что действует после `thread/settings/update`.
        policy: &'static str,
        /// Методы, на которые сервер отказывает (`true`) или молчит.
        odd: Mutex<HashMap<&'static str, bool>>,
        /// Политика сессии в ответе `thread/resume`, `None` вместо неё — отказ.
        resume: Mutex<HashMap<&'static str, Option<&'static str>>>,
        /// Чем кончается команда после ответа на запрос.
        outcome: Mutex<&'static str>,
        /// Сколько ещё своих сессий в списке.
        others: Mutex<usize>,
        /// Подтверждает ли ответы на запросы.
        confirms: Mutex<bool>,
        status: Mutex<Value>,
        turn: Mutex<Value>,
        open: Mutex<Vec<Value>>,
        calls: Mutex<Vec<(String, Value)>>,
        push: Mutex<Vec<Value>>,
        streams: Mutex<Vec<UnixStream>>,
    }

    impl Fake {
        fn run(policy: &'static str) -> Server {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = PathBuf::from(format!("/tmp/made-fake-{}-{n}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("codex-used"), "").unwrap();
            let listener = UnixListener::bind(dir.join("codex.sock")).unwrap();
            let fake = Arc::new(Self {
                dir,
                policy,
                odd: Mutex::default(),
                resume: Mutex::default(),
                outcome: Mutex::new("declined"),
                others: Mutex::default(),
                confirms: Mutex::new(true),
                status: Mutex::new(json!({ "type": "idle" })),
                turn: Mutex::new(json!({ "id": "0", "status": "completed", "items": [
                    { "type": "agentMessage", "phase": "final_answer", "text": "готово" }] })),
                open: Mutex::default(),
                calls: Mutex::default(),
                push: Mutex::default(),
                streams: Mutex::default(),
            });
            let own = fake.clone();
            thread::spawn(move || {
                for stream in listener.incoming().map_while(io::Result::ok) {
                    own.streams
                        .lock()
                        .unwrap()
                        .push(stream.try_clone().unwrap());
                    let own = own.clone();
                    thread::spawn(move || own.talk(stream));
                }
            });
            Server(fake)
        }

        fn talk(&self, stream: UnixStream) {
            let mut ws = tungstenite::accept(stream.try_clone().unwrap()).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_millis(5)))
                .unwrap();
            loop {
                let out = std::mem::take(&mut *self.push.lock().unwrap());
                for m in out {
                    let _ = ws.send(Message::text(m.to_string()));
                }
                let text = match ws.read() {
                    Ok(Message::Text(text)) => text,
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {
                        continue
                    }
                    _ => return,
                };
                let m: Value = serde_json::from_str(&text).unwrap();
                for reply in self.reply(&m) {
                    let _ = ws.send(Message::text(reply.to_string()));
                }
            }
        }

        fn reply(&self, m: &Value) -> Vec<Value> {
            let Some(method) = m["method"].as_str() else {
                self.calls
                    .lock()
                    .unwrap()
                    .push(("answer".into(), m.clone()));
                if !*self.confirms.lock().unwrap() {
                    return vec![];
                }
                self.open.lock().unwrap().retain(|q| q["id"] != m["id"]);
                let status = *self.outcome.lock().unwrap();
                let item = json!({ "id": "i", "type": "commandExecution", "command": "rm x", "status": status });
                let done = json!({ "threadId": ID, "item": item });
                return vec![resolved(&m["id"]), notice("item/completed", done)];
            };
            self.calls
                .lock()
                .unwrap()
                .push((method.into(), m["params"].clone()));
            match self.odd.lock().unwrap().get(method) {
                Some(true) => {
                    let error = json!({ "code": -32600, "message": "отказ" });
                    return vec![json!({ "id": m["id"], "error": error })];
                }
                Some(false) => return vec![],
                None => {}
            }
            let thread = json!({ "id": ID, "originator": "made", "cwd": "/p/app", "preview": "задача",
                "createdAt": 5, "status": *self.status.lock().unwrap() });
            let foreign =
                json!({ "id": "x", "originator": "codex-tui", "status": { "type": "idle" } });
            let model = m["params"]["model"].as_str().unwrap_or("old");
            let opened = json!({ "thread": thread, "model": model, "modelProvider": "openai", "cwd": "/p/app",
                "approvalPolicy": "never", "approvalsReviewer": "auto_review", "sandbox": { "type": "dangerFullAccess" } });
            let about = m["params"]["threadId"].as_str().unwrap_or_default();
            let opened = match self.resume.lock().unwrap().get(about) {
                Some(Some(policy)) => with(
                    turn_guard("/p/app"),
                    with(
                        opened.as_object().unwrap().clone(),
                        json!({ "approvalPolicy": policy, "approvalsReviewer": "user" }),
                    ),
                ),
                Some(None) if method == "thread/resume" => {
                    let error = json!({ "code": -32600, "message": "no rollout found" });
                    return vec![json!({ "id": m["id"], "error": error })];
                }
                _ => opened,
            };
            let mut after = vec![];
            let result = match method {
                "thread/list" => {
                    let mut all = vec![thread, foreign];
                    all.extend((0..*self.others.lock().unwrap()).map(|i| {
                        json!({ "id": format!("other-{i}"), "originator": "made", "status": { "type": "notLoaded" } })
                    }));
                    json!({ "data": all, "nextCursor": null })
                }
                "thread/turns/list" => json!({ "data": [*self.turn.lock().unwrap()] }),
                "thread/loaded/list" => json!({ "data": [ID] }),
                "account/read" => {
                    json!({ "account": { "type": "chatgpt" }, "requiresOpenaiAuth": true })
                }
                "model/list" => json!({ "data": [{ "model": "new", "isDefault": true }] }),
                "thread/start" | "thread/resume" => {
                    after.extend(self.open.lock().unwrap().iter().cloned());
                    opened
                }
                "thread/settings/update" => {
                    let mut settings = m["params"].clone();
                    settings["approvalPolicy"] = self.policy.into();
                    after.push(notice(
                        "thread/settings/updated",
                        json!({ "threadId": ID, "threadSettings": settings }),
                    ));
                    json!({})
                }
                "turn/start" => {
                    let turn = json!({ "id": "2", "status": "inProgress" });
                    *self.turn.lock().unwrap() = turn.clone();
                    json!({ "turn": turn })
                }
                _ => json!({}),
            };
            let mut all = vec![json!({ "id": m["id"], "result": result })];
            all.extend(after);
            all
        }

        /// Работающая сессия с открытым запросом.
        fn ask(&self) {
            *self.status.lock().unwrap() =
                json!({ "type": "active", "activeFlags": ["waitingOnApproval"] });
            *self.turn.lock().unwrap() = json!({ "id": "2", "status": "inProgress" });
            self.open.lock().unwrap().push(json!({
                "id": 7, "method": "item/commandExecution/requestApproval",
                "params": { "threadId": ID, "itemId": "i", "command": "rm x", "cwd": "/p/app",
                    "availableDecisions": ["accept", "cancel"] } }));
        }

        fn send(&self, all: impl IntoIterator<Item = Value>) {
            self.push.lock().unwrap().extend(all);
        }

        fn odd(&self, method: &'static str, refuses: bool) {
            self.odd.lock().unwrap().insert(method, refuses);
        }

        fn resumes(&self, id: &'static str, policy: Option<&'static str>) {
            self.resume.lock().unwrap().insert(id, policy);
        }

        fn called(&self, method: &str) -> Vec<Value> {
            let calls = self.calls.lock().unwrap();
            let matching = calls.iter().filter(|(m, _)| m == method);
            matching.map(|(_, params)| params.clone()).collect()
        }

        fn hang_up(&self) {
            for stream in self.streams.lock().unwrap().drain(..) {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }

    /// Потоки сервера держат `Fake` сами, поэтому убирает за тестом отдельный владелец.
    struct Server(Arc<Fake>);

    impl std::ops::Deref for Server {
        type Target = Fake;
        fn deref(&self) -> &Fake {
            &self.0
        }
    }

    impl Drop for Server {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn notice(method: &str, params: Value) -> Value {
        json!({ "method": method, "params": params })
    }

    fn resolved(id: &Value) -> Value {
        notice(
            "serverRequest/resolved",
            json!({ "threadId": ID, "requestId": id }),
        )
    }

    fn settings(id: &str, policy: &str) -> Value {
        let mut settings = Value::Object(turn_guard("/p/app"));
        settings["approvalPolicy"] = policy.into();
        let params = json!({ "threadId": id, "threadSettings": settings });
        notice("thread/settings/updated", params)
    }

    fn turn(id: &str, turn: &str, status: &str) -> Value {
        let method = match status {
            "inProgress" => "turn/started",
            _ => "turn/completed",
        };
        let turn = json!({ "id": turn, "status": status });
        notice(method, json!({ "threadId": id, "turn": turn }))
    }

    fn status(id: &str, flags: Value) -> Value {
        let status = json!({ "type": "active", "activeFlags": flags });
        notice(
            "thread/status/changed",
            json!({ "threadId": id, "status": status }),
        )
    }

    fn request(id: u32, thread: &str) -> Value {
        let params = json!({ "threadId": thread, "itemId": format!("i{id}"), "command": format!("rm {id}"), "cwd": "/p/app" });
        json!({ "id": id, "method": "item/commandExecution/requestApproval", "params": params })
    }

    fn made(fake: &Fake) -> (Codex, Arc<Hub>) {
        let quick = Pace {
            call: Duration::from_secs(2),
            echo: Duration::from_millis(200),
            pause: Duration::from_millis(10),
            max_pause: Duration::from_millis(50),
            ..Pace::default()
        };
        paced(fake, quick)
    }

    fn paced(fake: &Fake, pace: Pace) -> (Codex, Arc<Hub>) {
        let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
        let mut codex = Codex::new(&fake.dir, hub.clone());
        Arc::get_mut(&mut codex.0).unwrap().pace = pace;
        // Сервер уже есть, программу не запускают.
        codex.set_binary(Some(Path::new("/usr/bin/false"))).unwrap();
        (codex, hub)
    }

    fn reply(codex: &Codex, text: &str) -> Result<()> {
        let link = codex.0.ready()?;
        codex.0.say(&link, ID, text)
    }

    fn see(codex: &Codex, hub: &Hub) -> Option<(Session, Activity)> {
        let session = codex.list().ok()?.pop()?;
        hub.sync(std::slice::from_ref(&session), now_ms());
        let activity = hub.view(std::slice::from_ref(&session)).0.remove(ID);
        Some((session, activity.unwrap_or_default()))
    }

    fn until(
        codex: &Codex,
        hub: &Hub,
        ready: impl Fn(&Session, &Activity) -> bool,
    ) -> (Session, Activity) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match see(codex, hub) {
                Some((s, a)) if ready(&s, &a) => return (s, a),
                last => assert!(Instant::now() < deadline, "не дождались: {last:#?}"),
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn nothing_runs_until_the_first_task() {
        let dir = PathBuf::from(format!("/tmp/made-unused-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
        let codex = Codex::new(&dir, hub);
        codex.set_binary(Some(Path::new("/usr/bin/false"))).unwrap();
        assert_eq!(codex.list().unwrap(), []);
        assert!(matches!(codex.0.lock().stage, Stage::Off));

        // Сервер не поднялся: ошибка видна, сам MADE больше не пробует.
        assert!(codex.start(&dir, "x", "").is_err());
        assert!(codex.list().is_err());
        assert!(matches!(codex.0.lock().stage, Stage::Failed(_)));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn only_own_sessions_are_listed_with_their_last_words() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        let (session, activity) = until(&codex, &hub, |_, a| a.summary.is_some());
        assert_eq!((session.id.as_str(), session.phase), (ID, Phase::Done));
        assert_eq!(
            (session.name.as_str(), session.started_at),
            ("задача", Some(5000))
        );
        assert_eq!(activity.summary.as_deref(), Some("готово"));
        assert_eq!(codex.list().unwrap().len(), 1);
    }

    #[test]
    fn text_starts_a_guarded_turn_with_an_available_model() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        reply(&codex, "дальше").unwrap();
        let turn = &fake.called("turn/start")[0];
        assert_eq!(turn["approvalPolicy"], "on-request");
        assert_eq!(turn["approvalsReviewer"], "user");
        assert_eq!(turn["sandboxPolicy"]["type"], "workspaceWrite");
        assert_eq!(turn["model"], "new");
        let resumed = fake.called("thread/resume").pop().unwrap();
        assert_eq!(resumed["approvalPolicy"], "on-request");
        assert_eq!(resumed["sandbox"], "workspace-write");
        until(&codex, &hub, |s, _| s.phase == Phase::Working);

        // Ход идёт, второй текст добавляется к нему.
        reply(&codex, "и ещё").unwrap();
        assert_eq!(fake.called("turn/steer")[0]["expectedTurnId"], "2");
        assert_eq!(fake.called("turn/start").len(), 1);

        // Запись в папку при запуске дописала бы доверие в настройки человека.
        codex.start(Path::new("/p/app"), "новая", "").unwrap();
        assert_eq!(fake.called("thread/start")[0]["sandbox"], "read-only");
    }

    #[test]
    fn launch_args_reach_the_new_session_and_its_model_is_not_replaced() {
        let fake = Fake::run("on-request");
        let (codex, _hub) = made(&fake);
        let project = Path::new("/p/app");
        let args = "-m new -c model_reasoning_effort=low";
        codex.start(project, "x", args).unwrap();
        let started = &fake.called("thread/start")[0];
        assert_eq!(started["model"], "new");
        assert_eq!(started["approvalPolicy"], "on-request");
        let own = "features.default_mode_request_user_input";
        assert_eq!(
            started["config"],
            json!({ own: true, "model_reasoning_effort": "low" })
        );
        assert_eq!(fake.called("turn/start")[0]["model"], Value::Null);

        let e = codex.start(project, "x", "-m gone").unwrap_err();
        assert!(e.message.contains("gone"), "{e:?}");
        assert!(codex.start(project, "x", "--yolo").is_err());
        assert_eq!(fake.called("turn/start").len(), 1);
        assert_eq!(fake.called("thread/start").len(), 2);
    }

    #[test]
    fn other_approval_policy_stops_the_turn() {
        let fake = Fake::run("never");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        let e = reply(&codex, "дальше").unwrap_err();
        assert!(e.message.contains("never"), "{e:?}");
        assert!(codex.start(Path::new("/p/app"), "x", "").is_err());
        assert!(fake.called("turn/start").is_empty());
    }

    #[test]
    fn request_survives_a_break_and_is_answered_once() {
        let fake = Fake::run("on-request");
        fake.ask();
        let (codex, hub) = made(&fake);
        let asked = |_: &Session, a: &Activity| a.asks.len() == 1;
        let old = until(&codex, &hub, asked).1.asks.remove(0);
        fake.hang_up();
        let back = until(&codex, &hub, |_, a| {
            a.asks.first().is_some_and(|x| x.id() != old.id())
        });
        assert_eq!(back.1.asks.len(), 1);
        assert!(hub.decide(old.id(), true, None).is_err());

        // Ответ ушёл, но сервер молчит: это не успех, и запрос остаётся.
        *fake.confirms.lock().unwrap() = false;
        let (own, lost) = (hub.clone(), back.1.asks[0].id().to_string());
        let answering = thread::spawn(move || own.decide(&lost, true, None));
        while fake.called("answer").is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(hub.decide(back.1.asks[0].id(), true, None).is_err());
        fake.hang_up();
        assert!(answering.join().unwrap().is_err());
        assert_eq!(fake.called("answer").len(), 1);

        *fake.confirms.lock().unwrap() = true;
        let last = until(&codex, &hub, |_, a| {
            a.asks
                .first()
                .is_some_and(|x| x.id() != back.1.asks[0].id())
        });
        hub.decide(last.1.asks[0].id(), true, None).unwrap();
        assert_eq!(
            fake.called("answer")[1]["result"],
            json!({ "decision": "accept" })
        );
        assert!(see(&codex, &hub).unwrap().1.asks.is_empty());
    }

    #[test]
    fn request_answered_elsewhere_disappears() {
        let fake = Fake::run("on-request");
        fake.ask();
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, a| a.asks.len() == 1);
        fake.push.lock().unwrap().push(resolved(&json!(7)));
        let (_, a) = until(&codex, &hub, |_, a| a.asks.is_empty());
        assert!(
            a.agents[0]
                .steps
                .iter()
                .all(|s| !s.text.contains("терминал")),
            "{a:?}"
        );
        assert!(hub.asks().open.is_empty());
    }

    #[test]
    fn unknown_request_is_left_to_the_terminal() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        let params = json!({ "threadId": ID, "permissions": { "network": true } });
        fake.push.lock().unwrap().extend([
            json!({ "id": 8, "method": "item/permissions/requestApproval", "params": params }),
            json!({ "id": 9, "method": "attestation/generate", "params": {} }),
        ]);
        while fake.called("answer").is_empty() {
            thread::sleep(Duration::from_millis(5));
        }
        // Ошибка протокола — только на запрос не к человеку.
        let answers = fake.called("answer");
        assert_eq!((answers.len(), &answers[0]["id"]), (1, &json!(9)));
        assert!(answers[0]["error"].is_object());
        let shown = hub.asks();
        assert_eq!(shown.open[ID].len(), 1);
        assert!(hub.decide(&shown.open[ID][0].id, true, None).is_err());
    }

    fn eventually(ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "не дождались");
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn one_broken_session_does_not_hide_the_rest() {
        let fake = Fake::run("on-request");
        fake.odd("thread/resume", true);
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |s, _| s.id == ID);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(fake.called("thread/resume").len(), 1);
        assert_eq!(fake.called("initialize").len(), 1);
    }

    #[test]
    fn passing_failure_heals_by_itself() {
        let fake = Fake::run("on-request");
        fake.odd("initialize", true);
        let (codex, hub) = made(&fake);
        eventually(|| codex.list().is_err() && fake.called("initialize").len() > 2);
        fake.odd.lock().unwrap().clear();
        until(&codex, &hub, |_, _| true);
    }

    #[test]
    fn pause_grows_and_a_person_does_not_wait_for_it() {
        let fake = Fake::run("on-request");
        fake.odd("thread/list", false);
        let pace = Pace {
            call: Duration::from_millis(20),
            pause: Duration::from_millis(30),
            ..Pace::default()
        };
        let (codex, _hub) = paced(&fake, pace);
        assert!(codex.list().is_err());
        thread::sleep(Duration::from_millis(900));
        // Без роста паузы попыток было бы около восемнадцати.
        assert!(fake.called("initialize").len() <= 6);
        fake.odd.lock().unwrap().clear();
        let asked = Instant::now();
        codex.0.ready().unwrap();
        assert!(asked.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn late_news_from_an_old_connection_changes_nothing() {
        let fake = Fake::run("on-request");
        fake.ask();
        fake.odd("initialize", false);
        let pace = Pace {
            call: Duration::from_millis(100),
            ..Pace::default()
        };
        let (codex, hub) = paced(&fake, pace);
        assert!(codex.list().is_err());
        fake.odd.lock().unwrap().clear();
        codex.0.ready().unwrap();
        let id = until(&codex, &hub, |_, a| a.asks.len() == 1).1.asks[0]
            .id()
            .to_string();
        // Соединение, на котором сервер промолчал, закрыто, а не брошено.
        let old = fake.streams.lock().unwrap().remove(0);
        eventually(|| old.shutdown(Shutdown::Both).is_err());
        let other = Fake::run("on-request");
        let stream = UnixStream::connect(other.dir.join("codex.sock")).unwrap();
        let old = Link::open(stream, codex.0.pace.call, |_| {}).unwrap();
        codex.0.receive(&old, Incoming::Closed);
        assert!(hub.is_waiting(&id));
        assert!(matches!(codex.0.lock().stage, Stage::Ready));
    }

    #[test]
    fn missing_program_does_not_hide_a_connected_server() {
        let fake = Fake::run("on-request");
        fake.ask();
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, a| a.asks.len() == 1);
        fs::remove_file(fake.dir.join("codex-used")).unwrap();
        hub.sync(&codex.list().unwrap(), now_ms() + 11_000);
        assert_eq!(hub.asks().open[ID].len(), 1);
    }

    #[test]
    fn turn_with_other_settings_gets_no_text() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        fake.send([
            settings(ID, "never"),
            status(ID, json!([])),
            turn(ID, "3", "inProgress"),
            // На идущий ход возврат настроек уже не действует.
            settings(ID, "on-request"),
        ]);
        until(&codex, &hub, |s, _| s.phase == Phase::Working);
        eventually(|| codex.0.lock().threads.is_safe(ID));
        assert!(reply(&codex, "удали лишнее").is_err());
        assert!(fake.called("turn/steer").is_empty());
    }

    /// Ход субагента, о настройках которого сервер отвечает `policy`.
    fn agent_turn(
        fake: &Fake,
        codex: &Codex,
        id: &'static str,
        n: &str,
        policy: Option<&'static str>,
    ) {
        codex.0.lock().threads.adopt_agent(id, ID, "дело");
        fake.resumes(id, policy);
        fake.send([status(id, json!([])), turn(id, n, "inProgress")]);
    }

    fn asked_about(fake: &Fake, id: &str) -> usize {
        let all = fake.called("thread/resume");
        all.iter().filter(|p| p["threadId"] == id).count()
    }

    fn step(codex: &Codex, hub: &Hub, words: &str) {
        until(codex, hub, |_, a| {
            let said = |s: &crate::activity::Step| s.text.contains(words);
            a.agents.iter().any(|a| a.steps.iter().any(said))
        });
    }

    #[test]
    fn every_turn_of_a_subagent_is_checked() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        reply(&codex, "дальше").unwrap();
        agent_turn(&fake, &codex, "sub", "5", Some("on-request"));
        eventually(|| codex.0.lock().threads.is_turn_safe("sub") == Some(true));
        fake.send([turn("sub", "5", "completed")]);
        agent_turn(&fake, &codex, "sub", "6", Some("never"));
        step(&codex, &hub, "спрашивали бы не у тебя");
        eventually(|| !fake.called("turn/interrupt").is_empty());
        fake.send([turn("sub", "6", "interrupted")]);
        // Прошлые настройки не бросают тень на новый ход.
        agent_turn(&fake, &codex, "sub", "7", Some("on-request"));
        eventually(|| codex.0.lock().threads.is_turn_safe("sub") == Some(true));
        thread::sleep(Duration::from_millis(100));
        let stopped = fake.called("turn/interrupt");
        assert_eq!(stopped, [json!({ "threadId": "sub", "turnId": "6" })]);
    }

    #[test]
    fn subagent_with_unknown_settings_is_stopped_after_retries() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        reply(&codex, "дальше").unwrap();
        agent_turn(&fake, &codex, "sub", "5", None);
        step(&codex, &hub, "не удалось узнать");
        eventually(|| fake.called("turn/interrupt").len() == 1);
        assert_eq!(asked_about(&fake, "sub"), AGENT_TRIES);
    }

    #[test]
    fn one_refusal_about_a_subagent_is_forgiven() {
        let fake = Fake::run("on-request");
        let slow = Pace {
            pause: Duration::from_millis(200),
            ..Pace::default()
        };
        let (codex, hub) = paced(&fake, slow);
        until(&codex, &hub, |_, _| true);
        reply(&codex, "дальше").unwrap();
        agent_turn(&fake, &codex, "sub", "5", None);
        eventually(|| asked_about(&fake, "sub") == 1);
        fake.resumes("sub", Some("on-request"));
        eventually(|| codex.0.lock().threads.is_turn_safe("sub") == Some(true));
        thread::sleep(Duration::from_millis(700));
        assert!(fake.called("turn/interrupt").is_empty());
    }

    /// После подключения ход главного закончен, его настройки видны только у сессии.
    #[test]
    fn subagent_of_a_terminal_turn_is_left_alone() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        assert_eq!(codex.0.lock().threads.is_turn_safe(ID), None);
        agent_turn(&fake, &codex, "sub", "5", Some("never"));
        eventually(|| codex.0.lock().threads.is_turn_safe("sub") == Some(false));
        thread::sleep(Duration::from_millis(100));
        assert!(fake.called("turn/interrupt").is_empty());
    }

    #[test]
    fn settings_are_forgotten_when_the_session_is_unloaded() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        reply(&codex, "дальше").unwrap();
        let unloaded = json!({ "threadId": ID, "status": { "type": "notLoaded" } });
        fake.send([
            turn(ID, "2", "completed"),
            notice("thread/status/changed", unloaded),
        ]);
        eventually(|| !codex.0.lock().threads.is_loaded(ID));
        // Терминал загрузил сессию сам и начал ход, о настройках MADE не узнал.
        *fake.turn.lock().unwrap() = json!({ "id": "3", "status": "inProgress" });
        fake.resumes(ID, Some("never"));
        fake.send([status(ID, json!([]))]);
        eventually(|| codex.0.lock().threads.is_turn_safe(ID) == Some(false));
        assert!(reply(&codex, "удали лишнее").is_err());
        assert!(fake.called("turn/steer").is_empty());
    }

    #[test]
    fn text_for_a_finished_subagent_goes_to_the_main_one() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        codex.0.lock().threads.adopt_agent("sub", ID, "дело");
        agent_turn(&fake, &codex, "sub", "5", Some("on-request"));
        eventually(|| codex.0.lock().threads.is_turn_safe("sub") == Some(true));
        fake.odd("turn/steer", true);
        let link = codex.0.ready().unwrap();
        thread::scope(|s| {
            let saying = s.spawn(|| codex.0.say(&link, "sub", "не так"));
            eventually(|| !fake.called("turn/steer").is_empty());
            fake.send([turn("sub", "5", "completed")]);
            saying.join().unwrap().unwrap();
        });
        assert_eq!(fake.called("turn/start")[0]["threadId"], ID);
    }

    #[test]
    fn subagent_request_outlives_polls_and_has_no_limit() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        codex.0.lock().threads.adopt_agent("sub", ID, "дело");
        fake.send([request(100, "sub")]);
        fake.send((0..20).map(|i| request(i, ID)));
        fake.send([status(ID, json!(["waitingOnApproval"]))]);
        until(&codex, &hub, |s, a| {
            a.asks.len() == 21 && s.phase != Phase::Done
        });
        fake.send((0..20).map(|i| resolved(&json!(i))));
        fake.send([status(ID, json!([]))]);
        until(&codex, &hub, |s, a| {
            a.asks.len() == 1 && s.phase == Phase::Working
        });
        // Дольше, чем запросы хуков живут без подтверждения опросом.
        hub.sync(&codex.list().unwrap(), now_ms() + 60_000);
        assert_eq!(hub.asks().open[ID].len(), 1);
    }

    #[test]
    fn refusal_after_someone_allowed_is_not_a_success() {
        for (outcome, refused) in [("declined", true), ("completed", false), ("failed", false)] {
            let fake = Fake::run("on-request");
            *fake.outcome.lock().unwrap() = outcome;
            fake.ask();
            let (codex, hub) = made(&fake);
            let (_, a) = until(&codex, &hub, |_, a| a.asks.len() == 1);
            let answer = hub.decide(a.asks[0].id(), false, None);
            assert_eq!(answer.is_ok(), refused, "{answer:?}");
            assert!(hub.asks().open.is_empty());
        }
    }

    #[test]
    fn strange_messages_do_not_break_the_connection() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        fake.send([json!([1]), json!(1), notice("turn/started", json!([1]))]);
        fake.send([request(1, ID)]);
        until(&codex, &hub, |_, a| a.asks.len() == 1);
        assert_eq!(fake.called("initialize").len(), 1);
    }

    #[test]
    fn only_recent_sessions_are_loaded() {
        let fake = Fake::run("on-request");
        *fake.others.lock().unwrap() = 80;
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        assert_eq!(codex.list().unwrap().len(), MAX_SESSIONS);
        assert_eq!(fake.called("thread/turns/list").len(), MAX_SESSIONS);
    }

    /// Файл сокета остался от умершего сервера, а запускают новый сразу двое.
    #[test]
    fn two_apps_start_one_server() {
        use std::os::unix::fs::PermissionsExt;
        let dir = PathBuf::from(format!("/tmp/made-two-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let program = dir.join("codex");
        let script = "#!/bin/sh\necho x >> \"${0%/*}/log\"\nsleep 0.2\nexec /usr/bin/nc -klU \"${3#unix://}\"\n";
        fs::write(&program, script).unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        drop(UnixListener::bind(dir.join("codex.sock")).unwrap());
        let app = || {
            let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
            let codex = Codex::new(&dir, hub);
            codex.set_binary(Some(&program)).unwrap();
            codex
        };
        let started = thread::scope(|s| {
            let both = [(); 2].map(|()| s.spawn(|| app().0.launch().is_ok()));
            both.map(|t| t.join().unwrap())
        });
        let runs = fs::read_to_string(dir.join("log")).unwrap();
        let path = dir.join("codex.sock").display().to_string();
        let _ = Command::new("/usr/bin/pkill").args(["-f", &path]).status();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!((started, runs.as_str()), ([true; 2], "x\n"));
    }

    #[test]
    fn socket_of_a_living_server_is_kept() {
        let dir = PathBuf::from(format!("/tmp/made-занят-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let socket = dir.join("codex.sock");
        drop(UnixListener::bind(&socket).unwrap());
        let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
        let codex = Codex::new(&dir, hub);
        codex.set_binary(Some(Path::new("/usr/bin/false"))).unwrap();
        let mut server = Command::new("/bin/sh")
            .args(["-c", "sleep 5; :", "codex", "app-server", "--listen"])
            .arg(codex.0.address())
            .process_group(0)
            .spawn()
            .unwrap();
        let busy = codex.0.launch();
        let kept = socket.exists();
        fs::remove_file(&socket).unwrap();
        let starting = codex.0.launch();
        drop(UnixListener::bind(&socket).unwrap());
        let _ = server.kill();
        let _ = server.wait();
        let dead = codex.0.launch();
        let left = socket.exists();
        fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(busy, Err(Trouble::Passing(_))) && kept);
        assert!(matches!(starting, Err(Trouble::Passing(_))));
        assert!(matches!(dead, Err(Trouble::Broken(_))) && !left);
    }

    /// Записанный настоящий ход субагента проходит до того, что видит человек.
    #[test]
    fn subagent_request_belongs_to_the_session() {
        let fake = Fake::run("on-request");
        let (codex, hub) = made(&fake);
        until(&codex, &hub, |_, _| true);
        let all: Value = serde_json::from_str(include_str!("../../fixtures/codex.json")).unwrap();
        let text = all["subagent"].to_string();
        let root = all["subagent"][0]["params"]["threadId"].as_str().unwrap();
        let events: Vec<Value> = serde_json::from_str(&text.replace(root, ID)).unwrap();
        let end = events
            .iter()
            .position(|m| m["method"] == "serverRequest/resolved")
            .unwrap();
        fake.push
            .lock()
            .unwrap()
            .extend(events[..end].iter().cloned());
        let (_, a) = until(&codex, &hub, |_, a| a.asks.len() == 1);
        assert_eq!(a.agents.len(), 2);
        assert!(
            a.agents[1].name.starts_with("Run `touch"),
            "{:?}",
            a.agents[1].name
        );
        assert!(matches!(&a.asks[0], Ask::Permission { agent_id, .. } if agent_id != MAIN));
        fake.push
            .lock()
            .unwrap()
            .extend(events[end..].iter().cloned());
        let (s, a) = until(&codex, &hub, |_, a| a.summary.as_deref() == Some("Denied."));
        assert_eq!(s.phase, Phase::Done);
        assert!(a.asks.is_empty() && a.agents.iter().all(|a| a.ended_at.is_some()));
    }
}

/// Проверка на настоящем Codex. Запуск:
/// `MADE_TEST_REPO=<папка> MADE_TEST_CODEX_MODEL=<модель> cargo test --lib codex::live -- --ignored`,
/// тратит подписку.
#[cfg(test)]
mod live {
    use super::*;
    use crate::{
        activity::{Activity, Ask},
        domain::Phase,
        hub::Config,
        monitor::now_ms,
    };
    use std::env;

    const PERMISSION: Phase = Phase::Waiting(crate::domain::WaitReason::Permission);
    const ANSWER: Phase = Phase::Waiting(crate::domain::WaitReason::Answer);

    struct Made {
        codex: Codex,
        hub: Arc<Hub>,
    }

    impl Made {
        fn new(dir: &Path) -> Self {
            let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
            let codex = Codex::new(dir, hub.clone());
            Self { codex, hub }
        }

        /// Опрос, как в мониторе.
        fn see(&self, id: &str) -> Option<(Session, Activity)> {
            let at = now_ms();
            let all = self.codex.list().ok()?;
            self.hub.sync(&all, at);
            let session = all.into_iter().find(|s| s.id == id)?;
            let activity = self.hub.view(std::slice::from_ref(&session)).0.remove(id);
            Some((session, activity.unwrap_or_default()))
        }

        fn wait(
            &self,
            id: &str,
            what: &str,
            ready: impl Fn(&Session, &Activity) -> bool,
        ) -> Activity {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let seen = self.see(id);
                match seen {
                    Some((s, a)) if ready(&s, &a) => {
                        eprintln!("{what}: {:?} {:?}", s.phase, a.summary);
                        return a;
                    }
                    last if Instant::now() > deadline => panic!("не дождались «{what}»: {last:#?}"),
                    _ => thread::sleep(Duration::from_millis(100)),
                }
            }
        }

        fn asked(&self, id: &str, phase: Phase) -> Ask {
            let ready = |s: &Session, a: &Activity| s.phase == phase && a.asks.len() == 1;
            self.wait(id, "запрос", ready).asks.remove(0)
        }

        fn over(&self, id: &str, phase: Phase) -> Activity {
            self.wait(id, "конец", |s, a| {
                s.phase == phase && a.asks.is_empty()
            })
        }

        fn reply(&self, id: &str, text: &str) {
            let link = self.codex.0.ready().unwrap();
            self.codex.0.say(&link, id, text).unwrap();
        }
    }

    #[test]
    #[ignore = "запускает настоящие сессии"]
    fn full_cycle() {
        let repo = env::var("MADE_TEST_REPO").expect("папка проекта");
        let repo = Path::new(&repo).canonicalize().unwrap();
        let settings = shell_env::home().join(".codex/config.toml");
        let before = fs::read(&settings).unwrap_or_default();
        // Временная папка macOS длиннее, чем помещается в адрес сокета.
        let dir = PathBuf::from(format!("/tmp/made-cx-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let kill = || {
            let pattern = format!("unix://{}", dir.join("codex.sock").display());
            Command::new("/usr/bin/pkill")
                .args(["-9", "-f", &pattern])
                .status()
                .unwrap();
        };
        // Вне рабочей папки и /tmp: туда песочница без спроса не пустит.
        let target = shell_env::home().join("Library/Caches/made-codex-live.txt");
        let _ = fs::remove_file(&target);
        let touch = format!(
            "Run exactly `touch {}`, requesting approval to run it outside the sandbox. If it is refused, don't retry, reply denied.",
            target.display()
        );

        let made = Made::new(&dir);
        assert_eq!(made.codex.list().unwrap(), []);
        assert!(
            !dir.join("codex.sock").exists(),
            "сервер запущен без задачи"
        );

        let model = env::var("MADE_TEST_CODEX_MODEL").expect("имя модели");
        let args = format!("-m {model} -c model_reasoning_effort=low");
        let e = made
            .codex
            .start(&repo, &touch, "-m no-such-model")
            .unwrap_err();
        assert!(e.message.contains("no-such-model"), "{e:?}");
        let id = made.codex.start(&repo, &touch, &args).unwrap();
        // Что действует в самом ходе, а не что попросили.
        let chosen = |made: &Made| {
            let link = made.codex.0.ready().unwrap();
            let params = json!({ "threadId": id, "excludeTurns": true });
            let now = link.call("thread/resume", params).unwrap();
            eprintln!("модель: {} {}", now["model"], now["reasoningEffort"]);
            assert_eq!(
                (&now["model"], &now["reasoningEffort"]),
                (&json!(model), &json!("low"))
            );
        };
        chosen(&made);
        let ask = made.asked(&id, PERMISSION);
        assert!(
            matches!(&ask, Ask::Permission { detail, .. }
            if detail.contains("/bin/zsh -lc 'touch") && detail.contains(&*repo.to_string_lossy())),
            "{ask:?}"
        );
        made.hub.decide(ask.id(), true, None).unwrap();
        made.over(&id, Phase::Done);
        assert!(target.exists());
        fs::remove_file(&target).unwrap();

        // Клиент переподключается, пока запрос открыт.
        made.reply(&id, &touch);
        let ask = made.asked(&id, PERMISSION);
        let link = made.codex.0.ready().unwrap();
        link.close();
        let again = made.wait(&id, "запрос вернулся", |_, a| {
            a.asks.len() == 1 && a.asks[0].id() != ask.id()
        });
        assert!(made.hub.decide(ask.id(), true, None).is_err());
        let words = "Reply with only the word lime.";
        made.hub
            .decide(again.asks[0].id(), false, Some(words))
            .unwrap();
        let a = made.wait(&id, "ответ на отказ", |s, a| {
            s.phase == Phase::Done && a.summary.is_some()
        });
        assert!(a.summary.unwrap().to_lowercase().contains("lime"));
        assert!(!target.exists());

        made.reply(&id, "Ask me with the request_user_input tool one question: Red or Blue? Then reply with only my answer.");
        let ask = made.asked(&id, ANSWER);
        made.hub.answer(ask.id(), &["Blue".into()]).unwrap();
        assert!(made
            .over(&id, Phase::Done)
            .summary
            .unwrap()
            .contains("Blue"));

        made.reply(&id, "Run exactly `sleep 50` and wait for it.");
        made.wait(&id, "команда", |_, a| {
            a.agents[0]
                .steps
                .last()
                .is_some_and(|s| s.text.contains("sleep 50"))
        });
        made.reply(&id, "Remember the word plum.");
        made.codex.stop(&id).unwrap();
        made.over(&id, Phase::Stopped);

        // Ход, начатый в терминале без вопросов к человеку, текста не получает.
        let link = made.codex.0.ready().unwrap();
        let read_only = json!({ "type": "readOnly", "networkAccess": false });
        let input = message("Run exactly `sleep 30` and wait for it.");
        let foreign = json!({ "threadId": id, "approvalPolicy": "never", "sandboxPolicy": read_only, "input": input });
        link.call("turn/start", foreign).unwrap();
        made.wait(&id, "чужой ход", |s, _| s.phase == Phase::Working);
        let refused = made.codex.0.say(&link, &id, "hi").unwrap_err();
        assert!(refused.message.contains("Этот ход"), "{refused:?}");
        made.codex.stop(&id).unwrap();
        made.over(&id, Phase::Stopped);

        // Остановка при открытом запросе закрывает и его.
        made.reply(&id, &touch);
        let ask = made.asked(&id, PERMISSION);
        made.codex.stop(&id).unwrap();
        made.over(&id, Phase::Stopped);
        assert!(made.hub.decide(ask.id(), true, None).is_err());

        // Субагент сам не останавливается вместе с главным.
        made.reply(&id, "Spawn one subagent whose task is: run exactly `sleep 40`. Wait for it, then reply done.");
        let a = made.wait(&id, "субагент", |_, a| {
            let sleeps = |s: &crate::activity::Step| s.text.contains("sleep 40");
            a.agents
                .last()
                .is_some_and(|a| a.id != crate::activity::MAIN && a.steps.iter().any(sleeps))
        });
        let stopped_by_us = |s: &crate::activity::Step| s.text.starts_with("остановлен");
        assert!(!a.agents.iter().any(|a| a.steps.iter().any(stopped_by_us)));
        made.codex.stop(&id).unwrap();
        made.wait(&id, "остановились все", |s, a| {
            s.phase == Phase::Stopped && a.agents.iter().all(|a| a.ended_at.is_some())
        });

        // Другой MADE на том же сервере видит ту же сессию.
        let next = Made::new(&dir);
        next.over(&id, Phase::Stopped);

        // Сервер умер посреди запроса, MADE поднял новый.
        next.reply(&id, &touch);
        next.asked(&id, PERMISSION);
        chosen(&next);
        assert!(next.codex.0.is_served().unwrap());
        kill();
        next.over(&id, Phase::Stopped);
        assert!(!target.exists());

        let link = next.codex.0.ready().unwrap();
        link.call("thread/delete", json!({ "threadId": id }))
            .unwrap();
        for made in [&made, &next] {
            made.codex
                .set_binary(Some(Path::new("/usr/bin/false")))
                .unwrap();
        }
        kill();
        thread::sleep(Duration::from_secs(1));
        fs::remove_dir_all(&dir).unwrap();
        assert!(
            fs::read(&settings).unwrap_or_default() == before,
            "настройки Codex изменились"
        );
    }
}
