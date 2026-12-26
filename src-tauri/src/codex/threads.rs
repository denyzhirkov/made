//! Сессии Codex в памяти: что о них сообщил сервер и какие события это значит для
//! ядра. Ничего не знает о соединении.

use std::collections::HashMap;

use serde_json::{json, Value};

use crate::{
    activity::{AgentRef, Event, EventKind, Source},
    domain::{project_name, project_path, Kind, Phase, Provider, Session, WaitReason},
    steps::{one_line, PATCH_TOOL},
    strings::{say, t},
};

/// Имя, под которым MADE представляется серверу. По нему узнаём свои сессии.
pub const ORIGIN: &str = "made";
const AGENT_NAME: usize = 40;
const SESSION_NAME: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Status {
    Idle,
    NotLoaded,
    Broken,
    Active(Option<WaitReason>),
}

impl Status {
    fn read(status: &Value) -> Option<Self> {
        let flags = status["activeFlags"].as_array();
        let has = |flag: &str| flags.is_some_and(|all| all.iter().any(|f| f == flag));
        Some(match status["type"].as_str()? {
            "idle" => Self::Idle,
            "notLoaded" => Self::NotLoaded,
            "systemError" => Self::Broken,
            "active" if has("waitingOnApproval") => Self::Active(Some(WaitReason::Permission)),
            "active" if has("waitingOnUserInput") => Self::Active(Some(WaitReason::Answer)),
            "active" => Self::Active(None),
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Turn {
    /// UUIDv7: у более нового хода больше.
    id: String,
    /// `None`, пока идёт.
    end: Option<Phase>,
    /// С чем ход начат, `None`, пока неизвестно. Смена настроек сессии на идущий ход не действует.
    guard: Option<Guard>,
    /// Настройки хода субагента уже проверены.
    checked: bool,
}

#[derive(Debug)]
struct Thread {
    /// У субагента — сессия, которая его запустила, у сессии пусто.
    root: Option<String>,
    name: String,
    cwd: String,
    started_at: Option<i64>,
    turn: Option<Turn>,
    /// Сколько пунктов плана уже показано.
    plan: usize,
    /// Приходят ли события хода. О смене статуса сервер сообщает и без этого.
    followed: bool,
}

/// Кто и когда спрашивает разрешения, со слов сервера.
#[derive(Debug, Clone, PartialEq)]
pub struct Guard {
    cwd: Value,
    policy: Value,
    reviewer: Value,
    sandbox: Value,
}

impl Guard {
    fn read(settings: &Value) -> Self {
        let sandbox = match &settings["sandboxPolicy"] {
            Value::Null => &settings["sandbox"],
            policy => policy,
        };
        Self {
            cwd: settings["cwd"].clone(),
            policy: settings["approvalPolicy"].clone(),
            reviewer: settings["approvalsReviewer"].clone(),
            sandbox: sandbox.clone(),
        }
    }

    /// Разрешения спрашивают у человека, запись только в папку сессии, сети нет.
    fn is_safe(&self, cwd: &str) -> bool {
        self.cwd == cwd
            && self.policy == "on-request"
            && self.reviewer == "user"
            && self.sandbox["type"] == "workspaceWrite"
            && self.sandbox["networkAccess"] == false
            && self.sandbox["writableRoots"]
                .as_array()
                .is_some_and(Vec::is_empty)
    }
}

impl std::fmt::Display for Guard {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let Self {
            cwd,
            policy,
            reviewer,
            sandbox,
        } = self;
        write!(f, "{policy}, {reviewer}, {sandbox}, {cwd}")
    }
}

#[derive(Debug, Default)]
pub struct Threads {
    all: HashMap<String, Thread>,
    /// Статус приходит событием и раньше, чем сессия попадает в список.
    statuses: HashMap<String, Status>,
    /// Что действует в сессии: кто даёт разрешения и какая песочница.
    guards: HashMap<String, Guard>,
    /// Правки, которые начаты и не закончены: в запросе разрешения их нет.
    patches: HashMap<String, Value>,
    /// Чем закончились вызовы, за которыми следим. `None`, пока не закончились.
    outcomes: HashMap<String, Option<String>>,
}

impl Threads {
    /// Запоминает сессию из ответа сервера. `None`, если её создал не MADE.
    pub fn adopt(&mut self, thread: &Value) -> Option<String> {
        if thread["originator"] != ORIGIN || !thread["parentThreadId"].is_null() {
            return None;
        }
        let id = thread["id"].as_str()?.to_string();
        let name = thread["name"].as_str().or(thread["preview"].as_str());
        self.all.entry(id.clone()).or_insert_with(|| Thread {
            root: None,
            name: one_line(name.unwrap_or_default(), SESSION_NAME),
            cwd: thread["cwd"].as_str().unwrap_or_default().into(),
            started_at: thread["createdAt"].as_i64().map(|s| s * 1000),
            turn: None,
            plan: 0,
            followed: false,
        });
        self.saw_status(&id, &thread["status"]);
        Some(id)
    }

    /// Статус из ответа. Событие важнее: оно не старше ответа.
    pub fn saw_status(&mut self, id: &str, status: &Value) {
        if let (false, Some(status)) = (self.statuses.contains_key(id), Status::read(status)) {
            self.statuses.insert(id.into(), status);
        }
    }

    /// Настройки из ответа на запуск, продолжение или из события.
    pub fn saw_settings(&mut self, id: &str, settings: &Value) {
        let guard = Guard::read(settings);
        // Ход застали уже идущим: точнее о его настройках не узнать.
        if let Some(turn) = self.all.get_mut(id).and_then(|t| t.turn.as_mut()) {
            if turn.end.is_none() && turn.guard.is_none() {
                turn.guard = Some(guard.clone());
            }
        }
        self.guards.insert(id.into(), guard);
    }

    pub fn guard(&self, id: &str) -> Option<&Guard> {
        self.guards.get(id)
    }

    pub fn is_safe(&self, id: &str) -> bool {
        let guard = self.guards.get(id).zip(self.all.get(id));
        guard.is_some_and(|(g, t)| g.is_safe(&t.cwd))
    }

    /// Безопасен ли последний ход. `None`, если его настройки неизвестны.
    pub fn is_turn_safe(&self, id: &str) -> Option<bool> {
        let thread = self.all.get(id)?;
        let guard = thread.turn.as_ref()?.guard.as_ref()?;
        Some(guard.is_safe(&thread.cwd))
    }

    /// Работающие субагенты, чьи настройки ещё не проверены.
    pub fn unchecked(&self) -> Vec<String> {
        let agents = self.all.iter().filter(|(id, t)| {
            let checked = t.turn.as_ref().is_some_and(|turn| turn.checked);
            t.root.is_some() && !checked && self.running(id).is_some()
        });
        agents.map(|(id, _)| id.clone()).collect()
    }

    pub fn checked(&mut self, id: &str) {
        if let Some(turn) = self.all.get_mut(id).and_then(|t| t.turn.as_mut()) {
            turn.checked = true;
        }
    }

    /// Начинает следить, чем закончится вызов.
    pub fn watch(&mut self, item: &str) {
        self.outcomes.insert(item.into(), None);
    }

    pub fn outcome(&self, item: &str) -> Option<&str> {
        self.outcomes.get(item)?.as_deref()
    }

    pub fn unwatch(&mut self, item: &str) {
        self.outcomes.remove(item);
    }

    /// Субагент известной сессии. `false`, если родитель незнаком. О начале и конце его
    /// работы ядро узнаёт из ходов.
    pub fn adopt_agent(&mut self, id: &str, parent: &str, task: &str) -> bool {
        let Some(owner) = self.all.get(parent) else {
            return false;
        };
        let root = owner.root.clone().unwrap_or(parent.into());
        let cwd = owner.cwd.clone();
        let name = match one_line(task, AGENT_NAME) {
            name if name.is_empty() => t("Субагент", "Subagent").into(),
            name => name,
        };
        self.all.entry(id.into()).or_insert(Thread {
            root: Some(root),
            name,
            cwd,
            started_at: None,
            turn: None,
            plan: 0,
            followed: true,
        });
        true
    }

    pub fn name(&mut self, id: &str, name: &str) {
        if let Some(thread) = self.all.get_mut(id) {
            thread.name = one_line(name, SESSION_NAME);
        }
    }

    pub fn follow(&mut self, id: &str) {
        if let Some(thread) = self.all.get_mut(id) {
            thread.followed = true;
        }
    }

    /// Сессии, которые работают без нас: их разбудил другой клиент.
    pub fn missed(&self) -> Vec<String> {
        let missed = self.all.iter().filter(|(id, t)| {
            !t.followed && matches!(self.statuses.get(*id), Some(Status::Active(_)))
        });
        missed.map(|(id, _)| id.clone()).collect()
    }

    pub fn knows(&self, id: &str) -> bool {
        self.all.contains_key(id)
    }

    pub fn is_loaded(&self, id: &str) -> bool {
        !matches!(self.statuses.get(id), None | Some(Status::NotLoaded))
    }

    pub fn cwd(&self, id: &str) -> Option<&str> {
        self.all.get(id).map(|t| t.cwd.as_str())
    }

    pub fn root(&self, id: &str) -> Option<String> {
        let thread = self.all.get(id)?;
        Some(thread.root.clone().unwrap_or(id.into()))
    }

    /// Ход, который сейчас идёт.
    pub fn running(&self, id: &str) -> Option<String> {
        let thread = self.all.get(id)?;
        let turn = thread.turn.as_ref().filter(|t| t.end.is_none())?;
        self.is_loaded(id).then(|| turn.id.clone())
    }

    /// Идущие ходы сессии и её субагентов.
    pub fn running_in(&self, root: &str) -> Vec<(String, String)> {
        let family = self
            .all
            .iter()
            .filter(|(id, t)| *id == root || t.root.as_deref() == Some(root));
        family
            .filter_map(|(id, _)| Some((id.clone(), self.running(id)?)))
            .collect()
    }

    pub fn changes(&self, item: &str) -> Option<&Value> {
        self.patches.get(item)
    }

    pub fn sessions(&self) -> Vec<Session> {
        let own = self.all.iter().filter(|(_, t)| t.root.is_none());
        own.filter_map(|(id, thread)| {
            let phase = self.phase(id, thread)?;
            let path = project_path(&thread.cwd);
            Some(Session {
                id: id.clone(),
                provider: Provider::Codex,
                short_id: Some(id.clone()),
                project: project_name(path).into(),
                project_path: path.into(),
                cwd: thread.cwd.clone(),
                name: thread.name.clone(),
                kind: Kind::Background,
                alive: matches!(phase, Phase::Working | Phase::Waiting(_)),
                started_at: thread.started_at,
                phase,
            })
        })
        .collect()
    }

    /// `None`, пока в сессии не было ни одного хода.
    fn phase(&self, id: &str, thread: &Thread) -> Option<Phase> {
        let status = self.statuses.get(id);
        if let Some(Status::Active(reason)) = status {
            return Some(reason.map_or(Phase::Working, Phase::Waiting));
        }
        let turn = thread.turn.as_ref()?;
        if self.agents_work(id) {
            return Some(Phase::Working);
        }
        Some(match (turn.end, status) {
            (Some(end), _) => end,
            // Ход ещё не закончен, а статус уже сменился или ещё не успел.
            (None, Some(Status::Idle)) => Phase::Working,
            (None, Some(Status::Broken)) => Phase::Failed,
            // Сервер умер посреди хода.
            (None, _) => Phase::Stopped,
        })
    }

    fn agents_work(&self, root: &str) -> bool {
        self.running_in(root).iter().any(|(id, _)| id != root)
    }

    pub fn event(&self, id: &str, kind: EventKind) -> Option<Event> {
        let thread = self.all.get(id)?;
        Some(Event {
            source: Source::Server,
            session: thread.root.clone().unwrap_or(id.into()),
            cwd: thread.cwd.clone(),
            agent: thread.root.as_ref().map(|_| AgentRef {
                id: id.into(),
                name: thread.name.clone(),
            }),
            bypass: None,
            kind,
        })
    }

    /// Уведомление сервера.
    pub fn apply(&mut self, method: &str, params: &Value) -> Vec<Event> {
        if method == "thread/started" {
            self.adopt(&params["thread"]);
            return vec![];
        }
        let Some(id) = params["threadId"].as_str() else {
            return vec![];
        };
        match method {
            "thread/status/changed" => {
                if let Some(status) = Status::read(&params["status"]) {
                    self.statuses.insert(id.into(), status);
                    // Выгруженную сессию мог загрузить снова другой клиент, без нас.
                    if let (Status::NotLoaded, Some(thread)) = (status, self.all.get_mut(id)) {
                        thread.followed = false;
                        self.guards.remove(id);
                    }
                }
            }
            "thread/archived" | "thread/deleted" => {
                self.all
                    .retain(|own, t| own != id && t.root.as_deref() != Some(id));
            }
            "thread/settings/updated" => self.saw_settings(id, &params["threadSettings"]),
            "thread/name/updated" => {
                if let Some(name) = params["threadName"].as_str() {
                    self.name(id, name);
                }
            }
            "turn/started" | "turn/completed" => return self.saw_turn(id, &params["turn"]),
            "turn/plan/updated" => return self.plan(id, &params["plan"]),
            "item/fileChange/patchUpdated" => {
                if let Some(item) = params["itemId"].as_str() {
                    self.patches.insert(item.into(), params["changes"].clone());
                }
            }
            "item/started" => return self.item(id, &params["item"], false),
            "item/completed" => return self.item(id, &params["item"], true),
            _ => {}
        }
        vec![]
    }

    /// Состояние хода из события или из истории. Более старое ничего не меняет.
    pub fn saw_turn(&mut self, id: &str, turn: &Value) -> Vec<Event> {
        if !self.knows(id) {
            // Ход субагента начался раньше, чем закончился вызов, который его создал.
            let caused = |t: &Thread| t.turn.as_ref().is_some_and(|t| turn["rootTurnId"] == *t.id);
            let parent = self.all.iter().find(|(_, t)| caused(t));
            if let Some(parent) = parent.map(|(id, _)| id.clone()) {
                self.adopt_agent(id, &parent, "");
            }
        }
        let (Some(thread), Some(turn_id)) = (self.all.get_mut(id), turn["id"].as_str()) else {
            return vec![];
        };
        let end = match turn["status"].as_str() {
            Some("inProgress") => None,
            Some("completed") => Some(Phase::Done),
            Some("failed") => Some(Phase::Failed),
            Some("interrupted") => Some(Phase::Stopped),
            _ => Some(Phase::Unknown),
        };
        if let Some(known) = &thread.turn {
            let older = turn_id < known.id.as_str();
            if older || (turn_id == known.id && (known.end.is_some() || end.is_none())) {
                return vec![];
            }
        }
        let known = thread.turn.take().filter(|t| t.id == turn_id);
        // О смене настроек субагента и чужой сессии событий нет: их скажет `thread/resume`.
        let told = thread.followed && thread.root.is_none();
        let latest = || self.guards.get(id).filter(|_| told).cloned();
        thread.turn = Some(Turn {
            id: turn_id.into(),
            end,
            guard: known.map_or_else(latest, |t| t.guard),
            checked: false,
        });
        if end == Some(Phase::Unknown) {
            return vec![];
        }
        let kind = match (end, thread.root.is_some()) {
            (None, true) => EventKind::AgentStart,
            (Some(_), true) => EventKind::AgentStop,
            (None, false) => EventKind::Prompt { id: turn_id.into() },
            (Some(Phase::Stopped), false) => EventKind::Interrupt,
            (Some(end), false) => EventKind::Stop {
                words: match end {
                    Phase::Failed => Some(failure(&turn["error"])),
                    _ => last_words(turn),
                },
                background: self.agents_work(id),
            },
        };
        self.event(id, kind).into_iter().collect()
    }

    fn item(&mut self, id: &str, item: &Value, done: bool) -> Vec<Event> {
        let Some(key) = item["id"].as_str() else {
            return vec![];
        };
        let text = |name: &str| item[name].as_str().unwrap_or_default();
        if let (true, Some(outcome)) = (done, self.outcomes.get_mut(key)) {
            *outcome = Some(text("status").into());
        }
        let (tool, input) = match text("type") {
            "commandExecution" => ("Bash".into(), json!({ "command": bare(text("command")) })),
            "fileChange" => {
                let changes = &item["changes"];
                match done {
                    true => self.patches.remove(key),
                    false => self.patches.insert(key.into(), changes.clone()),
                };
                let all = changes.as_array().into_iter().flatten();
                let paths = all.flat_map(|c| [&c["path"], &c["kind"]["move_path"]]);
                let files: Vec<_> = paths.filter(|p| p.is_string()).collect();
                (PATCH_TOOL.into(), json!({ "files": files }))
            }
            "webSearch" => ("WebSearch".into(), json!({ "query": text("query") })),
            "mcpToolCall" => (
                format!("mcp__{}__{}", text("server"), text("tool")),
                item["arguments"].clone(),
            ),
            "collabAgentToolCall" if text("tool") == "spawnAgent" => {
                let task = one_line(text("prompt"), AGENT_NAME);
                ("Agent".into(), json!({ "description": task }))
            }
            _ => return vec![],
        };
        let is_agent = tool == "Agent";
        let key = key.to_string();
        let kind = match done {
            true => EventKind::ToolEnd {
                id: key,
                tool,
                input,
                ok: item["status"] == "completed",
                agent: None,
            },
            false => EventKind::ToolStart {
                id: key,
                tool,
                input,
            },
        };
        if is_agent && done {
            let new = item["receiverThreadIds"].as_array().into_iter().flatten();
            for agent in new.filter_map(Value::as_str) {
                self.adopt_agent(agent, id, text("prompt"));
            }
        }
        self.event(id, kind).into_iter().collect()
    }

    /// План Codex приходит целиком, ядро ведёт задачи по одной.
    fn plan(&mut self, id: &str, plan: &Value) -> Vec<Event> {
        let steps = plan.as_array().map(Vec::as_slice).unwrap_or_default();
        let shown = match self.all.get_mut(id) {
            Some(thread) if thread.root.is_none() => {
                std::mem::replace(&mut thread.plan, steps.len())
            }
            _ => return vec![],
        };
        let current = steps.iter().map(|step| {
            let status = match step["status"].as_str() {
                Some("completed") => "completed",
                Some("inProgress") => "in_progress",
                _ => "pending",
            };
            (step["step"].clone(), status)
        });
        let gone = (steps.len()..shown).map(|_| (Value::Null, "deleted"));
        let all = current.chain(gone).enumerate().map(|(i, (text, status))| {
            let number = i.to_string();
            EventKind::ToolEnd {
                id: format!("plan-{number}"),
                tool: "TaskUpdate".into(),
                input: json!({ "taskId": number, "subject": text, "status": status }),
                ok: true,
                agent: None,
            }
        });
        all.filter_map(|kind| self.event(id, kind)).collect()
    }
}

fn last_words(turn: &Value) -> Option<String> {
    let items = turn["items"].as_array()?;
    let said = items
        .iter()
        .rfind(|i| i["type"] == "agentMessage" && i["phase"] != "commentary")?;
    let words = said["text"].as_str().filter(|w| !w.is_empty())?;
    Some(words.into())
}

fn failure(error: &Value) -> String {
    if error["codexErrorInfo"] == "unauthorized" {
        return signed_out().into();
    }
    let message = error["message"].as_str().unwrap_or("?");
    match error["additionalDetails"].as_str() {
        Some(details) => say!(
            "Codex остановился с ошибкой: {message}\n{details}",
            "Codex stopped with an error: {message}\n{details}"
        ),
        None => say!(
            "Codex остановился с ошибкой: {message}",
            "Codex stopped with an error: {message}"
        ),
    }
}

pub fn signed_out() -> &'static str {
    t(
        "Codex не вошёл в аккаунт. Войди: выполни codex login в терминале",
        "Codex isn't signed in. Run codex login in the terminal",
    )
}

/// Команда без обёртки `/bin/zsh -lc '…'`. Непонятную строку оставляет как есть.
fn bare(command: &str) -> String {
    let unwrap = || {
        let (shell, rest) = command.split_once(" -lc ")?;
        if shell.contains(' ') || !shell.ends_with("sh") {
            return None;
        }
        let mut out = String::new();
        let mut quote = None;
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (None, '\'' | '"') => quote = Some(c),
                (None, '\\') => out.push(chars.next()?),
                (Some('"'), '\\') => match chars.next()? {
                    c @ ('"' | '\\' | '$' | '`') => out.push(c),
                    c => out.extend(['\\', c]),
                },
                (None, c) if c.is_whitespace() => return None,
                (_, c) => out.push(c),
            }
        }
        quote.is_none().then_some(out)
    };
    unwrap().unwrap_or_else(|| command.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Воспроизводит записанный ход и возвращает события и последнее состояние.
    fn play(name: &str) -> (Vec<Event>, Threads, String) {
        let all: Value = serde_json::from_str(include_str!("../../fixtures/codex.json")).unwrap();
        let recorded = all[name].as_array().unwrap();
        let id = recorded[0]["params"]["threadId"].as_str().unwrap();
        let mut threads = Threads::default();
        let thread = json!({ "id": id, "originator": "made", "cwd": "/p/app/.claude/worktrees/x", "status": { "type": "idle" } });
        threads.adopt(&thread).unwrap();
        let mut events = vec![];
        for m in recorded.iter().filter(|m| m["id"].is_null()) {
            events.extend(threads.apply(m["method"].as_str().unwrap(), &m["params"]));
        }
        (events, threads, id.into())
    }

    fn phase(threads: &Threads) -> Phase {
        threads.sessions()[0].phase
    }

    #[test]
    fn command_becomes_a_step_without_the_shell() {
        let (events, threads, id) = play("command");
        assert!(matches!(&events[0].kind, EventKind::Prompt { .. }));
        assert!(
            matches!(&events[1].kind, EventKind::ToolStart { tool, input, .. }
            if tool == "Bash" && input["command"].as_str().unwrap().starts_with("touch /"))
        );
        // Отказанная команда ничего не сделала.
        assert!(matches!(
            &events[2].kind,
            EventKind::ToolEnd { ok: false, .. }
        ));
        assert_eq!(
            events[3].kind,
            EventKind::Stop {
                words: Some("denied lime".into()),
                background: false
            }
        );
        assert_eq!(events.len(), 4);
        let session = &threads.sessions()[0];
        assert_eq!((session.phase, session.alive), (Phase::Done, false));
        assert_eq!(
            (session.project_path.as_str(), session.project.as_str()),
            ("/p/app", "app")
        );
        assert_eq!(session.short_id.as_ref(), Some(&id));
    }

    #[test]
    fn subagent_works_inside_the_session_that_started_it() {
        let (events, threads, id) = play("subagent");
        assert!(events.iter().all(|e| e.session == id));
        let own: Vec<_> = events.iter().filter(|e| e.agent.is_some()).collect();
        assert!(own[0]
            .agent
            .as_ref()
            .unwrap()
            .name
            .starts_with("Run `touch"));
        assert_eq!(own[0].kind, EventKind::AgentStart);
        assert_eq!(own.last().unwrap().kind, EventKind::AgentStop);
        assert_eq!(
            (threads.sessions().len(), phase(&threads)),
            (1, Phase::Done)
        );
    }

    #[test]
    fn settings_for_another_folder_are_not_safe() {
        let mut threads = Threads::default();
        threads.adopt(&json!({ "id": "a", "originator": "made", "cwd": "/p" }));
        let mut settings = json!({ "cwd": "/p", "approvalPolicy": "on-request", "approvalsReviewer": "user",
            "sandboxPolicy": { "type": "workspaceWrite", "writableRoots": [], "networkAccess": false } });
        threads.saw_settings("a", &settings);
        assert!(threads.is_safe("a"));
        settings["cwd"] = "/Users/me".into();
        threads.saw_settings("a", &settings);
        assert!(!threads.is_safe("a"));
    }

    #[test]
    fn session_is_busy_while_its_subagent_works() {
        let (_, mut threads, id) = play("command");
        threads.adopt_agent("sub", &id, "");
        threads.saw_status("sub", &json!({ "type": "active", "activeFlags": [] }));
        threads.saw_turn("sub", &json!({ "id": "z", "status": "inProgress" }));
        assert_eq!(phase(&threads), Phase::Working);
        assert_eq!(
            threads.running_in(&id),
            [("sub".to_string(), "z".to_string())]
        );
    }

    #[test]
    fn failure_text_takes_the_place_of_last_words() {
        let (events, threads, _) = play("model_error");
        assert_eq!(phase(&threads), Phase::Failed);
        assert!(
            matches!(&events.last().unwrap().kind, EventKind::Stop { words: Some(w), .. }
            if w.contains("model is not supported"))
        );
        assert!(failure(&json!({ "codexErrorInfo": "unauthorized" })).contains("codex login"));
    }

    #[test]
    fn interrupted_and_abandoned_turns_are_stopped() {
        let (events, mut threads, id) = play("interrupted");
        assert_eq!(events.last().unwrap().kind, EventKind::Interrupt);
        assert_eq!(phase(&threads), Phase::Stopped);
        threads.saw_turn(&id, &json!({ "id": "z", "status": "inProgress" }));
        assert_eq!(phase(&threads), Phase::Working);
        // Запоздавший ответ о прошлом ходе ничего не меняет.
        assert!(threads
            .saw_turn(&id, &json!({ "id": "1", "status": "failed" }))
            .is_empty());
        let status = |s: &str| json!({ "threadId": id, "status": { "type": s, "activeFlags": ["waitingOnUserInput"] } });
        threads.apply("thread/status/changed", &status("active"));
        assert_eq!(phase(&threads), Phase::Waiting(WaitReason::Answer));
        threads.apply("thread/status/changed", &status("notLoaded"));
        assert_eq!(phase(&threads), Phase::Stopped);
        assert_eq!(threads.running(&id), None);
    }

    #[test]
    fn patch_keeps_its_files_until_it_ends() {
        let (events, threads, _) = play("patch");
        assert!(
            matches!(&events[1].kind, EventKind::ToolStart { tool, input, .. }
            if tool == PATCH_TOOL && input["files"].as_array().unwrap().len() == 1)
        );
        assert!(threads.patches.is_empty());
    }

    #[test]
    fn plan_becomes_tasks_and_forgets_dropped_ones() {
        let (_, mut threads, id) = play("command");
        let mut plan = |steps: Value| {
            let events = threads.apply(
                "turn/plan/updated",
                &json!({ "threadId": id, "plan": steps }),
            );
            let statuses = events.into_iter().map(|e| match e.kind {
                EventKind::ToolEnd { input, .. } => input["status"].as_str().unwrap().to_string(),
                other => panic!("{other:?}"),
            });
            statuses.collect::<Vec<_>>()
        };
        let two = json!([{ "step": "а", "status": "completed" }, { "step": "б", "status": "inProgress" }]);
        assert_eq!(plan(two), ["completed", "in_progress"]);
        assert_eq!(
            plan(json!([{ "step": "в", "status": "pending" }])),
            ["pending", "deleted"]
        );
    }

    #[test]
    fn shell_wrapper_is_removed_only_when_understood() {
        for (full, short) in [
            ("/bin/zsh -lc 'touch a b'", "touch a b"),
            (r#"/bin/bash -lc "echo \"it's\" \$x""#, r#"echo "it's" $x"#),
            (r#"/bin/zsh -lc 'echo '"'"'x'"'"''"#, "echo 'x'"),
            ("/bin/zsh -lc ls", "ls"),
            ("/bin/zsh -lc 'a' b", "/bin/zsh -lc 'a' b"),
            ("/bin/zsh -lc 'a", "/bin/zsh -lc 'a"),
            ("git commit -lc x", "git commit -lc x"),
        ] {
            assert_eq!(bare(full), short);
        }
    }
}
