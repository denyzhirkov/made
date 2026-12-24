//! Связывает опрос, правила, базу и окно.

use crate::strings::{say, t};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::{
    activity::Activity,
    claude,
    domain::{self, Card, Change, Phase, Project, Session, Tracker},
    error::Result,
    hook_settings::{self, Plan},
    hooks::Source,
    hub::{Hub, Signal},
    models::Choice,
    notifier,
    settings::Settings,
    store::Store,
    strings,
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
    loaded: bool,
    /// Есть изменения, которые ещё не попали в базу.
    dirty: bool,
    error: Option<String>,
}

pub struct Monitor {
    inner: Mutex<Inner>,
    /// Поднят, когда ждать следующего опроса не нужно.
    hurry: Signal,
    hub: Arc<Hub>,
    /// Файл с хуками для сессий, которые запускает MADE.
    hooks_file: PathBuf,
    /// Последний показанный план: применить можно только его.
    plan: Mutex<Option<Plan>>,
    /// Ответ и остановка одной сессии идут по очереди, иначе появится её копия.
    acting: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Monitor {
    pub fn new(store: Store, hub: Arc<Hub>, hooks_file: PathBuf) -> rusqlite::Result<Self> {
        let tracker = Tracker::new(store.load_memory()?);
        let projects = store.projects()?;
        let settings = store.settings()?;
        Ok(Self {
            inner: Mutex::new(Inner {
                revision: 0,
                store,
                settings,
                tracker,
                sessions: vec![],
                projects,
                loaded: false,
                dirty: false,
                error: None,
            }),
            hurry: Signal::default(),
            hub,
            hooks_file,
            plan: Mutex::default(),
            acting: Mutex::default(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().expect("поток монитора упал")
    }

    pub fn snapshot(&self) -> Snapshot {
        self.lock().snapshot(&self.hub)
    }

    pub fn mark_reviewed(&self, id: &str) -> Result<Snapshot> {
        let mut inner = self.lock();
        inner.tracker.mark_reviewed(id);
        inner.dirty = true;
        inner.save()?;
        Ok(inner.snapshot(&self.hub))
    }

    /// Пустой путь возвращает автоматический поиск.
    pub fn set_claude_path(&self, path: &str) -> Result<()> {
        let path = Some(path.trim()).filter(|p| !p.is_empty());
        if let Some(p) = path {
            claude::check_binary(Path::new(p))?;
        }
        self.lock().store.set_claude_path(path)?;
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
        Ok(Project::new(path, true))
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

    pub fn start_task(&self, project: &str, prompt: &str) -> Result<String> {
        let id = claude::start(
            &self.claude()?,
            Path::new(project),
            prompt,
            &self.hooks_file,
        )?;
        self.refresh();
        Ok(id)
    }

    /// Состояние проверяем заново: по устаревшему можно открыть копию разговора.
    pub fn reply(&self, short_id: &str, text: &str) -> Result<()> {
        let turn = self.turn(short_id);
        let _turn = turn.lock().expect("поток монитора упал");
        let claude = self.claude()?;
        let session = claude::list_sessions(&claude)?
            .into_iter()
            .find(|s| s.short_id.as_deref() == Some(short_id))
            .ok_or(t(
                "Такой сессии больше нет",
                "That session no longer exists",
            ))?;
        claude::reply(&claude, &session, text)?;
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
        claude::stop(&self.claude()?, short_id)?;
        self.refresh();
        Ok(())
    }

    pub fn claude(&self) -> Result<PathBuf> {
        let path = self.lock().claude_path();
        path.ok_or_else(|| {
            t(
                "Claude Code не найден. Укажи путь к нему в настройках.",
                "Claude Code not found. Set its path in settings.",
            )
            .into()
        })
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
        let polled_at = now_ms();
        if let Ok(sessions) = self.claude().and_then(|p| claude::list_sessions(&p)) {
            self.hub.sync(&sessions, polled_at);
        }
    }

    pub fn plan_hooks(&self, install: bool) -> Result<Plan> {
        let settings = self.lock().settings;
        let plan = hook_settings::plan(
            &claude::settings_file()?,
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
            &claude::settings_file()?,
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

    /// Один опрос. CLI вызывается без блокировки, чтобы окно не ждало его.
    fn poll(&self) -> Vec<Change> {
        let polled_at = now_ms();
        let result = self.claude().and_then(|p| claude::list_sessions(&p));
        if let Ok(sessions) = &result {
            self.hub.sync(sessions, polled_at);
        }
        let saved = self.save_activity();
        let mut inner = self.lock();
        let sessions = match result {
            Ok(sessions) => sessions,
            Err(e) => {
                // Терминал не должен ждать, пока опрос починится.
                self.hub
                    .hand_over(&inner.sessions, inner.settings.handover_ms(), now_ms());
                inner.error = Some(e.message);
                return vec![];
            }
        };
        self.hub
            .hand_over(&sessions, inner.settings.handover_ms(), now_ms());
        let first_poll = !inner.loaded;
        let before = inner.tracker.memory().clone();
        let changes = inner
            .tracker
            .update(&sessions, &self.hub.asks(), polled_at, now_ms());
        inner.dirty |= first_poll || before != *inner.tracker.memory();
        inner.sessions = sessions;
        inner.loaded = true;
        inner.error = match inner.dirty {
            true => inner.save().err().map(|e| e.message),
            false => None,
        }
        .or(saved.err().map(|e| e.message));
        // Окно только что открыли: всё накопленное видно и без уведомлений.
        if first_poll {
            vec![]
        } else {
            changes
        }
    }
}

impl Inner {
    fn claude_path(&self) -> Option<PathBuf> {
        let saved = self.store.claude_path().ok().flatten();
        saved.map(PathBuf::from).or_else(claude::find_binary)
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

    fn snapshot(&mut self, hub: &Hub) -> Snapshot {
        self.revision += 1;
        let (activity, asks) = hub.view(&self.sessions);
        Snapshot {
            revision: self.revision,
            loaded: self.loaded,
            cards: self.tracker.cards(&self.sessions, &asks),
            settings: self.settings,
            activity,
            projects: domain::projects(&self.projects, &self.sessions),
            error: self.error.clone().or_else(|| hub.error()),
            claude_path: self.claude_path().map(|p| p.display().to_string()),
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
    use crate::hub::Config;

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
        let monitor = Monitor::new(store, hub.clone(), "".into()).unwrap();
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
