//! Связывает опрос, правила, базу и окно.

use crate::strings::{say, t};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
    sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard},
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    activity::{Activity, Source},
    domain::{self, Card, Change, Launch, Phase, Project, Provider, Session, Tracker},
    driver::Driver,
    error::{bypass, Result},
    hook_settings::{self, Plan},
    hub::{Hub, Signal},
    keeper::Keeper,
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
    /// С чем в последний раз запускали задачу, по папкам.
    launched: HashMap<String, Launch>,
    /// Короткие идентификаторы сессий, которые просили не гасить.
    kept: HashSet<String>,
    /// Законченные сессии, которые человек убрал с экрана. Ожившая возвращается.
    hidden: HashSet<String>,
    /// Ответил ли Claude Code на последний опрос.
    claude_fresh: bool,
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
    /// Параметры запуска проверяются по очереди: иначе раннее изменение, которое
    /// проверялось дольше, затёрло бы позднее.
    checking: Mutex<()>,
    keeper: Keeper,
    /// Занят, пока выполняется то, что нельзя оборвать перезапуском.
    work: RwLock<()>,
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
        let kept = store.kept()?;
        let hidden = store.hidden()?;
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
                kept,
                hidden,
                claude_fresh: false,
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
            checking: Mutex::default(),
            keeper: Keeper::default(),
            work: RwLock::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("поток монитора упал")
    }

    fn working(&self) -> RwLockReadGuard<'_, ()> {
        self.work.read().expect("поток монитора упал")
    }

    /// `None`, если сейчас что-то отправляется. Пока это держат, новое не начнётся.
    pub fn quiet(&self) -> Option<RwLockWriteGuard<'_, ()>> {
        self.work.try_write().ok()
    }

    pub fn settings(&self) -> Settings {
        self.lock().settings.clone()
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

    /// Перестаёт показывать законченные сессии. Сами они и их разговоры остаются у агента.
    pub fn hide(&self, ids: &[String]) -> Result<()> {
        let mut inner = self.lock();
        // Пока человек нажимал, сессию могли продолжить.
        let over = inner.sessions.iter().filter(|s| !s.alive);
        let over = over.filter(|s| ids.contains(&s.id)).map(|s| s.id.clone());
        let hidden = inner.hidden.iter().cloned().chain(over).collect();
        inner.set_hidden(hidden)?;
        drop(inner);
        self.hub.changed.raise();
        Ok(())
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

    /// Меняет только присланные поля: остальные окно могло помнить старыми.
    /// `consent`: человек согласен на параметры, с которыми не спрашивают разрешений.
    pub fn set_settings(&self, change: &Value, consent: bool) -> Result<()> {
        let has_args = ["claudeArgs", "codexArgs"]
            .iter()
            .any(|key| !change[key].is_null());
        let _turn = has_args.then(|| self.checking.lock().expect("поток монитора упал"));
        let old = self.settings();
        let new = old.with(change)?;
        let mut bypasses = false;
        // Агент отвечает долго, поэтому спрашиваем его без общей блокировки.
        for provider in [Provider::Claude, Provider::Codex] {
            let args = new.args(provider);
            if args != old.args(provider) {
                bypasses |= self.driver(provider)?.check_args(args)?;
            }
        }
        if bypasses && !consent {
            return Err(bypass());
        }
        self.change_settings(change, now_ms())
    }

    /// Действует сразу, в том числе на уже удержанные запросы.
    pub fn change_settings(&self, change: &Value, now: i64) -> Result<()> {
        let mut inner = self.lock();
        let settings = inner.settings.with(change)?;
        inner.store.save_settings(&settings)?;
        let limit = settings.handover_ms();
        inner.settings = settings;
        self.hub.hand_over(&inner.sessions, limit, now);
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

    /// `keep`: не давать агенту гасить сессию после завершения.
    pub fn start_task(
        &self,
        project: &str,
        prompt: &str,
        provider: Provider,
        keep: bool,
    ) -> Result<String> {
        let _work = self.working();
        let settings = self.settings();
        let args = settings.args(provider);
        let id = self
            .driver(provider)?
            .start(Path::new(project), prompt, args)?;
        let mut inner = self.lock();
        inner.started.insert(id.clone(), provider);
        let launch = Launch { provider, keep };
        inner.launched.insert(project.into(), launch);
        // Задача уже идёт: ошибка здесь подтолкнула бы запустить её второй раз.
        if let Err(e) = inner.store.save_launch(project, launch) {
            eprintln!("не удалось запомнить выбор для папки: {e}");
        }
        // Простаивающие сессии гасит только Claude Code.
        if keep && provider == Provider::Claude {
            inner.set_kept(&id, true);
        }
        drop(inner);
        self.refresh();
        Ok(id)
    }

    pub fn stop(&self, short_id: &str) -> Result<()> {
        let _work = self.working();
        let agent = self.owner(short_id)?;
        // Раньше остановки: подключение к остановленной запустило бы её снова.
        let kept = self.lock().kept.contains(short_id);
        if kept {
            self.lock().set_kept(short_id, false);
            self.keeper.release(short_id);
        }
        let stopped = agent.stop(short_id);
        if kept && stopped.is_err() {
            self.lock().set_kept(short_id, true);
        }
        self.refresh();
        stopped
    }

    pub fn attach(&self, short_id: &str) -> Result<Program> {
        self.owner(short_id)?.attach(short_id)
    }

    /// Держат, пока терминал сессии открыт в окне.
    pub fn view(&self, short_id: &str) -> Arc<()> {
        self.keeper.view(short_id)
    }

    fn keep(&self, now: Instant) {
        let fresh = self.lock().claude_fresh;
        let wanted = || self.lock().kept_alive();
        self.keeper.sync(wanted, fresh, now, |id| self.attach(id));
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
        let _work = self.working();
        self.drop_answered();
        self.hub.decide(ask, allow, message)
    }

    pub fn answer(&self, ask: &str, answers: &[String]) -> Result<()> {
        let _work = self.working();
        self.drop_answered();
        self.hub.answer(ask, answers)
    }

    /// Об ответе в терминале хук не сообщает, поэтому перед решением смотрим
    /// свежий список. Если CLI не ответил, решение всё равно передаём.
    fn drop_answered(&self) {
        self.ask_agents();
    }

    pub fn plan_hooks(&self, install: bool) -> Result<Plan> {
        let settings = self.settings();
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
        let _work = self.working();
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
        let mut poll = self.ask_agents();
        let saved = self.save_activity();
        let mut guard = self.lock();
        let inner = &mut *guard;
        inner.tracker.keep_finished(&mut poll.sessions);
        inner.claude_fresh = poll.answered.contains(&Provider::Claude);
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
        if inner.claude_fresh {
            inner.forget_kept();
        }
        if let Err(e) = inner.unhide(poll.error.is_none(), &poll.gone) {
            eprintln!("не удалось запомнить убранные сессии: {}", e.message);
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
    fn set_kept(&mut self, id: &str, keep: bool) {
        match keep {
            true => self.kept.insert(id.into()),
            false => self.kept.remove(id),
        };
        if let Err(e) = self.store.save_kept(id, keep) {
            eprintln!("не удалось запомнить, гасить ли сессию {id}: {e}");
        }
    }

    fn set_hidden(&mut self, hidden: HashSet<String>) -> Result<()> {
        if hidden != self.hidden {
            self.store.save_hidden(&hidden)?;
            self.hidden = hidden;
        }
        Ok(())
    }

    /// Возвращает на экран ожившие и забывает те, которых у агента уже нет.
    /// `complete`: ответили все агенты, иначе пропавших перечисляет `gone`.
    fn unhide(&mut self, complete: bool, gone: &HashSet<String>) -> Result<()> {
        let mut hidden = self.hidden.clone();
        hidden.retain(|id| match self.sessions.iter().find(|s| s.id == *id) {
            Some(s) => !s.alive,
            None => !complete && !gone.contains(id),
        });
        self.set_hidden(hidden)
    }

    /// Погасшую не трогаем: подключение запустило бы её снова.
    fn kept_alive(&self) -> HashSet<String> {
        let alive = self.sessions.iter().filter(|s| s.alive);
        let ids = alive.filter_map(|s| s.short_id.as_ref());
        ids.filter(|id| self.kept.contains(*id)).cloned().collect()
    }

    /// Удалённых сессий в списке уже нет, а только что запущенных ещё нет.
    fn forget_kept(&mut self) {
        let listed: HashSet<_> = self
            .sessions
            .iter()
            .filter_map(|s| s.short_id.as_deref())
            .collect();
        let known = |id: &String| listed.contains(&**id) || self.started.contains_key(id);
        let gone: Vec<_> = self.kept.iter().filter(|id| !known(id)).cloned().collect();
        for id in gone {
            self.set_kept(&id, false);
        }
    }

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
        let sessions: Vec<_> = self
            .sessions
            .iter()
            .filter(|s| !self.hidden.contains(&s.id))
            .cloned()
            .collect();
        let (activity, asks) = hub.view(&sessions);
        let installed: Vec<_> = drivers
            .iter()
            .filter_map(|d| Some((d.provider(), d.binary()?)))
            .collect();
        Snapshot {
            revision: self.revision,
            loaded: !self.answered.is_empty(),
            cards: self.tracker.cards(&sessions, &asks),
            settings: self.settings.clone(),
            activity,
            projects: domain::projects(&self.projects, &sessions, &self.launched),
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
            monitor.keep(Instant::now());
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
        fn check_args(&self, args: &str) -> Result<bool> {
            self.called(format!("check {args}"));
            if args.contains("slow") {
                thread::sleep(Duration::from_millis(200));
            }
            match args.contains("bad") {
                true => Err("не принят".into()),
                false => Ok(args.contains("bypass")),
            }
        }
        fn start(&self, _: &Path, _: &str, args: &str) -> Result<String> {
            self.called(format!("start {args}"));
            Ok("new".into())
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
        monitor.stop("a").unwrap();
        monitor.stop("b").unwrap();
        // Запущенной сессии ещё нет в списке.
        let id = monitor.start_task("/p", "hi", Codex, false).unwrap();
        monitor.stop(&id).unwrap();
        assert_eq!(*claude.calls.lock().unwrap(), ["stop a"]);
        assert_eq!(
            *codex.calls.lock().unwrap(),
            ["stop b", "start ", "stop new"]
        );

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
    fn a_kept_session_is_remembered_until_it_is_stopped_or_gone() {
        use Provider::{Claude, Codex};
        let new = |alive| Session {
            alive,
            ..session(Claude, "new", Phase::Done)
        };
        let claude = Fake::new(Claude, Ok(vec![]));
        let codex = Fake::new(Codex, Ok(vec![]));
        let (path, monitor) = two_agents("kept", &claude, &codex);
        let start = |m: &Monitor, provider| m.start_task("/p", "hi", provider, true).unwrap();
        let alive = |m: &Monitor| m.lock().kept_alive().len();
        start(&monitor, Codex);
        assert!(monitor.lock().kept.is_empty());
        start(&monitor, Claude);
        // Запущенной ещё нет в списке.
        monitor.poll();
        assert_eq!(monitor.lock().kept.len(), 1);
        claude.set(Ok(vec![new(true)]));
        monitor.poll();
        assert_eq!(alive(&monitor), 1);
        assert!(monitor.snapshot().projects[0].keep);

        drop(monitor);
        let monitor = with(Store::open(&path).unwrap(), &claude, &codex);
        monitor.poll();
        assert_eq!(alive(&monitor), 1);
        claude.set(Ok(vec![new(false)]));
        monitor.poll();
        assert_eq!((alive(&monitor), monitor.lock().kept.len()), (0, 1));
        claude.set(down());
        monitor.poll();
        assert_eq!(monitor.lock().kept.len(), 1);
        claude.set(Ok(vec![]));
        monitor.poll();
        assert!(Store::open(&path).unwrap().kept().unwrap().is_empty());

        start(&monitor, Claude);
        monitor.stop("new").unwrap();
        assert!(monitor.lock().kept.is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn hidden_sessions_stay_away_until_they_come_alive() {
        use Provider::{Claude, Codex};
        let dead = |provider, id| Session {
            alive: false,
            ..session(provider, id, Phase::Done)
        };
        let claude = Fake::new(
            Claude,
            Ok(vec![
                dead(Claude, "a"),
                session(Claude, "live", Phase::Idle),
            ]),
        );
        let codex = Fake::new(Codex, Ok(vec![dead(Codex, "b")]));
        let (path, monitor) = two_agents("hidden", &claude, &codex);
        monitor.poll();
        let shown = |s: Snapshot| {
            let mut ids: Vec<_> = s.cards.iter().map(|c| c.session.id.clone()).collect();
            ids.sort();
            ids.join(" ")
        };
        let ids = ["a", "b", "live", "никто"].map(String::from);
        monitor.hide(&ids).unwrap();
        assert_eq!(shown(monitor.snapshot()), "live");

        drop(monitor);
        let monitor = with(Store::open(&path).unwrap(), &claude, &codex);
        // Codex молчит: убранное у него не забываем.
        codex.set(down());
        monitor.poll();
        assert_eq!(shown(monitor.snapshot()), "live");
        codex.set(Ok(vec![dead(Codex, "b")]));
        monitor.poll();
        assert_eq!(shown(monitor.snapshot()), "live");

        claude.set(Ok(vec![session(Claude, "a", Phase::Working)]));
        monitor.poll();
        assert_eq!(shown(monitor.snapshot()), "a");
        claude.set(Ok(vec![dead(Claude, "a")]));
        monitor.poll();
        assert_eq!(shown(monitor.snapshot()), "a");
        codex.set(Ok(vec![]));
        monitor.poll();
        assert!(Store::open(&path).unwrap().hidden().unwrap().is_empty());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn nothing_is_sent_while_the_app_is_being_replaced() {
        let claude = Fake::new(
            Provider::Claude,
            Ok(vec![session(Provider::Claude, "a", Phase::Done)]),
        );
        let codex = Fake::new(Provider::Codex, Ok(vec![]));
        let (path, monitor) = two_agents("quiet", &claude, &codex);
        thread::scope(|scope| {
            let quiet = monitor.quiet().unwrap();
            let stop = scope.spawn(|| monitor.stop("a"));
            thread::sleep(Duration::from_millis(50));
            assert!(claude.calls.lock().unwrap().is_empty());
            drop(quiet);
            stop.join().unwrap().unwrap();
        });
        assert_eq!(*claude.calls.lock().unwrap(), ["stop a"]);
        let sending = monitor.working();
        assert!(monitor.quiet().is_none());
        drop(sending);
        assert!(monitor.quiet().is_some());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn launch_args_are_checked_before_consent_and_reach_new_tasks() {
        use crate::error::Code;
        let claude = Fake::new(Provider::Claude, Ok(vec![]));
        let codex = Fake::new(Provider::Codex, Ok(vec![]));
        let (path, monitor) = two_agents("args", &claude, &codex);
        let set = |key: &str, args: &str, consent| {
            monitor.set_settings(&serde_json::json!({ key: args }), consent)
        };
        let saved = || monitor.settings().claude_args;

        // О согласии на то, что всё равно не запустится, не спрашиваем.
        let both = serde_json::json!({ "claudeArgs": "bypass", "codexArgs": "bad" });
        let e = monitor.set_settings(&both, false).unwrap_err();
        assert_eq!(e.code, Code::Other);
        assert_eq!(
            set("claudeArgs", "bad bypass", true).unwrap_err().code,
            Code::Other
        );
        assert_eq!(
            set("claudeArgs", "bypass", false).unwrap_err().code,
            Code::Bypass
        );
        assert_eq!(saved(), "");
        set("claudeArgs", "bypass", true).unwrap();

        // Согласие уже дано, а остальные настройки агента не касаются.
        claude.calls.lock().unwrap().clear();
        set("claudeArgs", "bypass", false).unwrap();
        let other = serde_json::json!({ "handoverMinutes": 5 });
        monitor.set_settings(&other, false).unwrap();
        assert!(claude.calls.lock().unwrap().is_empty());

        monitor
            .start_task("/p", "hi", Provider::Claude, false)
            .unwrap();
        assert_eq!(*claude.calls.lock().unwrap(), ["start bypass"]);
        assert_eq!(
            Store::open(&path).unwrap().settings().unwrap().claude_args,
            "bypass"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn slow_check_blocks_nothing_and_loses_no_change() {
        let claude = Fake::new(Provider::Claude, Ok(vec![]));
        let codex = Fake::new(Provider::Codex, Ok(vec![]));
        let (path, monitor) = two_agents("args-race", &claude, &codex);
        let set = |change: Value| monitor.set_settings(&change, false).unwrap();
        thread::scope(|scope| {
            scope.spawn(|| set(serde_json::json!({ "claudeArgs": "slow" })));
            while claude.calls.lock().unwrap().is_empty() {
                thread::sleep(Duration::from_millis(1));
            }
            let started = std::time::Instant::now();
            monitor.poll();
            set(serde_json::json!({ "handoverMinutes": 9 }));
            assert!(started.elapsed() < Duration::from_millis(150));
            assert_eq!(monitor.settings().claude_args, "");
            set(serde_json::json!({ "claudeArgs": "later", "codexArgs": "x" }));
        });
        let end = monitor.settings();
        assert_eq!((&*end.claude_args, &*end.codex_args), ("later", "x"));
        assert_eq!(end.handover_minutes, 9);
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
        let e = monitor
            .start_task("/p", "hi", Provider::Codex, false)
            .unwrap_err();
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
