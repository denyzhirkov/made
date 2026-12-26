//! Что делает сессия: агенты, шаги, задачи, запросы. Собирается из событий,
//! ничего не знает о сервере, базе и JSON хуков.

use crate::strings::t;
use std::collections::VecDeque;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    domain::{OpenAsk, Phase, WaitReason, SETTLE},
    steps::{self, QUESTION_TOOL},
};

pub const MAIN: &str = "main";
const MAX_STEPS: usize = 200;
const MAX_SAVED_STEPS: usize = 50;
const MAX_AGENTS: usize = 40;
const MAX_TASKS: usize = 100;
const MAX_FILES: usize = 200;
const MAX_ENDED: usize = 64;
const MAX_SUMMARY: usize = 8_000;
/// Паузы короче незаметны и только засоряют ленту.
const MIN_THINK: i64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Read,
    Edit,
    Run,
    Think,
    Wait,
    Other,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Step {
    pub kind: StepKind,
    pub text: String,
    pub at: i64,
    pub until: Option<i64>,
    /// Вызов инструмента или запрос, который закроет этот шаг.
    #[serde(skip)]
    key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    Pending,
    Active,
    Done,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub text: String,
    pub state: TaskState,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Question {
    pub text: String,
    pub options: Vec<String>,
    pub multiple: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Ask {
    Permission {
        id: String,
        agent_id: String,
        tool: String,
        title: String,
        detail: String,
        at: i64,
    },
    Question {
        id: String,
        agent_id: String,
        questions: Vec<Question>,
        at: i64,
    },
}

impl Ask {
    pub fn id(&self) -> &str {
        match self {
            Self::Permission { id, .. } | Self::Question { id, .. } => id,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Activity {
    pub agents: Vec<Agent>,
    pub tasks: Vec<Task>,
    pub files: Vec<String>,
    pub summary: Option<String>,
    pub asks: Vec<Ask>,
    /// Сессия не спрашивает разрешений. В старых записях поля нет.
    #[serde(default)]
    pub bypass: bool,
}

/// Откуда пришло событие. Одно событие может прийти из обоих мест, и источник —
/// единственный способ отличить копию от второго такого же вызова.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Файл `--settings` у сессий, запущенных из MADE.
    Session,
    /// `~/.claude/settings.json`.
    User,
    /// Сервер агента. Он сам сообщает, когда запрос закрыт, и угадывать это по опросу
    /// нельзя.
    Server,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub source: Source,
    pub session: String,
    pub cwd: String,
    /// `None` у главного агента.
    pub agent: Option<AgentRef>,
    /// Работает ли сессия без запросов разрешений. `None`, если событие об этом молчит.
    pub bypass: Option<bool>,
    pub kind: EventKind,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AgentRef {
    pub id: String,
    /// Пусто у служебных агентов Claude Code.
    pub name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum EventKind {
    Prompt {
        id: String,
    },
    ToolStart {
        id: String,
        tool: String,
        input: Value,
    },
    ToolEnd {
        id: String,
        tool: String,
        input: Value,
        ok: bool,
        /// Субагент, работа которого и была этим вызовом.
        agent: Option<String>,
    },
    Permission {
        tool: String,
        input: Value,
    },
    AgentStart,
    AgentStop,
    TaskCreated {
        id: String,
        text: String,
    },
    TaskDone {
        id: String,
        text: String,
    },
    /// `background`: главный агент замолчал, но его фоновые задачи ещё идут.
    Stop {
        words: Option<String>,
        background: bool,
    },
    /// Человек прервал ход. Фоновые агенты при этом могут работать дальше.
    Interrupt,
    /// Сессия закрыта.
    End,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Turn {
    Idle,
    Running,
    Background,
}

/// Начатый и не законченный вызов инструмента.
#[derive(Debug, Clone)]
struct Call {
    id: String,
    agent: String,
    tool: String,
    input: Value,
    cwd: String,
}

/// Запрос, по которому сессия ждёт человека.
#[derive(Debug, Clone)]
struct Pending {
    id: String,
    agent: String,
    tool: String,
    input: Value,
    cwd: String,
    /// Кто уже прислал этот запрос.
    sources: Vec<Source>,
    call: Option<String>,
    at: i64,
    /// Когда ответить здесь стало нельзя.
    left: Option<i64>,
}

impl Pending {
    fn guessed(&self) -> bool {
        !self.sources.contains(&Source::Server)
    }
}

/// Одна сессия. Повторное событие ничего не меняет.
#[derive(Debug, Clone)]
pub struct Live {
    activity: Activity,
    root: String,
    turn: Turn,
    prompt: String,
    words: Option<String>,
    calls: Vec<Call>,
    pending: Vec<Pending>,
    /// Время последнего события.
    last: i64,
    /// Когда закрылся последний запрос.
    closed: Option<i64>,
    /// Запрос субагента и начало опроса, который показал его диалог в терминале.
    shown: Option<(String, i64)>,
    /// Недавно законченные вызовы: второй экземпляр события не должен ничего закрыть.
    ended: VecDeque<String>,
}

impl Live {
    pub fn new(root: &str) -> Self {
        Self {
            activity: Activity::default(),
            root: root.into(),
            turn: Turn::Idle,
            prompt: String::new(),
            words: None,
            calls: vec![],
            pending: vec![],
            last: 0,
            closed: None,
            shown: None,
            ended: VecDeque::new(),
        }
    }

    /// Держать запросы после перезапуска уже некому, а конец начатых шагов неизвестен.
    pub fn restore(mut activity: Activity) -> Self {
        activity.asks.clear();
        let last = activity
            .agents
            .iter()
            .flat_map(|a| {
                let steps = a.steps.iter().map(|s| s.until.unwrap_or(s.at));
                steps.chain([a.started_at, a.ended_at.unwrap_or_default()])
            })
            .max()
            .unwrap_or_default();
        for agent in &mut activity.agents {
            agent.close(last, |_| true);
        }
        let running = activity
            .agents
            .first()
            .is_some_and(|m| m.ended_at.is_none());
        Self {
            words: activity.summary.clone(),
            activity,
            turn: if running { Turn::Running } else { Turn::Idle },
            last,
            ..Self::new("")
        }
    }

    pub fn activity(&self) -> &Activity {
        &self.activity
    }

    pub fn last(&self) -> i64 {
        self.last
    }

    pub fn closed(&self) -> Option<i64> {
        self.closed
    }

    pub fn saved(&self) -> Activity {
        let mut saved = self.activity.clone();
        saved.asks.clear();
        for agent in &mut saved.agents {
            let extra = agent.steps.len().saturating_sub(MAX_SAVED_STEPS);
            agent.steps.drain(..extra);
        }
        saved
    }

    /// Возвращает запрос, ответ на который надо удержать.
    /// `new_id` понадобится, только если это новый запрос.
    pub fn apply(&mut self, event: Event, new_id: &str, now: i64) -> Option<String> {
        let Event {
            source,
            cwd,
            agent,
            bypass,
            kind,
            ..
        } = event;
        let agent_id = agent.as_ref().map_or(MAIN, |a| &a.id).to_string();
        if let Some(a) = &agent {
            let known = self.activity.agents.iter().any(|k| k.id == a.id);
            if !known && a.name.is_empty() {
                return None;
            }
        }
        if self.root.is_empty() {
            self.root = cwd.clone();
        }
        // У субагента бывает свой режим, о сессии он не говорит.
        if let (None, Some(bypass)) = (&agent, bypass) {
            self.activity.bypass = bypass;
        }
        self.last = now;
        self.agent(MAIN, t("Главный", "Main"), now);
        let mut held = None;
        match kind {
            EventKind::Prompt { id } => {
                if self.turn != Turn::Running || self.prompt != id {
                    self.prompt = id;
                    self.words = None;
                    self.turn = Turn::Running;
                    // Прошлый ход могли прервать без события.
                    self.forget_calls(MAIN);
                    let main = self.agent(MAIN, "", now);
                    main.close(now, |s| s.kind != StepKind::Wait);
                }
            }
            EventKind::ToolStart { id, tool, input } => {
                let late = match &agent {
                    Some(a) => self.agent(&a.id, &a.name, now).ended_at.is_some(),
                    None => {
                        self.turn = Turn::Running;
                        false
                    }
                };
                // Агент продолжил после оборванного запроса: в терминале ответили.
                // Удержанный запрос так снимать нельзя: соседний вызов того же
                // сообщения начинается уже после него.
                let lost = self.lost();
                self.settle(now, |p| p.agent == agent_id && lost.contains(&p.id));
                if !late && !self.calls.iter().any(|c| c.id == id) {
                    let call = Call {
                        id,
                        agent: agent_id,
                        tool,
                        input,
                        cwd,
                    };
                    self.open_tool_step(&call, now);
                    self.calls.push(call);
                }
            }
            EventKind::ToolEnd {
                id,
                tool,
                input,
                ok,
                agent: finished,
            } => {
                if let Some(id) = finished {
                    self.agent_stopped(&id, now);
                }
                if !self.ended.contains(&id) {
                    // Незнакомый вызов узнаём по аргументам, но у него может быть
                    // двойник, поэтому закрываем не больше одного запроса.
                    let known = self.calls.iter().any(|c| c.id == id);
                    let mine = |p: &&Pending| match known {
                        true => p.call.as_ref() == Some(&id),
                        false => {
                            p.call.is_none()
                                && (&p.agent, &p.tool, &p.input) == (&agent_id, &tool, &input)
                        }
                    };
                    if let Some(ask) = self.pending.iter().find(mine).map(|p| p.id.clone()) {
                        self.resolve(&ask, false, now);
                    }
                    self.ended.push_back(id.clone());
                    let extra = self.ended.len().saturating_sub(MAX_ENDED);
                    self.ended.drain(..extra);
                }
                self.calls.retain(|c| c.id != id);
                for a in &mut self.activity.agents {
                    a.close(now, |s| s.key == id);
                }
                if ok {
                    self.finished(&tool, &input, &cwd);
                }
            }
            EventKind::Permission { tool, input } => {
                if let Some(a) = &agent {
                    self.agent(&a.id, &a.name, now).ended_at = None;
                }
                held = Some(self.ask(agent_id, tool, input, cwd, source, new_id, now));
            }
            EventKind::AgentStart => {
                if let Some(a) = &agent {
                    self.agent(&a.id, &a.name, now).ended_at = None;
                }
            }
            EventKind::AgentStop => self.agent_stopped(&agent_id, now),
            EventKind::TaskCreated { id, text } => self.task(&id, Some(&text), None),
            EventKind::TaskDone { id, text } => self.task(&id, Some(&text), Some(TaskState::Done)),
            EventKind::Stop { words, background } => {
                self.words = words;
                self.main_stopped(background, now);
            }
            EventKind::Interrupt => {
                self.words = None;
                let lost = self.lost();
                self.settle(now, |p| lost.contains(&p.id));
                let mut others = self.activity.agents.iter().skip(1);
                let background = others.any(|a| a.ended_at.is_none());
                self.main_stopped(background, now);
            }
            EventKind::End if self.turn != Turn::Idle => {
                self.words = None;
                self.end_turn(now);
            }
            EventKind::End => {}
        }
        self.tidy(now);
        held
    }

    /// Сверка с опросом CLI, который начался в `polled_at`. При расхождении прав он.
    /// Возвращает `true`, если что-то изменилось.
    pub fn sync(&mut self, phase: Phase, root: &str, polled_at: i64) -> bool {
        if !root.is_empty() {
            self.root = root.into();
        }
        let handed = self.dialog_shown(phase, polled_at);
        if matches!(phase, Phase::Waiting(_) | Phase::Unknown) {
            return false;
        }
        let before = (self.pending.len(), self.turn);
        if let Some(ask) = handed {
            // Разрешили там или отказали, неизвестно, поэтому шаг не угадываем.
            self.resolve(&ask, false, polled_at);
        }
        let answered: Vec<_> = self
            .pending
            .iter()
            .filter(|p| p.guessed() && p.agent == MAIN && p.at + SETTLE < polled_at)
            .map(|p| p.id.clone())
            .collect();
        for id in answered {
            // Отказ в терминале обрывает ход, значит, работающей сессии разрешили.
            self.resolve(&id, phase == Phase::Working, polled_at);
        }
        let over = matches!(
            phase,
            Phase::Done | Phase::Idle | Phase::Failed | Phase::Stopped
        );
        if over && self.last + SETTLE < polled_at && self.turn != Turn::Idle {
            self.end_turn(self.last);
        }
        let changed = before != (self.pending.len(), self.turn);
        if changed {
            self.tidy(polled_at);
        }
        changed
    }

    /// Инструмент и его исходные аргументы, если на запрос ещё можно ответить.
    pub fn request(&self, ask: &str) -> Option<(&str, &Value)> {
        self.activity.asks.iter().find(|a| a.id() == ask)?;
        let p = self.pending.iter().find(|p| p.id == ask)?;
        Some((&p.tool, &p.input))
    }

    pub fn decided(&mut self, ask: &str, allowed: bool, now: i64) {
        self.resolve(ask, allowed, now);
        self.tidy(now);
    }

    /// Соединение оборвалось: ответить отсюда уже нельзя, но в терминале сессия,
    /// возможно, ещё ждёт. Ожидание снимет опрос или следующее событие.
    /// Ожидание остаётся, даже если CLI называет это работой.
    pub fn disconnected(&mut self, ask: &str, now: i64) {
        self.activity.asks.retain(|a| a.id() != ask);
        let Some(p) = self.pending.iter_mut().find(|p| p.id == ask) else {
            return;
        };
        p.left = p.left.or(Some(now));
        let lane = self.activity.agents.iter_mut().find(|a| a.id == p.agent);
        let steps = lane.into_iter().flat_map(|a| &mut a.steps);
        for step in steps.filter(|s| s.key == ask) {
            step.text = t(
                "ждёт ответа в терминале",
                "waiting for an answer in the terminal",
            )
            .into();
        }
    }

    /// Отдаёт терминалу запросы субагентов, открытые дольше `limit`: пока хук
    /// держит такой запрос, диалога в терминале нет.
    pub fn hand_over(&mut self, limit: i64, now: i64) -> bool {
        let old = |p: &&Pending| p.guessed() && p.agent != MAIN && p.at + limit <= now;
        let ids: Vec<_> = self
            .pending
            .iter()
            .filter(old)
            .map(|p| p.id.clone())
            .collect();
        let before = self.activity.asks.len();
        for id in ids {
            self.disconnected(&id, now);
        }
        self.activity.asks.len() < before
    }

    /// Чего сессия ждёт от человека, здесь или в терминале.
    pub fn waits(&self) -> impl Iterator<Item = OpenAsk> + '_ {
        self.pending.iter().map(|p| OpenAsk {
            id: p.id.clone(),
            reason: match p.tool.as_str() {
                QUESTION_TOOL => WaitReason::Answer,
                _ => WaitReason::Permission,
            },
            at: p.at,
        })
    }

    /// Запросы без соединения, конец которых узнаём по косвенным признакам.
    pub fn lost(&self) -> Vec<String> {
        let lost = self
            .pending
            .iter()
            .filter(|p| p.guessed() && p.left.is_some());
        lost.map(|p| p.id.clone()).collect()
    }

    /// Запрос субагента, на который ответили в терминале: опрос сначала показал его
    /// диалог, а потом работу. Удержанный запрос фонового субагента диалога не имеет,
    /// поэтому под правило попадает только субагент на переднем плане. Если запросов
    /// несколько, чей это диалог, не понять.
    fn dialog_shown(&mut self, phase: Phase, polled_at: i64) -> Option<String> {
        let relevant = |p: &&Pending| p.left.is_some() || p.agent == MAIN;
        let mut handed = self.pending.iter().filter(relevant);
        let ask = match (&self.pending[..], handed.next(), handed.next()) {
            ([p], ..) | (_, Some(p), None) if p.guessed() && p.agent != MAIN => p,
            _ => {
                self.shown = None;
                return None;
            }
        };
        let shown = self.shown.take().filter(|(id, _)| *id == ask.id);
        let visible_since = ask.left.unwrap_or(ask.at);
        match (phase, shown) {
            (Phase::Waiting(_), None) if visible_since < polled_at => {
                self.shown = Some((ask.id.clone(), polled_at));
                None
            }
            (Phase::Working, Some((id, at))) if at < polled_at => Some(id),
            (_, shown) => {
                self.shown = shown;
                None
            }
        }
    }

    fn agent(&mut self, id: &str, name: &str, now: i64) -> &mut Agent {
        let agents = &mut self.activity.agents;
        let at = agents.iter().position(|a| a.id == id).unwrap_or_else(|| {
            agents.push(Agent {
                id: id.into(),
                name: name.into(),
                started_at: now,
                ended_at: None,
                steps: vec![],
            });
            agents.len() - 1
        });
        &mut agents[at]
    }

    fn open_tool_step(&mut self, call: &Call, now: i64) {
        let (kind, text) = steps::describe(&call.tool, &call.input, &self.root, &call.cwd);
        self.agent(&call.agent, "", now)
            .open(kind, text, &call.id, now);
    }

    #[allow(clippy::too_many_arguments)]
    fn ask(
        &mut self,
        agent: String,
        tool: String,
        input: Value,
        cwd: String,
        source: Source,
        new_id: &str,
        now: i64,
    ) -> String {
        // Свой вызов узнаём по аргументам. Их мог переписать чужой хук, тогда
        // подходит только единственный вызов того же инструмента.
        let tools = |c: &&Call| c.agent == agent && c.tool == tool;
        let mut calls: Vec<_> = self.calls.iter().filter(tools).collect();
        if calls.iter().any(|c| c.input == input) {
            calls.retain(|c| c.input == input);
        } else if calls.len() > 1 {
            calls.clear();
        }
        if let [call] = calls[..] {
            // Копия — только запрос из другого источника о том же вызове. Если
            // одинаковых вызовов несколько, пару не угадать: лучше лишний вопрос,
            // чем одно решение на два вызова. Остаётся один случай, который отсюда не
            // виден: `PreToolUse` двойника потерян, а запросы пришли вперемешку.
            let copy = self.pending.iter_mut().find(|p| {
                p.call.as_ref() == Some(&call.id)
                    && (p.cwd == cwd && p.input == input)
                    && !p.sources.contains(&source)
                    && self.activity.asks.iter().any(|a| a.id() == p.id)
            });
            if let Some(p) = copy {
                p.sources.push(source);
                return p.id.clone();
            }
        }
        let claimed = |id: &String| self.pending.iter().any(|p| p.call.as_ref() == Some(id));
        let ids = calls.iter().map(|c| c.id.clone());
        let call = ids.into_iter().find(|id| !claimed(id));
        let id = new_id.to_string();
        let (ask, text) = if tool == QUESTION_TOOL {
            let ask = Ask::Question {
                id: id.clone(),
                agent_id: agent.clone(),
                questions: steps::questions(&input),
                at: now,
            };
            (ask, t("ждёт ответа", "waiting for an answer"))
        } else {
            let (title, detail) = steps::permission(&tool, &input);
            let ask = Ask::Permission {
                id: id.clone(),
                agent_id: agent.clone(),
                tool: tool.clone(),
                title,
                detail,
                at: now,
            };
            (ask, t("ждёт разрешения", "waiting for permission"))
        };
        self.activity.asks.push(ask);
        if agent == MAIN {
            self.turn = Turn::Running;
        }
        let lane = self.agent(&agent, "", now);
        // Инструмент ещё не запущен, пока человек не разрешил.
        if let Some(call) = &call {
            lane.steps.retain(|s| s.key != *call);
        }
        lane.open(StepKind::Wait, text.into(), &id, now);
        self.pending.push(Pending {
            id: id.clone(),
            agent,
            tool,
            input,
            cwd,
            sources: vec![source],
            call,
            at: now,
            left: None,
        });
        id
    }

    fn resolve(&mut self, ask: &str, allowed: bool, now: i64) {
        let Some(at) = self.pending.iter().position(|p| p.id == ask) else {
            return;
        };
        let p = self.pending.remove(at);
        self.activity.asks.retain(|a| a.id() != ask);
        self.closed = Some(now);
        self.agent(&p.agent, "", now).close(now, |s| s.key == ask);
        let call = self.calls.iter().find(|c| Some(&c.id) == p.call.as_ref());
        if let Some(call) = call.filter(|_| allowed && p.tool != QUESTION_TOOL).cloned() {
            self.open_tool_step(&call, now);
        }
    }

    fn settle(&mut self, now: i64, which: impl Fn(&Pending) -> bool) {
        let matching = self.pending.iter().filter(|p| which(p));
        let ids: Vec<_> = matching.map(|p| p.id.clone()).collect();
        for id in ids {
            self.resolve(&id, false, now);
        }
    }

    /// Забывает вызовы агента, кроме тех, что ждут решения.
    fn forget_calls(&mut self, agent: &str) {
        let pending = &self.pending;
        self.calls
            .retain(|c| c.agent != agent || pending.iter().any(|p| p.call.as_ref() == Some(&c.id)));
    }

    fn main_stopped(&mut self, background: bool, now: i64) {
        if !background {
            return self.end_turn(now);
        }
        if self.turn == Turn::Background {
            return;
        }
        self.turn = Turn::Background;
        self.settle(now, |p| p.agent == MAIN);
        self.forget_calls(MAIN);
        self.agent(MAIN, "", now).close(now, |_| true);
    }

    fn end_turn(&mut self, now: i64) {
        self.turn = Turn::Idle;
        if !self.pending.is_empty() {
            self.closed = Some(now);
        }
        self.pending.clear();
        self.activity.asks.clear();
        self.calls.clear();
        for a in &mut self.activity.agents {
            a.end(now);
        }
    }

    fn finished(&mut self, tool: &str, input: &Value, cwd: &str) {
        for file in steps::edited_files(tool, input, &self.root, cwd) {
            let files = &mut self.activity.files;
            files.retain(|f| *f != file);
            files.insert(0, file);
            files.truncate(MAX_FILES);
        }
        if tool != "TaskUpdate" {
            return;
        }
        let id = match &input["taskId"] {
            Value::String(id) => id.clone(),
            other => other.to_string(),
        };
        let state = match input["status"].as_str() {
            Some("deleted") => return self.activity.tasks.retain(|t| t.id != id),
            Some("pending") => Some(TaskState::Pending),
            Some("in_progress") => Some(TaskState::Active),
            Some("completed") => Some(TaskState::Done),
            _ => None,
        };
        // Без названия показать нечего: задачу создали до подключения хуков.
        if self.activity.tasks.iter().any(|t| t.id == id) || input["subject"].is_string() {
            self.task(&id, input["subject"].as_str(), state);
        }
    }

    fn task(&mut self, id: &str, text: Option<&str>, state: Option<TaskState>) {
        let tasks = &mut self.activity.tasks;
        let at = tasks.iter().position(|t| t.id == id).unwrap_or_else(|| {
            tasks.push(Task {
                id: id.into(),
                text: String::new(),
                state: TaskState::Pending,
            });
            tasks.len() - 1
        });
        if let Some(text) = text {
            tasks[at].text = steps::one_line(text, 200);
        }
        if let Some(state) = state {
            tasks[at].state = state;
        }
        let extra = tasks.len().saturating_sub(MAX_TASKS);
        tasks.drain(..extra);
    }

    fn agent_stopped(&mut self, id: &str, now: i64) {
        self.settle(now, |p| p.agent == id);
        self.forget_calls(id);
        if let Some(a) = self.activity.agents.iter_mut().find(|a| a.id == id) {
            a.end(now);
        }
    }

    /// Заполняет паузы и держит размер в границах.
    fn tidy(&mut self, now: i64) {
        // Событие субагента могло прийти раньше любого события главного.
        let mut others = self.activity.agents.iter().skip(1);
        if self.turn == Turn::Idle && others.any(|a| a.ended_at.is_none()) {
            self.turn = Turn::Background;
        }
        let turn = self.turn;
        self.activity.summary = match turn {
            // Фоновая задача может идти ещё долго, а ответ на вопрос человека уже дан.
            Turn::Idle | Turn::Background => {
                self.words.as_deref().map(|w| steps::clip(w, MAX_SUMMARY))
            }
            _ => None,
        };
        for a in &mut self.activity.agents {
            if a.id == MAIN {
                a.ended_at = match turn {
                    Turn::Idle => a.ended_at.or(Some(now)),
                    _ => None,
                };
            }
            let filler = match turn {
                Turn::Background if a.id == MAIN => {
                    t("ждёт фоновые задачи", "waiting for background tasks")
                }
                _ => t("думает", "thinking"),
            };
            let busy = a.is_open(|s| s.kind != StepKind::Think);
            a.close(now, |s| {
                s.kind == StepKind::Think && (busy || s.text != filler)
            });
            if a.ended_at.is_none() && !a.is_open(|_| true) {
                a.open(StepKind::Think, filler.into(), "", now);
            }
            let extra = a.steps.len().saturating_sub(MAX_STEPS);
            a.steps.drain(..extra);
        }
        while self.activity.agents.len() > MAX_AGENTS {
            let agents = &self.activity.agents;
            let old = agents.iter().skip(1).position(|a| a.ended_at.is_some());
            self.activity.agents.remove(old.map_or(1, |i| i + 1));
        }
    }
}

impl Agent {
    fn is_open(&self, which: impl Fn(&Step) -> bool) -> bool {
        self.steps.iter().any(|s| s.until.is_none() && which(s))
    }

    fn open(&mut self, kind: StepKind, text: String, key: &str, at: i64) {
        self.steps.push(Step {
            kind,
            text,
            at,
            until: None,
            key: key.into(),
        });
    }

    fn close(&mut self, now: i64, which: impl Fn(&Step) -> bool) {
        self.steps.retain_mut(|s| {
            if s.until.is_some() || !which(s) {
                return true;
            }
            s.until = Some(now.max(s.at));
            s.kind != StepKind::Think || now - s.at >= MIN_THINK
        });
    }

    fn end(&mut self, now: i64) {
        self.close(now, |_| true);
        self.ended_at = self.ended_at.or(Some(now));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{domain::WaitReason, hooks};
    use serde_json::json;

    const S1: &str = "PermissionRequest:Bash";
    const WAITING: Phase = Phase::Waiting(WaitReason::Permission);

    fn event(name: &str, change: Value) -> Event {
        let all: Value = serde_json::from_str(include_str!("../fixtures/hooks.json")).unwrap();
        let mut body = all[name].clone();
        for (key, value) in change.as_object().unwrap() {
            body[key] = value.clone();
        }
        hooks::parse(body.to_string().as_bytes(), Source::Session).unwrap()
    }

    fn question(name: &str) -> Value {
        let all: Value = serde_json::from_str(include_str!("../fixtures/hooks.json")).unwrap();
        all[name]["tool_input"].clone()
    }

    struct Run {
        live: Live,
        now: i64,
    }

    impl Run {
        fn new() -> Self {
            Self {
                live: Live::new("/Users/user/projects/demo"),
                now: 0,
            }
        }

        /// Каждое событие приходит дважды, как при двух подключениях хуков.
        fn send(&mut self, name: &str, change: Value) -> Option<String> {
            self.now += 1000;
            let e = event(name, change);
            let first = self
                .live
                .apply(e.clone(), &format!("ask{}", self.now), self.now);
            let before = self.live.activity().clone();
            let copy = Event {
                source: Source::User,
                ..e
            };
            let second = self.live.apply(copy, "copy", self.now + 1);
            assert_eq!(first, second);
            assert_eq!(&before, self.live.activity(), "{name} удвоилось");
            first
        }

        fn agent(&self, i: usize) -> &Agent {
            &self.live.activity().agents[i]
        }

        fn now_doing(&self, i: usize) -> Vec<(StepKind, &str)> {
            let open = self.agent(i).steps.iter().filter(|s| s.until.is_none());
            open.map(|s| (s.kind, s.text.as_str())).collect()
        }
    }

    const TOUCH: (StepKind, &str) = (StepKind::Run, "запускает touch perm-test.txt");
    const THINK: (StepKind, &str) = (StepKind::Think, "думает");
    const IN_TERMINAL: (StepKind, &str) = (StepKind::Wait, "ждёт ответа в терминале");
    const WAIT: (StepKind, &str) = (StepKind::Wait, "ждёт разрешения");

    #[test]
    fn permission_allowed_here_runs_and_finishes() {
        let mut r = Run::new();
        r.send("UserPromptSubmit", json!({}));
        assert_eq!(r.now_doing(0), [THINK]);
        r.send("PreToolUse", json!({}));
        assert_eq!(r.now_doing(0), [TOUCH]);
        let ask = r.send(S1, json!({})).unwrap();
        assert_eq!(r.now_doing(0), [WAIT]);
        let [Ask::Permission {
            tool,
            detail,
            agent_id,
            ..
        }] = &r.live.activity().asks[..]
        else {
            panic!("{:?}", r.live.activity().asks);
        };
        assert_eq!(
            (&tool[..], &detail[..], &agent_id[..]),
            ("Bash", "touch perm-test.txt", MAIN)
        );

        r.live.decided(&ask, true, 4000);
        assert_eq!(r.now_doing(0), [TOUCH]);
        assert!(r.live.activity().asks.is_empty() && r.live.request(&ask).is_none());
        r.now = 4000;
        r.send(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "toolu_01Lm3bJ8EzkQcawiSuASmaSi"}),
        );
        assert_eq!(r.now_doing(0), [THINK]);
        r.send("Stop", json!({"background_tasks": []}));
        let main = r.agent(0);
        assert!(main.steps.iter().all(|s| s.until.is_some()));
        assert_eq!(main.ended_at, Some(6000));
        let summary = r.live.activity().summary.clone();
        assert!(summary.as_ref().unwrap().starts_with("The Explore agent"));
        // Закрытие сессии не стирает итог, новый ход стирает.
        r.send("SessionEnd", json!({}));
        assert_eq!(r.live.activity().summary, summary);
        r.send("UserPromptSubmit", json!({"prompt_id": "new"}));
        assert_eq!(r.live.activity().summary, None);
        assert_eq!(r.agent(0).ended_at, None);
    }

    #[test]
    fn answer_in_terminal_is_noticed_by_any_source() {
        let waiting = || {
            let mut r = Run::new();
            r.send("PreToolUse", json!({}));
            let ask = r.send(S1, json!({})).unwrap();
            (r, ask)
        };
        // Опрос начался раньше запроса и ещё ничего о нём не знает.
        let (mut r, ask) = waiting();
        assert!(!r.live.sync(Phase::Working, "", 1900));
        assert!(!r.live.sync(WAITING, "", 9000));
        assert!(r.live.request(&ask).is_some());
        assert!(r.live.sync(Phase::Working, "", 9500));
        assert!(r.live.request(&ask).is_none());
        assert_eq!(r.now_doing(0), [TOUCH]);

        let (mut r, ask) = waiting();
        r.send(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "toolu_01Lm3bJ8EzkQcawiSuASmaSi"}),
        );
        assert!(r.live.request(&ask).is_none());

        let (mut r, ask) = waiting();
        r.live.apply(
            Event {
                kind: EventKind::Interrupt,
                ..event("Stop", json!({}))
            },
            "",
            3000,
        );
        assert!(r.live.request(&ask).is_none());
        assert!(r.agent(0).ended_at.is_some());
        assert_eq!(r.live.activity().summary, None);

        // Вышло время хука: отвечать нечем, но сессия ещё ждёт.
        let (mut r, ask) = waiting();
        r.live.disconnected(&ask, r.now);
        assert!(r.live.activity().asks.is_empty());
        r.live.sync(WAITING, "", 9000);
        assert_eq!(r.now_doing(0), [IN_TERMINAL]);
        r.live.sync(Phase::Idle, "", 12000);
        assert!(r.now_doing(0).is_empty());
    }

    #[test]
    fn equal_calls_get_separate_asks() {
        let mut live = Live::new("/p");
        for id in ["a", "b"] {
            live.apply(event("PreToolUse", json!({"tool_use_id": id})), "", 1);
        }
        let first = live.apply(event(S1, json!({})), "1", 2);
        let second = live.apply(event(S1, json!({})), "2", 3);
        assert_eq!(
            (first.as_deref(), second.as_deref()),
            (Some("1"), Some("2"))
        );
        assert_eq!(live.activity().asks.len(), 2);
    }

    /// Встроенный `web-fetch` не присылает ни `SubagentStart`, ни `SubagentStop`.
    #[test]
    fn a_subagent_ends_with_the_call_that_ran_it() {
        let mut r = Run::new();
        r.send("UserPromptSubmit", json!({}));
        r.send(
            "PreToolUse",
            json!({"agent_id": "w", "agent_type": "web-fetch"}),
        );
        let result = |status| json!({"tool_name": "Agent", "tool_use_id": status, "tool_response": {"status": status, "agentId": "w"}});
        r.send("PostToolUse", result("async_launched"));
        assert_eq!(r.agent(1).ended_at, None);
        r.send("PostToolUse", result("completed"));
        assert!(r.agent(1).ended_at.is_some() && r.now_doing(1).is_empty());
    }

    #[test]
    fn subagents_keep_the_turn_alive() {
        let mut r = Run::new();
        r.send("UserPromptSubmit", json!({}));
        r.send("SubagentStart", json!({}));
        assert_eq!(
            (&r.agent(1).name[..], r.now_doing(1)),
            ("Explore", vec![THINK])
        );
        let inner = json!({"agent_id": "a68d615480af8f342", "agent_type": "Explore"});
        r.send("PreToolUse", inner.clone());
        assert_eq!((r.now_doing(0), r.now_doing(1)), (vec![THINK], vec![TOUCH]));
        r.send("Stop", json!({}));
        assert!(r.live.activity().summary.is_some(), "ответ виден сразу");
        assert_eq!(r.now_doing(0), [(StepKind::Think, "ждёт фоновые задачи")]);
        assert_eq!(r.now_doing(1), [TOUCH]);

        r.send("SubagentStop:internal", json!({}));
        r.send("SubagentStop", json!({}));
        assert_eq!(r.live.activity().agents.len(), 2);
        assert!(r.agent(1).ended_at.is_some() && r.now_doing(1).is_empty());
        // Последний вызов субагента приходит уже после его конца.
        r.send("PostToolUse", inner.clone());
        r.send("PreToolUse", inner);
        assert!(r.agent(1).ended_at.is_some() && r.now_doing(1).is_empty());
        r.send("UserPromptSubmit", json!({"prompt_id": "back"}));
        r.send("Stop", json!({"background_tasks": []}));
        assert!(r.agent(0).ended_at.is_some() && r.live.activity().summary.is_some());
    }

    #[test]
    fn subagent_ask_survives_a_working_session() {
        let mut r = Run::new();
        let inner = json!({"agent_id": "a68d615480af8f342", "agent_type": "Explore"});
        r.send("PreToolUse", inner.clone());
        let ask = r.send(S1, inner.clone()).unwrap();
        assert!(!r.live.sync(Phase::Working, "", 60_000));
        assert!(r.live.request(&ask).is_some());
        // Время хука вышло, вопрос появился в терминале, и там ответили.
        r.live.disconnected(&ask, r.now);
        assert_eq!(r.now_doing(1), [IN_TERMINAL]);
        let mut next = inner;
        next["tool_use_id"] = json!("next");
        r.send("PreToolUse", next);
        assert_eq!(r.now_doing(1), [TOUCH]);
    }

    #[test]
    fn tasks_and_files_follow_the_work() {
        let mut r = Run::new();
        r.send("TaskCreated", json!({}));
        let update = |status: &str| json!({"tool_name": "TaskUpdate", "tool_use_id": status, "tool_input": {"taskId": "1", "status": status}});
        let state = |r: &Run| {
            r.live
                .activity()
                .tasks
                .iter()
                .map(|t| t.state)
                .collect::<Vec<_>>()
        };
        assert_eq!(state(&r), [TaskState::Pending]);
        r.send("PostToolUse", update("in_progress"));
        assert_eq!(state(&r), [TaskState::Active]);
        r.send("TaskCreated", json!({}));
        assert_eq!(state(&r), [TaskState::Active]);
        r.send("TaskCompleted", json!({}));
        assert_eq!(state(&r), [TaskState::Done]);
        r.send("PostToolUse", update("deleted"));
        assert!(state(&r).is_empty());

        for file in ["a.rs", "b.rs", "a.rs"] {
            let input = json!({"file_path": format!("/Users/user/projects/demo/.claude/worktrees/w/{file}")});
            r.send(
                "PostToolUse",
                json!({"tool_name": "Edit", "tool_input": input}),
            );
        }
        assert_eq!(r.live.activity().files, ["a.rs", "b.rs"]);
    }

    #[test]
    fn question_is_parsed_from_the_fixture() {
        let mut r = Run::new();
        r.send(
            "PreToolUse",
            json!({"tool_name": "AskUserQuestion", "tool_input": question("PermissionRequest:AskUserQuestion")}),
        );
        r.send("PermissionRequest:AskUserQuestion", json!({}));
        let [Ask::Question { questions, .. }] = &r.live.activity().asks[..] else {
            panic!("{:?}", r.live.activity().asks);
        };
        assert_eq!(questions[0].text, "Red or blue?");
        assert_eq!(questions[0].options, ["Red", "Blue"]);
        assert!(!questions[0].multiple);
        // Форма, которую ждёт `src/api.ts`.
        let json = serde_json::to_value(&r.live.activity().asks[0]).unwrap();
        assert_eq!(
            (&json["kind"], &json["agentId"]),
            (&json!("question"), &json!("main"))
        );
    }

    #[test]
    fn restart_keeps_history_but_not_asks() {
        let mut r = Run::new();
        r.send("PreToolUse", json!({}));
        let ask = r.send(S1, json!({})).unwrap();
        let mut live = Live::restore(r.live.saved());
        assert!(live.request(&ask).is_none() && live.activity().asks.is_empty());
        assert!(live.activity().agents[0]
            .steps
            .iter()
            .all(|s| s.until.is_some()));
        // Ход закончился, пока MADE был закрыт.
        assert!(live.sync(Phase::Done, "", 1_000_000));
        assert_eq!(live.activity().agents[0].ended_at, Some(2000));
    }

    #[test]
    fn size_is_bounded() {
        let mut live = Live::new("/p");
        for i in 0..1000 {
            let id = i.to_string();
            live.apply(event("PreToolUse", json!({"tool_use_id": id})), "", i);
            live.apply(event("PostToolUse", json!({"tool_use_id": id})), "", i);
            live.apply(event("SubagentStart", json!({"agent_id": id})), "", i);
            live.apply(event("TaskCreated", json!({"task_id": id})), "", i);
        }
        let a = live.activity();
        assert_eq!(a.agents[0].id, MAIN);
        assert_eq!(
            (a.agents[0].steps.len(), a.agents.len()),
            (MAX_STEPS, MAX_AGENTS)
        );
        assert_eq!(a.tasks.len(), MAX_TASKS);
        assert!(live
            .saved()
            .agents
            .iter()
            .all(|a| a.steps.len() <= MAX_SAVED_STEPS));
    }

    #[test]
    fn requests_without_a_known_call_stay_separate() {
        let mut live = Live::new("/p");
        let first = live.apply(event(S1, json!({})), "1", 1);
        let second = live.apply(event(S1, json!({"cwd": "/other"})), "2", 2);
        assert_ne!(first, second);
        // Без известного вызова и другой источник ничего не доказывает.
        let copy = Event {
            source: Source::User,
            ..event(S1, json!({}))
        };
        assert_eq!(live.apply(copy, "3", 3).as_deref(), Some("3"));
    }

    #[test]
    fn copies_of_two_equal_calls_never_share_an_ask() {
        let mut live = Live::new("/p");
        for id in ["a", "a", "b", "b"] {
            live.apply(event("PreToolUse", json!({"tool_use_id": id})), "", 1);
        }
        use Source::{Session, User};
        for order in [
            [Session, User, Session, User],
            [Session, Session, User, User],
        ] {
            let mut live = live.clone();
            for (i, source) in order.into_iter().enumerate() {
                let e = Event {
                    source,
                    ..event(S1, json!({}))
                };
                let id = i.to_string();
                assert_eq!(live.apply(e, &id, 2), Some(id));
            }
        }
    }

    #[test]
    fn second_request_from_the_same_source_is_not_a_copy() {
        let mut live = Live::new("/p");
        live.apply(event("PreToolUse", json!({})), "", 1);
        let from = |source| Event {
            source,
            ..event(S1, json!({}))
        };
        assert_eq!(
            live.apply(from(Source::Session), "1", 2).as_deref(),
            Some("1")
        );
        assert_eq!(live.apply(from(Source::User), "2", 2).as_deref(), Some("1"));
        assert_eq!(live.apply(from(Source::User), "3", 2).as_deref(), Some("3"));
    }

    #[test]
    fn request_rewritten_by_another_hook_finds_its_call() {
        let mut r = Run::new();
        r.send("PreToolUse", json!({}));
        let ask = r
            .send(S1, json!({"tool_input": {"command": "rtk touch"}}))
            .unwrap();
        r.send(
            "PostToolUse",
            json!({"tool_name": "Bash", "tool_use_id": "toolu_01Lm3bJ8EzkQcawiSuASmaSi"}),
        );
        assert!(r.live.request(&ask).is_none());
    }

    /// Порядок измерен: второй вызов того же сообщения начинается после запроса первого.
    #[test]
    fn parallel_call_does_not_close_the_ask() {
        let mut r = Run::new();
        let inner = |id: &str| json!({"agent_id": "x", "agent_type": "Explore", "tool_use_id": id});
        r.send("PreToolUse", inner("a"));
        let ask = r.send(S1, inner("a")).unwrap();
        let mut other = inner("b");
        other["tool_name"] = json!("Read");
        r.send("PreToolUse", other);
        assert!(r.live.request(&ask).is_some());
    }

    #[test]
    fn handed_over_ask_waits_until_the_next_event_of_its_agent() {
        const CALL: &str = "toolu_01Lm3bJ8EzkQcawiSuASmaSi";
        let handed = || {
            let mut r = Run::new();
            let inner = json!({"agent_id": "x", "agent_type": "Explore", "tool_use_id": CALL});
            // Соседний вызов уже идёт, его конец ничего не говорит о запросе.
            let mut near = inner.clone();
            near["tool_use_id"] = json!("near");
            near["tool_name"] = json!("Read");
            r.send("PreToolUse", near.clone());
            r.send("PreToolUse", inner.clone());
            let ask = r.send(S1, inner).unwrap();
            let opened = r.now;
            assert!(!r.live.hand_over(60_000, opened + 59_999));
            assert!(r.live.request(&ask).is_some());
            assert!(r.live.hand_over(60_000, opened + 60_000));
            assert!(!r.live.hand_over(60_000, opened + 61_000));
            assert!(r.live.request(&ask).is_none() && r.live.activity().asks.is_empty());
            r.now = opened + 60_000;
            r.send("PostToolUse", near);
            // Главный агент и опрос тоже ничего не решают.
            r.send("Stop", json!({}));
            r.live.sync(Phase::Working, "", r.now + 60_000);
            assert_eq!(r.now_doing(1), [IN_TERMINAL]);
            let waits: Vec<_> = r.live.waits().collect();
            assert_eq!((waits.len(), &waits[0].id, waits[0].at), (1, &ask, opened));
            r
        };
        let inner = |id: &str| json!({"agent_id": "x", "agent_type": "Explore", "tool_name": "Bash", "tool_use_id": id});
        let over = [
            ("PostToolUse", inner(CALL)),
            (
                "PostToolUse",
                json!({"agent_id": "x", "agent_type": "Explore", "tool_name": "Bash", "tool_use_id": CALL, "hook_event_name": "PostToolUseFailure"}),
            ),
            ("PreToolUse", inner("next")),
            ("SubagentStop", json!({"agent_id": "x"})),
            ("Stop", json!({"hook_event_name": "Interrupt"})),
            ("SessionEnd", json!({})),
        ];
        for (name, change) in over {
            let mut r = handed();
            r.send(name, change.clone());
            assert_eq!(r.live.waits().count(), 0, "{name} {change}");
            assert!(!r.now_doing(1).contains(&IN_TERMINAL));
        }
    }

    #[test]
    fn main_ask_is_never_handed_over() {
        let mut r = Run::new();
        r.send("PreToolUse", json!({}));
        let ask = r.send(S1, json!({})).unwrap();
        assert!(!r.live.hand_over(60_000, i64::MAX / 2));
        assert!(r.live.request(&ask).is_some());
    }

    /// Субагенты с запросами, которые MADE уже отдал терминалу в момент `HANDED`.
    fn handed_over(agents: &[&str]) -> Live {
        let mut live = Live::new("/p");
        for (i, id) in agents.iter().enumerate() {
            let inner = json!({"agent_id": id, "agent_type": "Explore", "tool_use_id": id});
            live.apply(event("PreToolUse", inner.clone()), "", 1);
            live.apply(event(S1, inner), &i.to_string(), 1);
        }
        assert!(live.hand_over(HANDED - 1, HANDED));
        live
    }
    const HANDED: i64 = 100_000;

    #[test]
    fn poll_ends_the_only_handed_over_wait_after_showing_it() {
        let waits = |live: &Live| live.waits().count();
        let mut live = handed_over(&["x"]);
        // Опрос ещё не показывал ожидание или начался до передачи.
        live.sync(Phase::Working, "", HANDED + 1000);
        live.sync(WAITING, "", HANDED - 1);
        live.sync(Phase::Working, "", HANDED + 2000);
        assert_eq!(waits(&live), 1);
        live.sync(WAITING, "", HANDED + 3000);
        // Запоздавший старый опрос.
        live.sync(Phase::Working, "", HANDED + 2500);
        assert_eq!(waits(&live), 1);
        live.sync(Phase::Working, "", HANDED + 4000);
        assert_eq!(waits(&live), 0);

        let mut live = handed_over(&["x", "y"]);
        live.sync(WAITING, "", HANDED + 1000);
        live.sync(Phase::Working, "", HANDED + 2000);
        assert_eq!(waits(&live), 2);
        // Ожидание показали, пока запросов было два: чьё оно, неизвестно.
        live.apply(
            event("SubagentStop", json!({"agent_id": "x"})),
            "",
            HANDED + 2500,
        );
        live.sync(Phase::Working, "", HANDED + 3000);
        assert_eq!(waits(&live), 1);
    }

    #[test]
    fn bypass_follows_the_mode_of_the_main_agent() {
        let mut r = Run::new();
        let mut mode = |name: &str, change: Value| {
            r.send(name, change);
            r.live.activity().bypass
        };
        let bypass = || json!({ "permission_mode": "bypassPermissions" });
        assert!(!mode("UserPromptSubmit", json!({})));
        assert!(mode("PreToolUse", bypass()));
        // Одни события о режиме молчат, другие говорят о режиме субагента.
        assert!(mode("TaskCreated", json!({})));
        assert!(mode("SubagentStop", json!({})));
        assert!(!mode("Stop", json!({})));
        assert!(!mode("SubagentStop", bypass()));
        assert!(mode("UserPromptSubmit", bypass()));
        assert!(Live::restore(r.live.saved()).activity().bypass);
        assert!(!mode_missing());
    }

    /// Запись, сделанная до появления поля.
    fn mode_missing() -> bool {
        let mut old = json!(Activity::default());
        old.as_object_mut().unwrap().remove("bypass");
        serde_json::from_value::<Activity>(old).unwrap().bypass
    }

    #[test]
    fn finished_call_closes_only_its_own_ask() {
        let mut live = Live::new("/p");
        live.apply(event("PreToolUse", json!({"tool_use_id": "a"})), "", 1);
        for id in ["1", "2", "3"] {
            live.apply(event(S1, json!({})), id, 2);
        }
        let open = |live: &Live| live.waits().map(|w| w.id).collect::<Vec<_>>();
        let end = |id: &str, source| {
            let of_touch = json!({"tool_name": "Bash", "tool_use_id": id,
                "tool_input": {"command": "touch perm-test.txt", "description": "Create empty file perm-test.txt in current directory"}});
            Event {
                source,
                ..event("PostToolUse", of_touch)
            }
        };
        for source in Source::ALL {
            live.apply(end("a", source), "", 3);
            assert_eq!(open(&live), ["2", "3"]);
        }
        for source in Source::ALL {
            live.apply(end("unknown", source), "", 4);
            assert_eq!(open(&live), ["3"]);
        }
    }

    fn subagent_asks(live: &mut Live, agent: &str, now: i64) {
        let inner = json!({"agent_id": agent, "agent_type": "Explore", "tool_use_id": agent});
        live.apply(event("PreToolUse", inner.clone()), "", now);
        live.apply(event(S1, inner), agent, now);
    }

    #[test]
    fn foreground_subagent_answered_in_terminal_frees_the_held_ask() {
        let mut live = Live::new("/p");
        subagent_asks(&mut live, "x", 1000);
        // Опрос начался раньше запроса: показал чужое ожидание.
        live.sync(WAITING, "", 900);
        live.sync(Phase::Working, "", 2000);
        assert!(live.request("x").is_some());
        live.sync(WAITING, "", 3000);
        assert!(live.request("x").is_some());
        live.sync(Phase::Working, "", 4000);
        assert!(live.request("x").is_none() && live.waits().count() == 0);

        // Увиденный диалог прошлого запроса не относится к новому.
        subagent_asks(&mut live, "y", 5000);
        live.sync(WAITING, "", 6000);
        live.apply(event("SubagentStop", json!({"agent_id": "y"})), "", 6500);
        subagent_asks(&mut live, "z", 7000);
        live.sync(Phase::Working, "", 8000);
        assert!(live.request("z").is_some());

        // Запросов два: чей диалог, неизвестно.
        subagent_asks(&mut live, "w", 9000);
        live.sync(WAITING, "", 10_000);
        live.sync(Phase::Working, "", 11_000);
        assert!(live.request("z").is_some() && live.request("w").is_some());
    }

    #[test]
    fn background_subagent_keeps_its_held_ask_through_busy_polls() {
        let mut live = Live::new("/p");
        subagent_asks(&mut live, "x", 1000);
        for at in 1..100 {
            live.sync(Phase::Working, "", at * 1500);
        }
        assert!(live.request("x").is_some());
    }
}
