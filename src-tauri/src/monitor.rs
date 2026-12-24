//! Связывает опрос, правила, базу и окно.

use crate::strings::{say, t};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    activity::{Activity, Source},
    domain::{self, Card, Change, Phase, Project, Provider, Session, Tracker},
    driver::Driver,
    error::Result,
    hook_settings::{self, Plan},
    hub::{Hub, Signal},
    models::Choice,
    notifier,
    settings::Settings,
    store::Store,
    strings,
    terminal::Program,
};

const INTERVAL: Duration = Duration::from_millis(1500);
/// Окно обновляется не чаще: события идут пачками.
const FRAME: Duration = Duration::from_millis(100);
const EVENT: &str = "snapshot";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    /// Растёт с каждым снимком: ответ команды может прийти позже более нового события.
    revision: u64,
    /// `false`, пока не было ни одного удачного опроса.
    loaded: bool,
    cards: Vec<Card>,
    settings: Settings,
    activity: HashMap<String, Activity>,
    projects: Vec<Project>,
    /// Установленные агенты в порядке показа.
    providers: Vec<Provider>,
    error: Option<String>,
    claude_path: Option<String>,
}

impl Snapshot {
    fn same_as(&self, other: &Self) -> bool {
        *self
            == Self {
                revision: self.revision,
                ..other.clone()
            }
    }
}

struct Inner {
    revision: u64,
    store: Store,
    settings: Settings,
    tracker: Tracker,
    sessions: Vec<Session>,
    projects: Vec<String>,
    /// Чем в последний раз запускали задачу, по папкам.
    launched: HashMap<String, Provider>,
    /// Кто ведёт запущенную сессию, пока её нет в списке.
    started: HashMap<String, Provider>,
    /// Кто хотя бы раз ответил на опрос.
    answered: HashSet<Provider>,
    /// Чьи сессии попадали в список. По нему видно, кто может сказать, что её больше нет.
    owners: HashMap<String, Provider>,
    /// Есть изменения, которые ещё не попали в базу.
    dirty: bool,
    error: Option<String>,
}

struct Poll {
    /// Когда опрос начался.
    at: i64,
    answered: Vec<Provider>,
    /// Только от тех, кто ответил.
    sessions: Vec<Session>,
    /// Сессии тех, кто ответил, которых в списке больше нет.
    gone: HashSet<String>,
    error: Option<String>,
}

pub struct Monitor {
    inner: Mutex<Inner>,
    /// Поднят, когда ждать следующего опроса не нужно.
    hurry: Signal,
    hub: Arc<Hub>,
    /// В порядке показа.
    drivers: Vec<Box<dyn Driver>>,
    /// Последний показанный план: применить можно только его.
    plan: Mutex<Option<Plan>>,
    /// Ответ и остановка одной сессии идут по очереди, иначе появится её копия.
    acting: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Monitor {
    pub fn new(
        store: Store,
        hub: Arc<Hub>,
        drivers: Vec<Box<dyn Driver>>,
    ) -> rusqlite::Result<Self> {
        let tracker = Tracker::new(store.load_memory()?);
        let projects = store.projects()?;
        let launched = store.launches()?;
        let settings = store.settings()?;
        Ok(Self {
            inner: Mutex::new(Inner {
                revision: 0,
                store,
                settings,
                tracker,
                sessions: vec![],
                projects,
                launched,
                started: HashMap::new(),
                answered: HashSet::new(),
                owners: HashMap::new(),
                dirty: false,
                error: None,
            }),
            hurry: Signal::default(),
            hub,
            drivers,
            plan: Mutex::default(),
            acting: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("поток монитора упал")
    }

    pub fn snapshot(&self) -> Snapshot {
        self.lock().snapshot(&self.hub, &self.drivers)
    }

    pub fn mark_reviewed(&self, id: &str) -> Result<Snapshot> {
        let mut inner = self.lock();
        inner.tracker.mark_reviewed(id);
        inner.dirty = true;
        inner.save()?;
        Ok(inner.snapshot(&self.hub, &self.drivers))
    }

    /// Пустой путь возвращает автоматический поиск.
    pub fn set_claude_path(&self, path: &str) -> Result<()> {
        let path = Some(path.trim()).filter(|p| !p.is_empty());
        let claude = self.driver(Provider::Claude)?;
        let old = self.lock().store.claude_path()?;
        claude.set_binary(path.map(Path::new))?;
        if let Err(e) = self.lock().store.set_claude_path(path) {
            // Иначе новый путь действовал бы только до перезапуска. Прежний мог
            // уже исчезнуть, но важнее ошибка базы.
            let _ = claude.set_binary(old.as_deref().map(Path::new));
            return Err(e.into());
        }
        self.refresh();
        Ok(())
    }

    pub fn save_voice_choice(&self, choice: &Choice) -> Result<()> {
        Ok(self.lock().store.save_voice_choice(choice)?)
    }

    pub fn set_settings(&self, value: Value) -> Result<()> {
        self.change_settings(Settings::parse(value)?, now_ms())
    }

    /// Действует сразу, в том числе на уже удержанные запросы.
    pub fn change_settings(&self, settings: Settings, now: i64) -> Result<()> {
        let mut inner = self.lock();
        inner.store.save_settings(&settings)?;
        inner.settings = settings;
        self.hub
            .hand_over(&inner.sessions, settings.handover_ms(), now);
        drop(inner);
        self.hub.changed.raise();
        Ok(())
    }

    pub fn add_project(&self, path: &str) -> Result<Project> {
        self.change_projects(|store| store.add_project(path))?;
        Ok(Project::new(path, true, &self.lock().launched))
    }

    pub fn remove_project(&self, path: &str) -> Result<()> {
        self.change_projects(|store| store.remove_project(path))
    }

    fn change_projects(&self, change: impl Fn(&Store) -> rusqlite::Result<()>) -> Result<()> {
        let mut inner = self.lock();
        change(&inner.store)?;
        inner.projects = inner.store.projects()?;
        drop(inner);
        self.refresh();
        Ok(())
    }

    pub fn start_task(&self, project: &str, prompt: &str, provider: Provider) -> Result<String> {
        let id = self.driver(provider)?.start(Path::new(project), prompt)?;
        let mut inner = self.lock();
        inner.started.insert(id.clone(), provider);
        inner.launched.insert(project.into(), provider);
        // Задача уже идёт: ошибка здесь подтолкнула бы запустить её второй раз.
        if let Err(e) = inner.store.save_launch(project, provider) {
            eprintln!("не удалось запомнить агента папки: {e}");
        }
        drop(inner);
        self.refresh();
        Ok(id)
    }

    /// Состояние проверяем заново: по устаревшему можно открыть копию разговора.
    pub fn reply(&self, short_id: &str, text: &str) -> Result<()> {
        let turn = self.turn(short_id);
        let _turn = turn.lock().expect("поток монитора упал");
        let driver = self.owner(short_id)?;
        let session = driver.session(short_id)?.ok_or(t(
            "Такой сессии больше нет",
            "That session no longer exists",
        ))?;
        driver.reply(&session, text)?;
        self.refresh();
        Ok(())
    }

    fn turn(&self, short_id: &str) -> Arc<Mutex<()>> {
        let mut acting = self.acting.lock().expect("поток монитора упал");
        acting.entry(short_id.into()).or_default().clone()
    }

    pub fn stop(&self, short_id: &str) -> Result<()> {
        let turn = self.turn(short_id);
        let _turn = turn.lock().expect("поток монитора упал");
        self.owner(short_id)?.stop(short_id)?;
        self.refresh();
        Ok(())
    }

    pub fn attach(&self, short_id: &str) -> Result<Program> {
        self.owner(short_id)?.attach(short_id)
    }

    /// Подтверждать доверие в терминале просит только Claude Code.
    pub fn trust(&self, project: &str) -> Result<Program> {
        self.driver(Provider::Claude)?.trust(Path::new(project))
    }

    fn driver(&self, provider: Provider) -> Result<&dyn Driver> {
        let found = self.drivers.iter().find(|d| d.provider() == provider);
        found.map(|d| &**d).ok_or_else(|| {
            say!(
                "MADE пока не умеет запускать {}",
                "MADE can't run {} yet",
                provider.name()
            )
            .into()
        })
    }

    fn owner(&self, short_id: &str) -> Result<&dyn Driver> {
        let inner = self.lock();
        let known = inner
            .sessions
            .iter()
            .find(|s| s.short_id.as_deref() == Some(short_id))
            .map(|s| s.provider)
            .or_else(|| inner.started.get(short_id).copied());
        drop(inner);
        self.driver(known.unwrap_or(Provider::Claude))
    }

    pub fn decide(&self, ask: &str, allow: bool, message: Option<&str>) -> Result<()> {
        self.drop_answered();
        self.hub.decide(ask, allow, message)
    }

    pub fn answer(&self, ask: &str, answers: &[String]) -> Result<()> {
        self.drop_answered();
        self.hub.answer(ask, answers)
    }

    /// Об ответе в терминале хук не сообщает, поэтому перед решением смотрим
    /// свежий список. Если CLI не ответил, решение всё равно передаём.
    fn drop_answered(&self) {
        self.ask_agents();
    }

    pub fn plan_hooks(&self, install: bool) -> Result<Plan> {
        let settings = self.lock().settings;
        let plan = hook_settings::plan(
            &hook_settings::user_file()?,
            self.hub.endpoint(Source::User),
            &settings,
            install,
        )?;
        *self.plan.lock().expect("поток монитора упал") = Some(plan.clone());
        Ok(plan)
    }

    pub fn apply_hooks(&self, install: bool, diff: &str) -> Result<String> {
        let shown = self.plan.lock().expect("поток монитора упал").take();
        let shown = shown.filter(|p| p.diff == diff).ok_or(t(
            "Сначала посмотри, что изменится в файле",
            "Look at the file changes first",
        ))?;
        hook_settings::apply(
            &hook_settings::user_file()?,
            self.hub.endpoint(Source::User),
            install,
            &shown,
        )
    }

    fn save_activity(&self) -> Result<()> {
        let changes = self.hub.take_unsaved();
        if changes.is_empty() {
            return Ok(());
        }
        let saved = self.lock().store.save_activity(&changes);
        saved.map_err(|e| {
            self.hub.put_back(changes);
            say!(
                "Не удалось сохранить ход сессий: {e}",
                "Couldn't save session activity: {e}"
            )
            .into()
        })
    }

    /// Перед выходом. Сессии работают дальше без MADE.
    pub fn shutdown(&self) {
        self.hub.release_all();
        let _ = self.save_activity();
        // Пустым ответам нужно успеть уйти, иначе в терминалах появится ошибка хука.
        thread::sleep(FRAME);
    }

    fn refresh(&self) {
        self.hurry.raise();
    }

    /// Спрашивает всех агентов и сверяет с ними запросы. CLI вызывается без
    /// блокировки, чтобы окно не ждало его.
    fn ask_agents(&self) -> Poll {
        let mut poll = Poll {
            at: now_ms(),
            answered: vec![],
            sessions: vec![],
            gone: HashSet::new(),
            error: None,
        };
        let mut errors = vec![];
        for driver in &self.drivers {
            match driver.list() {
                Ok(sessions) => {
                    poll.answered.push(driver.provider());
                    poll.sessions.extend(sessions);
                }
                Err(e) => errors.push(e.message),
            }
        }
        let owners = &mut self.lock().owners;
        owners.extend(poll.sessions.iter().map(|s| (s.id.clone(), s.provider)));
        if errors.is_empty() {
            self.hub.sync(&poll.sessions, poll.at);
        } else {
            let listed: HashSet<_> = poll.sessions.iter().map(|s| &s.id).collect();
            let gone = owners
                .iter()
                .filter(|(id, p)| poll.answered.contains(p) && !listed.contains(id));
            poll.gone = gone.map(|(id, _)| id.clone()).collect();
            self.hub.sync_partial(&poll.sessions, &poll.gone, poll.at);
            poll.error = Some(errors.join("\n"));
        }
        poll
    }

    fn poll(&self) -> Vec<Change> {
        let poll = self.ask_agents();
        let saved = self.save_activity();
        let mut guard = self.lock();
        let inner = &mut *guard;
        // Сессии агента, который не ответил, остаются прежними.
        inner
            .sessions
            .retain(|s| !poll.answered.contains(&s.provider));
        inner.sessions.extend(poll.sessions.iter().cloned());
        // Терминал не должен ждать, пока опрос починится.
        self.hub
            .hand_over(&inner.sessions, inner.settings.handover_ms(), now_ms());
        if poll.answered.is_empty() {
            inner.error = poll.error;
            return vec![];
        }
        let mut new = poll.answered;
        new.retain(|p| inner.answered.insert(*p));
        let before = inner.tracker.memory().clone();
        let asks = self.hub.asks();
        let mut changes = if poll.error.is_none() {
            inner
                .tracker
                .update(&poll.sessions, &asks, poll.at, now_ms())
        } else {
            inner
                .tracker
                .update_partial(&poll.sessions, &poll.gone, &asks, poll.at, now_ms())
        };
        inner.dirty |= !new.is_empty() || before != *inner.tracker.memory();
        let unsaved = match inner.dirty {
            true => inner.save().err().map(|e| e.message),
            false => None,
        };
        inner.error = poll.error.or(unsaved).or(saved.err().map(|e| e.message));
        // Окно только что открыли: всё накопленное видно и без уведомлений.
        changes.retain(|c| !new.contains(&c.session.provider));
        changes
    }
}

impl Inner {
    fn save(&mut self) -> Result<()> {
        self.store.save_memory(self.tracker.memory()).map_err(|e| {
            say!(
                "Не удалось сохранить состояние: {e}",
                "Couldn't save the state: {e}"
            )
        })?;
        self.dirty = false;
        Ok(())
    }

    fn snapshot(&mut self, hub: &Hub, drivers: &[Box<dyn Driver>]) -> Snapshot {
        self.revision += 1;
        let (activity, asks) = hub.view(&self.sessions);
        let installed: Vec<_> = drivers
            .iter()
            .filter_map(|d| Some((d.provider(), d.binary()?)))
            .collect();
        Snapshot {
            revision: self.revision,
            loaded: !self.answered.is_empty(),
            cards: self.tracker.cards(&self.sessions, &asks),
            settings: self.settings,
            activity,
            projects: domain::projects(&self.projects, &self.sessions, &self.launched),
            providers: installed.iter().map(|(p, _)| *p).collect(),
            error: self.error.clone().or_else(|| hub.error()),
            claude_path: installed
                .iter()
                .find(|(p, _)| *p == Provider::Claude)
                .map(|(_, path)| path.display().to_string()),
        }
    }
}

pub fn start(app: AppHandle) {
    let window = app.clone();
    thread::spawn(move || show_changes(&window));
    thread::spawn(move || {
        // Спрашивает оболочку до первой блокировки, чтобы окно не ждало её.
        crate::shell_env::path();
        let monitor = app.state::<Monitor>();
        loop {
            for change in monitor.poll() {
                // Пока шёл опрос, на запрос могли ответить.
                let open = |ask: &String| monitor.hub.is_waiting(ask);
                if change.ask.as_ref().map_or(true, open) {
                    notify(&change);
                }
            }
            monitor.hub.changed.raise();
            monitor.hurry.wait(INTERVAL);
        }
    });
}

/// Единственный отправитель снимков, поэтому порядок и частота под контролем.
fn show_changes(app: &AppHandle) {
    let monitor = app.state::<Monitor>();
    let mut shown: Option<Snapshot> = None;
    loop {
        monitor.hub.changed.wait(INTERVAL);
        let snapshot = monitor.snapshot();
        if !shown.as_ref().is_some_and(|s| s.same_as(&snapshot)) {
            let _ = app.emit(EVENT, &snapshot);
            shown = Some(snapshot);
        }
        thread::sleep(FRAME);
    }
}

fn notify(change: &Change) {
    let s = &change.session;
    if !matches!(s.phase, Phase::Waiting(_)) && !change.needs_review {
        return;
    }
    if let Some(text) = strings::notification(s.phase) {
        notifier::show(&s.id, &format!("{}: {text}", s.project), &s.name);
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::Kind, error::Error, hub::Config};
    use std::path::PathBuf;

    /// `list` отдаёт то, что положил тест, `calls` помнит, о чём попросили.
    struct Fake {
        provider: Provider,
        list: Mutex<Result<Vec<Session>>>,
        calls: Mutex<Vec<String>>,
    }

    impl Fake {
        fn new(provider: Provider, list: Result<Vec<Session>>) -> Arc<Self> {
            Arc::new(Self {
                provider,
                list: Mutex::new(list),
                calls: Mutex::default(),
            })
        }

        fn set(&self, list: Result<Vec<Session>>) {
            *self.list.lock().unwrap() = list;
        }

        fn called(&self, what: String) {
            self.calls.lock().unwrap().push(what);
        }
    }

    impl Driver for Arc<Fake> {
        fn provider(&self) -> Provider {
            self.provider
        }
        fn binary(&self) -> Option<PathBuf> {
            Some("/bin/agent".into())
        }
        fn set_binary(&self, path: Option<&Path>) -> Result<()> {
            self.called(format!("binary {path:?}"));
            Ok(())
        }
        fn list(&self) -> Result<Vec<Session>> {
            self.list.lock().unwrap().clone()
        }
        fn start(&self, _: &Path, _: &str) -> Result<String> {
            Ok("new".into())
        }
        fn reply(&self, session: &Session, text: &str) -> Result<()> {
            self.called(format!("reply {} {text}", session.id));
            Ok(())
        }
        fn stop(&self, short_id: &str) -> Result<()> {
            self.called(format!("stop {short_id}"));
            Ok(())
        }
        fn attach(&self, _: &str) -> Result<Program> {
            Err("не нужен".into())
        }
        fn trust(&self, _: &Path) -> Result<Program> {
            Err("не нужен".into())
        }
    }

    fn session(provider: Provider, id: &str, phase: Phase) -> Session {
        Session {
            id: id.into(),
            provider,
            short_id: Some(id.into()),
            project: "p".into(),
            project_path: "/p".into(),
            cwd: "/p".into(),
            name: id.into(),
            kind: Kind::Background,
            alive: true,
            started_at: Some(1),
            phase,
        }
    }

    /// База во временном файле, память о завершённых «a» и «b» и два агента.
    fn two_agents(name: &str, claude: &Arc<Fake>, codex: &Arc<Fake>) -> (PathBuf, Monitor) {
        let path = std::env::temp_dir().join(format!("made-{name}-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = Store::open(&path).unwrap();
        let memory = domain::Memory {
            phase: Phase::Done,
            since: Some(5),
            needs_review: false,
        };
        let ids = ["a", "b"].map(String::from);
        store
            .save_memory(&ids.clone().map(|id| (id, memory.clone())).into())
            .unwrap();
        store
            .save_activity(&ids.map(|id| (id, Some(Activity::default()))))
            .unwrap();
        (path.clone(), with(store, claude, codex))
    }

    fn with(store: Store, claude: &Arc<Fake>, codex: &Arc<Fake>) -> Monitor {
        let config = Config {
            port: 1,
            token: "t".into(),
        };
        let hub = Arc::new(Hub::new(config, store.load_activity().unwrap()));
        let drivers: Vec<Box<dyn Driver>> = vec![Box::new(claude.clone()), Box::new(codex.clone())];
        Monitor::new(store, hub, drivers).unwrap()
    }

    fn down() -> Result<Vec<Session>> {
        Err(Error::from("Codex молчит"))
    }

    #[test]
    fn failed_agent_keeps_its_sessions_while_the_other_updates() {
        use Provider::{Claude, Codex};
        let claude = Fake::new(Claude, Ok(vec![session(Claude, "a", Phase::Done)]));
        let codex = Fake::new(Codex, down());
        let (path, monitor) = two_agents("one-failed", &claude, &codex);
        let phases = |s: &Snapshot| -> HashMap<String, Phase> {
            let cards = s.cards.iter().map(|c| &c.session);
            cards.map(|s| (s.id.clone(), s.phase)).collect()
        };
        assert!(!monitor.snapshot().loaded);

        // Codex молчит с самого запуска: память о его сессиях цела.
        assert!(monitor.poll().is_empty());
        let shown = monitor.snapshot();
        assert!(shown.loaded);
        assert_eq!(shown.error.as_deref(), Some("Codex молчит"));
        assert_eq!(phases(&shown).len(), 1);

        // Прежнее состояние не считается новым: ни уведомления, ни «нужно посмотреть».
        codex.set(Ok(vec![session(Codex, "b", Phase::Done)]));
        assert!(monitor.poll().is_empty());
        let shown = monitor.snapshot();
        assert_eq!(shown.error, None);
        assert!(shown.cards.iter().all(|c| c.since == Some(5)));
        assert_eq!(shown.activity.len(), 2);

        codex.set(down());
        claude.set(Ok(vec![session(Claude, "a", Phase::Working)]));
        assert_eq!(monitor.poll().len(), 1);
        let shown = monitor.snapshot();
        assert_eq!(shown.error.as_deref(), Some("Codex молчит"));
        assert_eq!(
            phases(&shown),
            HashMap::from([("a".into(), Phase::Working), ("b".into(), Phase::Done)])
        );
        assert_eq!(shown.activity.len(), 2);

        // Агент ответил, и сессии у него нет: теперь она исчезла.
        codex.set(Ok(vec![]));
        monitor.poll();
        let shown = monitor.snapshot();
        assert_eq!(phases(&shown).len(), 1);
        assert_eq!(
            monitor
                .hub
                .view(&[session(Codex, "b", Phase::Done)])
                .0
                .len(),
            0
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn silent_agent_does_not_keep_the_dead_sessions_of_others() {
        use Provider::{Claude, Codex};
        let claude = Fake::new(Claude, Ok(vec![session(Claude, "a", Phase::Done)]));
        let codex = Fake::new(Codex, down());
        let (path, monitor) = two_agents("gone", &claude, &codex);
        monitor.poll();
        claude.set(Ok(vec![]));
        monitor.poll();
        // «b» никто ещё не называл своей: может, она у того, кто молчит.
        let known = ["a", "b"].map(|id| session(Claude, id, Phase::Done));
        let activity = monitor.hub.view(&known).0;
        assert_eq!(activity.keys().collect::<Vec<_>>(), ["b"]);
        assert_eq!(
            monitor.lock().tracker.memory().keys().collect::<Vec<_>>(),
            ["b"]
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn commands_reach_the_agent_that_owns_the_session() {
        use Provider::{Claude, Codex};
        let claude = Fake::new(Claude, Ok(vec![session(Claude, "a", Phase::Done)]));
        let codex = Fake::new(Codex, Ok(vec![session(Codex, "b", Phase::Done)]));
        let (path, monitor) = two_agents("owner", &claude, &codex);
        monitor.poll();
        monitor.reply("a", "x").unwrap();
        monitor.reply("b", "y").unwrap();
        // Запущенной сессии ещё нет в списке.
        let id = monitor.start_task("/p", "hi", Codex).unwrap();
        monitor.stop(&id).unwrap();
        assert_eq!(*claude.calls.lock().unwrap(), ["reply a x"]);
        assert_eq!(*codex.calls.lock().unwrap(), ["reply b y", "stop new"]);

        let provider = |m: &Monitor| m.snapshot().projects[0].provider;
        assert_eq!(provider(&monitor), Codex);
        drop(monitor);
        let monitor = with(Store::open(&path).unwrap(), &claude, &codex);
        monitor.poll();
        assert_eq!(provider(&monitor), Codex);
        assert_eq!(monitor.snapshot().providers, [Claude, Codex]);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn unsaved_claude_path_does_not_apply() {
        let claude = Fake::new(Provider::Claude, Ok(vec![]));
        let codex = Fake::new(Provider::Codex, Ok(vec![]));
        let (path, monitor) = two_agents("path", &claude, &codex);
        monitor.set_claude_path("/old").unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch(
            "CREATE TRIGGER full BEFORE INSERT ON settings BEGIN SELECT RAISE(ABORT, 'full'); END;",
        )
        .unwrap();
        assert!(monitor.set_claude_path("/new").is_err());
        let calls = claude.calls.lock().unwrap();
        assert_eq!(calls.last().unwrap(), "binary Some(\"/old\")");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn missing_agent_is_a_clear_error() {
        let path = std::env::temp_dir().join(format!("made-missing-{}.db", std::process::id()));
        let config = Config {
            port: 1,
            token: "t".into(),
        };
        let hub = Arc::new(Hub::new(config, HashMap::new()));
        let monitor = Monitor::new(Store::open(&path).unwrap(), hub, vec![]).unwrap();
        let e = monitor.start_task("/p", "hi", Provider::Codex).unwrap_err();
        assert!(e.message.contains("Codex"), "{e:?}");
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn failed_save_is_repeated() {
        let path = std::env::temp_dir().join(format!("made-monitor-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = Store::open(&path).unwrap();
        let old = ("a".to_string(), Some(Activity::default()));
        store.save_activity(&[old]).unwrap();
        let config = Config {
            port: 1,
            token: "t".into(),
        };
        let hub = Arc::new(Hub::new(config, store.load_activity().unwrap()));
        let monitor = Monitor::new(store, hub.clone(), vec![]).unwrap();
        // Сессии больше нет, запись о ней пора удалить.
        hub.sync(&[], now_ms());

        let other = rusqlite::Connection::open(&path).unwrap();
        other
            .execute_batch("ALTER TABLE activity RENAME TO away")
            .unwrap();
        assert!(monitor.save_activity().is_err());
        other
            .execute_batch("ALTER TABLE away RENAME TO activity")
            .unwrap();
        monitor.save_activity().unwrap();
        let left: i64 = other
            .query_row("SELECT count(*) FROM activity", [], |r| r.get(0))
            .unwrap();
        assert_eq!(left, 0);
        std::fs::remove_file(path).unwrap();
    }
}
