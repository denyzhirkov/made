//! Состояния сессий, группы главного экрана и правила перехода между ними.
//! Ничего не знает о Claude Code CLI, базе и окне.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

/// Опрос отстаёт от хуков: за это время состояние в CLI успевает обновиться.
pub const SETTLE: i64 = 2_000;

/// Агент, который ведёт сессию.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Claude,
    Codex,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitReason {
    Permission,
    Answer,
    Dialog,
    Unspecified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "reason")]
pub enum Phase {
    Waiting(WaitReason),
    Working,
    Done,
    Failed,
    Stopped,
    Idle,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Interactive,
    Background,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Session {
    pub id: String,
    pub provider: Provider,
    /// Есть только у фоновых сессий.
    pub short_id: Option<String>,
    pub project: String,
    pub project_path: String,
    /// Отличается от `project_path`, если сессия ушла в свой worktree.
    #[serde(skip)]
    pub cwd: String,
    pub name: String,
    pub kind: Kind,
    pub alive: bool,
    pub started_at: Option<i64>,
    pub phase: Phase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    Waiting,
    Review,
    Working,
    Calm,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Card {
    #[serde(flatten)]
    pub session: Session,
    pub group: Group,
    /// Когда началось текущее состояние. `None`, если это было до первого опроса.
    pub since: Option<i64>,
}

/// То, что нужно помнить о сессии между опросами и перезапусками.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Memory {
    pub phase: Phase,
    pub since: Option<i64>,
    pub needs_review: bool,
}

#[derive(Debug, PartialEq)]
pub struct Change {
    pub session: Session,
    pub needs_review: bool,
    /// Запрос из хука, ради которого зовём человека.
    pub ask: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenAsk {
    pub id: String,
    pub reason: WaitReason,
    pub at: i64,
}

/// Запросы из хуков по сессиям. CLI не показывает ожидание субагента.
#[derive(Debug, Default)]
pub struct Asks {
    pub open: HashMap<String, Vec<OpenAsk>>,
    /// Когда закрылся последний запрос.
    pub closed: HashMap<String, i64>,
}

impl Asks {
    /// Жива ли сессия, решает опрос: законченную запрос не оживляет.
    fn of(&self, s: &Session) -> &[OpenAsk] {
        let over = matches!(s.phase, Phase::Done | Phase::Failed | Phase::Stopped);
        match self.open.get(&s.id) {
            Some(open) if s.alive && !over => open,
            _ => &[],
        }
    }
}

pub struct Tracker {
    memory: HashMap<String, Memory>,
    /// Открытые запросы, о которых уже сообщили.
    announced: HashSet<String>,
    /// До самого первого опроса всё завершённое считается уже просмотренным.
    first_run: bool,
}

impl Tracker {
    pub fn new(saved: Option<HashMap<String, Memory>>) -> Self {
        Self {
            first_run: saved.is_none(),
            memory: saved.unwrap_or_default(),
            announced: HashSet::new(),
        }
    }

    pub fn memory(&self) -> &HashMap<String, Memory> {
        &self.memory
    }

    /// Когда процесс законченной сессии выходит, CLI снова называет её ждущей.
    pub fn keep_finished(&self, sessions: &mut [Session]) {
        for s in sessions {
            let finished = self
                .memory
                .get(&s.id)
                .is_some_and(|m| m.phase == Phase::Done);
            if finished && !s.alive && s.phase == Phase::Waiting(WaitReason::Unspecified) {
                s.phase = Phase::Done;
            }
        }
    }

    /// Принимает список, опрос которого начался в `polled_at`. Возвращает сессии,
    /// сменившие состояние, и новые запросы. Одно ожидание — одно изменение.
    pub fn update(
        &mut self,
        sessions: &[Session],
        asks: &Asks,
        polled_at: i64,
        now: i64,
    ) -> Vec<Change> {
        let mut announced = HashSet::new();
        let mut changes = Vec::new();
        let mut next = HashMap::with_capacity(sessions.len());
        for s in sessions {
            let open = asks.of(s);
            for ask in open {
                if !self.announced.contains(&ask.id) {
                    changes.push(Change {
                        session: Session {
                            phase: Phase::Waiting(ask.reason),
                            ..s.clone()
                        },
                        needs_review: false,
                        ask: Some(ask.id.clone()),
                    });
                }
                announced.insert(ask.id.clone());
            }
            let old = self.memory.get(&s.id);
            if let Some(old) = old.filter(|m| m.phase == s.phase) {
                next.insert(s.id.clone(), old.clone());
                continue;
            }
            if let Phase::Waiting(reason) = s.phase {
                let closed = asks.closed.get(&s.id);
                if open.is_empty() && closed.is_some_and(|at| polled_at < at + SETTLE) {
                    // Опрос мог застать запрос, на который уже ответили. Решит следующий.
                    if let Some(old) = old {
                        next.insert(s.id.clone(), old.clone());
                    }
                    continue;
                }
                let same = |a: &OpenAsk| a.reason == reason || reason == WaitReason::Unspecified;
                if open.iter().any(same) {
                    next.insert(
                        s.id.clone(),
                        Memory {
                            phase: s.phase,
                            since: Some(now),
                            needs_review: false,
                        },
                    );
                    continue;
                }
            }
            let needs_review = !self.first_run
                && match s.phase {
                    Phase::Done | Phase::Failed => true,
                    // У интерактивной сессии нет «done»: ход закончен, когда работа сменилась покоем.
                    Phase::Idle => old.is_some_and(|m| m.phase == Phase::Working),
                    _ => false,
                };
            let since = (!self.first_run).then_some(now);
            next.insert(
                s.id.clone(),
                Memory {
                    phase: s.phase,
                    since,
                    needs_review,
                },
            );
            changes.push(Change {
                session: s.clone(),
                needs_review,
                ask: None,
            });
        }
        self.announced = announced;
        self.memory = next;
        self.first_run = false;
        changes
    }

    /// Ответили не все агенты: память о сессиях вне списка остаётся, кроме `gone`,
    /// о которых точно известно, что их больше нет.
    pub fn update_partial(
        &mut self,
        sessions: &[Session],
        gone: &HashSet<String>,
        asks: &Asks,
        polled_at: i64,
        now: i64,
    ) -> Vec<Change> {
        let (memory, announced) = (self.memory.clone(), self.announced.clone());
        let changes = self.update(sessions, asks, polled_at, now);
        for (id, m) in memory.into_iter().filter(|(id, _)| !gone.contains(id)) {
            self.memory.entry(id).or_insert(m);
        }
        self.announced.extend(announced);
        changes
    }

    pub fn mark_reviewed(&mut self, id: &str) {
        if let Some(m) = self.memory.get_mut(id) {
            m.needs_review = false;
        }
    }

    /// Карточки в порядке показа: группы сверху вниз. Внутри «ждут» и «готово»
    /// сверху те, кто ждёт дольше, в остальных — самые свежие.
    pub fn cards(&self, sessions: &[Session], asks: &Asks) -> Vec<Card> {
        let mut cards: Vec<Card> = sessions
            .iter()
            .map(|s| {
                if let Some(ask) = asks.of(s).iter().min_by_key(|a| a.at) {
                    return Card {
                        group: Group::Waiting,
                        since: Some(ask.at),
                        session: Session {
                            phase: Phase::Waiting(ask.reason),
                            ..s.clone()
                        },
                    };
                }
                let m = self.memory.get(&s.id);
                Card {
                    group: group(s.phase, m.is_some_and(|m| m.needs_review)),
                    since: m.and_then(|m| m.since),
                    session: s.clone(),
                }
            })
            .collect();
        cards.sort_by_key(|c| {
            let at = c.since.or(c.session.started_at).unwrap_or(0);
            let oldest_first = matches!(c.group, Group::Waiting | Group::Review);
            // Ждущая сессия без процесса обычно забыта и не должна закрывать живые.
            let abandoned = c.group == Group::Waiting && !c.session.alive;
            (
                c.group as u8,
                abandoned,
                if oldest_first { at } else { -at },
                c.session.id.clone(),
            )
        });
        cards
    }
}

fn group(phase: Phase, needs_review: bool) -> Group {
    match phase {
        Phase::Waiting(_) => Group::Waiting,
        _ if needs_review => Group::Review,
        // Незнакомое состояние держим на виду, а не прячем в свёрнутой группе.
        Phase::Working | Phase::Unknown => Group::Working,
        Phase::Done | Phase::Failed | Phase::Stopped | Phase::Idle => Group::Calm,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Project {
    pub path: String,
    pub name: String,
    pub saved: bool,
    /// Чем запускали здесь задачу в последний раз.
    pub provider: Provider,
    /// Просили ли в последний раз не гасить сессию после завершения.
    pub keep: bool,
}

/// С чем в последний раз запускали задачу в папке.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Launch {
    pub provider: Provider,
    pub keep: bool,
}

impl Project {
    pub fn new(path: &str, saved: bool, launched: &HashMap<String, Launch>) -> Self {
        let last = launched.get(path);
        Self {
            path: path.into(),
            name: project_name(path).into(),
            saved,
            provider: last.map_or(Provider::Claude, |l| l.provider),
            keep: last.is_some_and(|l| l.keep),
        }
    }
}

/// Проект сессии: рабочие копии относятся к своей основной папке.
pub fn project_path(cwd: &str) -> &str {
    let root = cwd.split("/.claude/worktrees/").next().unwrap_or(cwd);
    root.trim_end_matches('/')
}

pub fn project_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Добавленные вручную проекты и проекты текущих сессий, по имени.
pub fn projects(
    saved: &[String],
    sessions: &[Session],
    launched: &HashMap<String, Launch>,
) -> Vec<Project> {
    let mut all: Vec<_> = saved
        .iter()
        .map(|p| Project::new(p, true, launched))
        .collect();
    for s in sessions {
        if !s.project_path.is_empty() && !all.iter().any(|p| p.path == s.project_path) {
            all.push(Project::new(&s.project_path, false, launched));
        }
    }
    all.sort_by_key(|p| (p.name.to_lowercase(), p.path.clone()));
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(id: &str, phase: Phase) -> Session {
        Session {
            id: id.into(),
            provider: Provider::Claude,
            short_id: None,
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

    fn group_of(t: &Tracker, x: &Session) -> Group {
        t.cards(std::slice::from_ref(x), &Asks::default())[0].group
    }

    #[test]
    fn worktree_belongs_to_its_project() {
        assert_eq!(project_path("/p/app/.claude/worktrees/fix"), "/p/app");
        assert_eq!(project_path("/p/app/"), "/p/app");
    }

    #[test]
    fn first_run_treats_old_results_as_reviewed() {
        let mut t = Tracker::new(None);
        let done = s("a", Phase::Done);
        t.update(std::slice::from_ref(&done), &Asks::default(), 10, 10);
        assert_eq!(group_of(&t, &done), Group::Calm);
        assert_eq!(t.cards(&[done], &Asks::default())[0].since, None);
    }

    #[test]
    fn finished_work_needs_review_until_marked() {
        let mut t = Tracker::new(Some(HashMap::new()));
        t.update(&[s("a", Phase::Working)], &Asks::default(), 10, 10);
        let done = s("a", Phase::Done);
        let changes = t.update(std::slice::from_ref(&done), &Asks::default(), 20, 20);
        assert!(changes[0].needs_review);
        assert_eq!(group_of(&t, &done), Group::Review);
        assert!(t
            .update(std::slice::from_ref(&done), &Asks::default(), 30, 30)
            .is_empty());
        assert_eq!(
            t.cards(std::slice::from_ref(&done), &Asks::default())[0].since,
            Some(20)
        );
        t.mark_reviewed("a");
        assert_eq!(group_of(&t, &done), Group::Calm);
        // Новый результат снова просит внимания.
        t.update(&[s("a", Phase::Working)], &Asks::default(), 40, 40);
        t.update(std::slice::from_ref(&done), &Asks::default(), 50, 50);
        assert_eq!(group_of(&t, &done), Group::Review);
    }

    #[test]
    fn finished_session_stays_finished_without_its_process() {
        let mut t = Tracker::new(Some(HashMap::new()));
        t.update(&[s("a", Phase::Working)], &Asks::default(), 10, 10);
        t.update(&[s("a", Phase::Done)], &Asks::default(), 20, 20);
        let waiting = Phase::Waiting(WaitReason::Unspecified);
        let exited = |id| Session {
            alive: false,
            ..s(id, waiting)
        };
        let mut all = [exited("a"), exited("b")];
        t.keep_finished(&mut all);
        assert_eq!(all.each_ref().map(|s| s.phase), [Phase::Done, waiting]);
        assert!(t.update(&all[..1], &Asks::default(), 30, 30).is_empty());
        assert_eq!(group_of(&t, &all[0]), Group::Review);
        // Живая сессия спросила по-настоящему.
        let mut asked = [s("a", waiting)];
        t.keep_finished(&mut asked);
        assert_eq!(asked[0].phase, waiting);
    }

    #[test]
    fn interactive_idle_needs_review_only_after_work() {
        let mut t = Tracker::new(Some(HashMap::new()));
        let idle = s("a", Phase::Idle);
        t.update(std::slice::from_ref(&idle), &Asks::default(), 10, 10);
        assert_eq!(group_of(&t, &idle), Group::Calm);
        t.update(&[s("a", Phase::Working)], &Asks::default(), 20, 20);
        t.update(std::slice::from_ref(&idle), &Asks::default(), 30, 30);
        assert_eq!(group_of(&t, &idle), Group::Review);
    }

    #[test]
    fn work_finished_while_app_was_closed_is_noticed() {
        let saved = Memory {
            phase: Phase::Working,
            since: Some(1),
            needs_review: false,
        };
        let mut t = Tracker::new(Some(HashMap::from([("a".into(), saved)])));
        let done = s("a", Phase::Done);
        t.update(std::slice::from_ref(&done), &Asks::default(), 10, 10);
        assert_eq!(group_of(&t, &done), Group::Review);
    }

    #[test]
    fn changed_wait_reason_is_a_change_and_gone_sessions_are_forgotten() {
        let mut t = Tracker::new(Some(HashMap::new()));
        t.update(
            &[s("a", Phase::Waiting(WaitReason::Permission))],
            &Asks::default(),
            10,
            10,
        );
        assert_eq!(
            t.update(
                &[s("a", Phase::Waiting(WaitReason::Answer))],
                &Asks::default(),
                20,
                20
            )
            .len(),
            1
        );
        t.update(&[], &Asks::default(), 30, 30);
        assert!(t.memory().is_empty());
    }

    #[test]
    fn order_is_groups_then_longest_wait_with_abandoned_last() {
        let mut t = Tracker::new(Some(HashMap::new()));
        let wait = |id| s(id, Phase::Waiting(WaitReason::Permission));
        let mut dead = wait("dead");
        dead.alive = false;
        t.update(&[dead.clone(), wait("old")], &Asks::default(), 10, 10);
        let all = [
            s("idle", Phase::Idle),
            s("busy", Phase::Working),
            wait("new"),
            dead,
            wait("old"),
        ];
        t.update(&all, &Asks::default(), 20, 20);
        let ids: Vec<_> = t
            .cards(&all, &Asks::default())
            .into_iter()
            .map(|c| c.session.id)
            .collect();
        assert_eq!(ids, ["old", "new", "dead", "busy", "idle"]);
    }

    #[test]
    fn projects_merge_without_duplicates() {
        let saved = ["/z/beta".to_string(), "/p".to_string()];
        let mut other = s("a", Phase::Idle);
        other.project_path = "/x/Alpha".into();
        let all = projects(&saved, &[s("b", Phase::Idle), other], &HashMap::new());
        let got: Vec<_> = all.iter().map(|p| (p.name.as_str(), p.saved)).collect();
        assert_eq!(got, [("Alpha", false), ("beta", true), ("p", true)]);
    }

    const PERMISSION: Phase = Phase::Waiting(WaitReason::Permission);

    fn open(asks: &[(&str, WaitReason, i64)]) -> Asks {
        let ask = |(id, reason, at): &(&str, WaitReason, i64)| OpenAsk {
            id: id.to_string(),
            reason: *reason,
            at: *at,
        };
        Asks {
            open: HashMap::from([("a".into(), asks.iter().map(ask).collect())]),
            closed: HashMap::new(),
        }
    }

    fn closed(at: i64) -> Asks {
        Asks {
            closed: HashMap::from([("a".into(), at)]),
            ..Asks::default()
        }
    }

    /// Работающая сессия, о которой уже знает прошлый опрос.
    fn working() -> (Tracker, [Session; 1]) {
        let mut t = Tracker::new(Some(HashMap::new()));
        let busy = [s("a", Phase::Working)];
        t.update(&busy, &Asks::default(), 10, 10);
        (t, busy)
    }

    #[test]
    fn subagent_ask_waits_while_cli_says_busy() {
        let (mut t, busy) = working();
        let asks = open(&[("1", WaitReason::Permission, 15)]);
        // Карточка меняется сразу, не дожидаясь опроса.
        let card = &t.cards(&busy, &asks)[0];
        assert_eq!(
            (card.session.phase, card.group),
            (PERMISSION, Group::Waiting)
        );
        assert_eq!(card.since, Some(15));

        let changes = t.update(&busy, &asks, 20, 20);
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].session.phase, PERMISSION);
        assert_eq!(changes[0].ask.as_deref(), Some("1"));
        assert!(t.update(&busy, &asks, 30, 30).is_empty());

        // Запрос закрыт: снова то, что говорит опрос, и с прежним временем.
        assert!(t.update(&busy, &closed(35), 40, 40).is_empty());
        let card = &t.cards(&busy, &closed(35))[0];
        assert_eq!((card.group, card.since), (Group::Working, Some(10)));
    }

    #[test]
    fn oldest_of_two_asks_is_shown_and_each_notifies_once() {
        let (mut t, busy) = working();
        let both = open(&[
            ("1", WaitReason::Answer, 15),
            ("2", WaitReason::Permission, 16),
        ]);
        let ids: Vec<_> = t
            .update(&busy, &both, 20, 20)
            .into_iter()
            .map(|c| c.ask)
            .collect();
        assert_eq!(ids, [Some("1".into()), Some("2".into())]);
        let card = &t.cards(&busy, &both)[0];
        assert_eq!(card.session.phase, Phase::Waiting(WaitReason::Answer));
        assert_eq!(card.since, Some(15));

        let second = open(&[("2", WaitReason::Permission, 16)]);
        assert!(t.update(&busy, &second, 30, 30).is_empty());
        let card = &t.cards(&busy, &second)[0];
        assert_eq!((card.session.phase, card.since), (PERMISSION, Some(16)));
    }

    #[test]
    fn poll_catching_up_with_the_same_wait_is_silent() {
        let (mut t, busy) = working();
        let asks = open(&[("1", WaitReason::Permission, 15)]);
        t.update(&busy, &asks, 20, 20);
        let waiting = [s("a", PERMISSION)];
        assert!(t.update(&waiting, &asks, 30, 30).is_empty());
        assert_eq!(t.cards(&waiting, &asks)[0].since, Some(15));
        // Другая причина — другое ожидание.
        let dialog = [s("a", Phase::Waiting(WaitReason::Dialog))];
        assert_eq!(t.update(&dialog, &asks, 40, 40).len(), 1);
    }

    #[test]
    fn poll_started_before_the_answer_does_not_notify() {
        let (mut t, _) = working();
        let waiting = [s("a", PERMISSION)];
        assert!(t.update(&waiting, &closed(20), 19, 21).is_empty());
        assert!(t
            .update(&[s("a", Phase::Working)], &closed(20), 5000, 5000)
            .is_empty());
        // Сессия и правда ждёт, уже без запроса.
        t.update(&waiting, &closed(20), 21, 22);
        assert_eq!(t.update(&waiting, &closed(20), 9000, 9000).len(), 1);
    }

    #[test]
    fn ask_does_not_revive_finished_dead_or_missing_sessions() {
        let asks = open(&[("1", WaitReason::Permission, 15)]);
        let mut dead = s("a", Phase::Working);
        dead.alive = false;
        for over in [
            s("a", Phase::Done),
            s("a", Phase::Failed),
            s("a", Phase::Stopped),
            dead,
        ] {
            let (mut t, _) = working();
            let over = [over];
            let changes = t.update(&over, &asks, 20, 20);
            assert!(changes.iter().all(|c| c.ask.is_none()), "{changes:?}");
            assert_ne!(t.cards(&over, &asks)[0].group, Group::Waiting);
        }
        let (mut t, busy) = working();
        t.update(&busy, &asks, 20, 20);
        assert!(t.update(&[], &asks, 30, 30).is_empty());
        assert!(t.cards(&[], &asks).is_empty() && t.memory().is_empty());
    }
}
