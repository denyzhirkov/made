//! Принимает события агентов, держит запросы, пока человек не решит, и помнит,
//! что делает каждая сессия. Формат событий знают адаптеры.

use crate::strings::t;
use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::Read,
    net::{Ipv4Addr, TcpListener as StdListener},
    sync::{Arc, Condvar, Mutex, MutexGuard},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::oneshot;

use crate::{
    activity::{Activity, Event, EventKind, Live, Source},
    domain::{Asks, Kind, Session},
    error::Result,
    hook_settings::Endpoint,
    monitor::now_ms,
    steps,
};

/// Удержанных соединений всего и на сессию. Остальные решает терминал.
const MAX_HELD: usize = 64;
const MAX_HELD_BY_SESSION: usize = 16;
/// Новая сессия присылает события раньше, чем попадает в опрос.
const UNLISTED: i64 = 10_000;
fn gone() -> &'static str {
    t(
        "Здесь ответить уже нельзя: ответ дали в терминале или вопрос теперь там",
        "You can no longer answer here: it was answered in the terminal, or the question is there now",
    )
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Config {
    pub port: u16,
    pub token: String,
}

impl Config {
    pub fn generate() -> std::io::Result<Self> {
        let mut random = [0u8; 34];
        let mut source = File::open("/dev/urandom")?;
        // Ниже временных портов macOS, иначе порт займёт любое исходящее соединение.
        let port = loop {
            source.read_exact(&mut random)?;
            let port = 20_000 + u16::from_be_bytes([random[0], random[1]]) % 20_000;
            if StdListener::bind((Ipv4Addr::LOCALHOST, port)).is_ok() {
                break port;
            }
        };
        let token = random[2..].iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { port, token })
    }

    pub fn endpoint(&self, source: Source) -> Endpoint<'_> {
        Endpoint {
            port: self.port,
            token: &self.token,
            source,
        }
    }
}

/// Флаг «есть новое», которого можно дождаться.
#[derive(Default)]
pub struct Signal {
    raised: Mutex<bool>,
    wake: Condvar,
}

impl Signal {
    pub fn raise(&self) {
        *self.raised.lock().expect("поток монитора упал") = true;
        self.wake.notify_one();
    }

    #[cfg(test)]
    fn is_raised(&self) -> bool {
        *self.raised.lock().expect("поток монитора упал")
    }

    pub fn wait(&self, timeout: Duration) {
        let raised = self.raised.lock().expect("поток монитора упал");
        let (mut raised, _) = self
            .wake
            .wait_timeout_while(raised, timeout, |raised| !*raised)
            .expect("поток монитора упал");
        *raised = false;
    }
}

/// Что решил человек. Каждый адаптер переводит это в формат своего агента.
#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    Verdict {
        allow: bool,
        message: Option<String>,
    },
    /// В порядке вопросов, по одному на каждый.
    Answers(Vec<String>),
}

/// Передаёт решение агенту. `Ok` значит, что оно дошло. Вызывается без блокировки.
pub type Deliver = Box<dyn FnOnce(Decision) -> Result<()> + Send>;

struct Waiter {
    id: u64,
    session: String,
    deliver: Deliver,
    /// Держит соединение. Их число ограничено.
    connected: bool,
}

#[derive(Default)]
struct State {
    live: HashMap<String, Live>,
    /// Удержанные соединения по запросам. Копия события ждёт вместе с первым.
    waiters: HashMap<String, Vec<Waiter>>,
    /// Решения в пути: агент их ещё не подтвердил.
    sending: HashSet<String>,
    unsaved: HashSet<String>,
    next: u64,
    error: Option<String>,
}

impl State {
    fn asks(&self) -> Asks {
        let mut asks = Asks::default();
        for (id, live) in &self.live {
            let open: Vec<_> = live.waits().collect();
            if !open.is_empty() {
                asks.open.insert(id.clone(), open);
            }
            if let Some(at) = live.closed() {
                asks.closed.insert(id.clone(), at);
            }
        }
        asks
    }

    /// Считает соединения и записи, оставшиеся после обрыва или передачи терминалу.
    fn has_room(&self, session: &str) -> bool {
        let held = self.waiters.values().flatten().filter(|w| w.connected);
        let lost = self.live.iter().map(|(id, l)| (id, l.lost().len()));
        let (mut all, mut own) = (0, 0);
        for (id, n) in held.map(|w| (&w.session, 1)).chain(lost) {
            all += n;
            own += if id == session { n } else { 0 };
        }
        all < MAX_HELD && own < MAX_HELD_BY_SESSION
    }

    /// Отпускает соединения, чьи запросы закрылись: без решения они
    /// остаются за терминалом.
    fn release_closed(&mut self) {
        let live = &self.live;
        self.waiters
            .retain(|ask, _| live.values().any(|l| l.request(ask).is_some()));
    }
}

pub struct Hub {
    pub config: Config,
    state: Mutex<State>,
    pub changed: Signal,
}

impl Hub {
    pub fn new(config: Config, saved: HashMap<String, Activity>) -> Self {
        let live = saved.into_iter().map(|(id, a)| (id, Live::restore(a)));
        Self {
            config,
            state: Mutex::new(State {
                live: live.collect(),
                ..State::default()
            }),
            changed: Signal::default(),
        }
    }

    pub fn endpoint(&self, source: Source) -> Endpoint<'_> {
        self.config.endpoint(source)
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("сервер хуков упал")
    }

    pub fn error(&self) -> Option<String> {
        self.lock().error.clone()
    }

    pub fn set_error(&self, error: Option<String>) {
        self.lock().error = error;
        self.changed.raise();
    }

    /// Подробности и запросы за один момент, иначе окно увидит их вразнобой.
    pub fn view(&self, sessions: &[Session]) -> (HashMap<String, Activity>, Asks) {
        let state = self.lock();
        let known = sessions
            .iter()
            .filter_map(|s| state.live.get_key_value(&s.id));
        let activity = known
            .map(|(id, l)| (id.clone(), l.activity().clone()))
            .collect();
        (activity, state.asks())
    }

    pub fn asks(&self) -> Asks {
        self.lock().asks()
    }

    pub fn is_waiting(&self, ask: &str) -> bool {
        let state = self.lock();
        let found = state.live.values().any(|l| l.waits().any(|w| w.id == ask));
        found
    }

    /// Запросы субагентов старше `limit` мс из терминальных сессий возвращает в терминал. У фоновых
    /// терминала никто не видит, там запрос ждёт дальше. Незнакомая сессия
    /// считается терминальной.
    pub fn hand_over(&self, sessions: &[Session], limit: i64, now: i64) {
        let mut guard = self.lock();
        let state = &mut *guard;
        let mut changed = false;
        for (id, live) in &mut state.live {
            let mut listed = sessions.iter().filter(|s| s.id == *id);
            if !listed.any(|s| s.kind == Kind::Background) && live.hand_over(limit, now) {
                state.unsaved.insert(id.clone());
                changed = true;
            }
        }
        state.release_closed();
        drop(guard);
        if changed {
            self.changed.raise();
        }
    }

    /// `Some`, если агент должен дождаться решения человека.
    pub fn receive(self: &Arc<Self>, event: Event) -> Option<Held> {
        let (reply, answer) = oneshot::channel();
        let deliver = move |decision| reply.send(decision).map_err(|_| gone().into());
        let (ask, id) = self.take(event, Box::new(deliver), true)?;
        Some(Held {
            hub: self.clone(),
            ask,
            id,
            answer,
        })
    }

    /// Запрос, о судьбе которого агент сообщает сам: до `withdraw` или решения он открыт.
    /// Без `deliver` ответить можно только в терминале. Возвращает номер запроса.
    pub fn request(&self, event: Event, deliver: Option<Deliver>) -> Option<String> {
        let here = deliver.is_some();
        let deliver = deliver.unwrap_or(Box::new(|_| Err(gone().into())));
        let (ask, id) = self.take(event, deliver, false)?;
        if !here {
            self.left(&ask, id);
        }
        Some(ask)
    }

    /// Запрос закрыт не отсюда: ответили в другом месте или он больше не нужен.
    pub fn withdraw(&self, ask: &str) {
        let mut guard = self.lock();
        let state = &mut *guard;
        state.waiters.remove(ask);
        for (id, live) in &mut state.live {
            if live.waits().any(|w| w.id == ask) {
                live.decided(ask, false, now_ms());
                state.unsaved.insert(id.clone());
            }
        }
        drop(guard);
        self.changed.raise();
    }

    fn take(&self, event: Event, deliver: Deliver, connected: bool) -> Option<(String, u64)> {
        let now = now_ms();
        let mut state = self.lock();
        state.next += 1;
        let number = state.next;
        let session = event.session.clone();
        let holds = connected && matches!(event.kind, EventKind::Permission { .. });
        if holds && !state.has_room(&session) {
            return None;
        }
        let live = state
            .live
            .entry(session.clone())
            .or_insert_with(|| Live::new(&event.cwd));
        let ask = live.apply(event, &format!("{now}-{number}"), now);
        state.unsaved.insert(session.clone());
        state.release_closed();
        if let Some(ask) = &ask {
            let waiter = Waiter {
                id: number,
                session,
                deliver,
                connected,
            };
            state.waiters.entry(ask.clone()).or_default().push(waiter);
        }
        drop(state);
        self.changed.raise();
        ask.map(|ask| (ask, number))
    }

    /// Сверка со свежим списком сессий. Опрос начался в `polled_at`.
    pub fn sync(&self, sessions: &[Session], polled_at: i64) {
        self.reconcile(sessions, |_| true, polled_at);
    }

    /// Ответили не все агенты: сессии вне списка не трогаем, кроме `gone`, о которых
    /// точно известно, что их больше нет.
    pub fn sync_partial(&self, sessions: &[Session], gone: &HashSet<String>, polled_at: i64) {
        self.reconcile(sessions, |id| gone.contains(id), polled_at);
    }

    fn reconcile(&self, sessions: &[Session], absent: impl Fn(&str) -> bool, polled_at: i64) {
        let mut guard = self.lock();
        let state = &mut *guard;
        let listed: HashMap<_, _> = sessions.iter().map(|s| (s.id.as_str(), s)).collect();
        let mut changed = false;
        state.live.retain(|id, live| {
            let (touched, keep) = match listed.get(id.as_str()) {
                Some(s) => (live.sync(s.phase, &s.project_path, polled_at), true),
                None if !absent(id) => (false, true),
                None => {
                    let gone = live.last() + UNLISTED < polled_at;
                    (gone, !gone)
                }
            };
            if touched {
                state.unsaved.insert(id.clone());
                changed = true;
            }
            keep
        });
        state.release_closed();
        drop(guard);
        if changed {
            self.changed.raise();
        }
    }

    /// Успех значит, что решение ушло агенту. Если на запрос главного агента или
    /// субагента на переднем плане только что ответили в терминале, а опрос этого ещё не
    /// заметил, агент такое решение молча отбросит: узнать об этом нечем.
    pub fn decide(&self, ask: &str, allow: bool, message: Option<&str>) -> Result<()> {
        self.reply(ask, allow, |tool, _| {
            if allow && tool == steps::QUESTION_TOOL {
                return Err("Это вопрос, на него нужен ответ".into());
            }
            Ok(Decision::Verdict {
                allow,
                message: message.map(Into::into),
            })
        })
    }

    pub fn answer(&self, ask: &str, answers: &[String]) -> Result<()> {
        self.reply(ask, true, |tool, input| {
            if tool != steps::QUESTION_TOOL {
                return Err("Это запрос разрешения, а не вопрос".into());
            }
            let asked = steps::questions(input).len();
            if asked != answers.len() || answers.iter().any(|a| a.trim().is_empty()) {
                return Err(t(
                    "Нужен ответ на каждый вопрос",
                    "Every question needs an answer",
                )
                .into());
            }
            Ok(Decision::Answers(answers.to_vec()))
        })
    }

    fn reply(
        &self,
        ask: &str,
        allowed: bool,
        decision: impl FnOnce(&str, &Value) -> Result<Decision>,
    ) -> Result<()> {
        let mut state = self.lock();
        if state.sending.contains(ask) {
            return Err(t("Ответ уже отправляется", "The answer is already on its way").into());
        }
        let found = state
            .live
            .iter_mut()
            .find(|(_, live)| live.request(ask).is_some());
        let (session, live) = found.ok_or_else(gone)?;
        let (tool, input) = live.request(ask).ok_or_else(gone)?;
        let decision = decision(tool, input)?;
        let session = session.clone();
        let waiters = state.waiters.remove(ask).unwrap_or_default();
        state.sending.insert(ask.into());
        // Агент может подтверждать решение событием, а событиям нужна эта же блокировка.
        drop(state);
        let mut result = Err(gone().into());
        for w in waiters {
            let sent = (w.deliver)(decision.clone());
            result = result.or(sent);
        }
        let mut state = self.lock();
        state.sending.remove(ask);
        if let Some(live) = state.live.get_mut(&session) {
            if result.is_ok() {
                live.decided(ask, allowed, now_ms());
            } else {
                live.disconnected(ask, now_ms());
            }
        }
        state.unsaved.insert(session);
        drop(state);
        self.changed.raise();
        result
    }

    /// Соединение закрылось само: вышло время, сессия завершилась или ответ ушёл.
    fn left(&self, ask: &str, id: u64) {
        let mut state = self.lock();
        if state.sending.contains(ask) {
            return;
        }
        if let Some(waiters) = state.waiters.get_mut(ask) {
            waiters.retain(|w| w.id != id);
            if !waiters.is_empty() {
                return;
            }
            state.waiters.remove(ask);
        }
        for live in state.live.values_mut() {
            live.disconnected(ask, now_ms());
        }
        drop(state);
        self.changed.raise();
    }

    /// Изменения с прошлого вызова. `None` — сессии больше нет.
    pub fn take_unsaved(&self) -> Vec<(String, Option<Activity>)> {
        let mut state = self.lock();
        let ids = std::mem::take(&mut state.unsaved);
        ids.into_iter()
            .map(|id| {
                let saved = state.live.get(&id).map(Live::saved);
                (id, saved)
            })
            .collect()
    }

    /// Сохранить не удалось: повторим со следующим разом.
    pub fn put_back(&self, changes: Vec<(String, Option<Activity>)>) {
        let ids = changes.into_iter().map(|(id, _)| id);
        self.lock().unsaved.extend(ids);
    }

    /// Перед выходом: удержанные запросы отпускаем без решения, и оно
    /// остаётся за терминалом.
    pub fn release_all(&self) {
        self.lock().waiters.clear();
    }
}

/// Удержанный запрос. Если соединение оборвётся, `Drop` снимет его с учёта.
pub struct Held {
    hub: Arc<Hub>,
    ask: String,
    id: u64,
    answer: oneshot::Receiver<Decision>,
}

impl Held {
    /// `None`: запрос отпущен без решения, спросить должен сам агент.
    pub async fn wait(mut self) -> Option<Decision> {
        (&mut self.answer).await.ok()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.hub.left(&self.ask, self.id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{Phase, Provider},
        hook_server::{serve, MAX_BODY},
    };
    use std::{io::Write, net::TcpStream, thread, time::Instant};

    const HAND_OVER: i64 = 180_000;

    fn hub() -> Arc<Hub> {
        let hub = Arc::new(Hub::new(Config::generate().unwrap(), HashMap::new()));
        tauri::async_runtime::spawn(serve(hub.clone()));
        until(|| TcpStream::connect((Ipv4Addr::LOCALHOST, hub.config.port)).is_ok());
        hub
    }

    fn until(ready: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !ready() {
            assert!(Instant::now() < deadline, "не дождались");
            thread::sleep(Duration::from_millis(5));
        }
    }

    fn send(hub: &Hub, token: &str, body: &str) -> TcpStream {
        send_from(Source::Session, hub, token, body)
    }

    fn send_from(source: Source, hub: &Hub, token: &str, body: &str) -> TcpStream {
        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, hub.config.port)).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        write!(
            c,
            "POST {} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
            source.path(),
            body.len()
        )
        .unwrap();
        c
    }

    /// Код и тело ответа.
    fn read(mut c: TcpStream) -> (u16, String) {
        let mut text = String::new();
        c.read_to_string(&mut text).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        (head[9..12].parse().unwrap(), body.into())
    }

    fn fixture(name: &str) -> String {
        let all: Value = serde_json::from_str(include_str!("../fixtures/hooks.json")).unwrap();
        all[name].to_string()
    }

    fn asks(hub: &Hub) -> Vec<String> {
        let state = hub.lock();
        let all = state.live.values().flat_map(|l| &l.activity().asks);
        all.map(|a| a.id().to_string()).collect()
    }

    fn held(hub: &Hub, name: &str) -> (TcpStream, String) {
        let c = send(hub, &hub.config.token, &fixture(name));
        until(|| asks(hub).len() == 1);
        (c, asks(hub).remove(0))
    }

    #[test]
    fn only_the_right_token_gets_in() {
        let hub = hub();
        let body = fixture("UserPromptSubmit");
        for wrong in ["", "x", &hub.config.token[1..], &"0".repeat(64)] {
            // Тело сервер не читает, и с ним отказ мог бы потеряться в обрыве.
            assert_eq!(read(send(&hub, wrong, "")).0, 401);
        }
        assert!(hub.lock().live.is_empty());
        assert_eq!(read(send(&hub, &hub.config.token, &body)), (200, "".into()));
        assert_eq!(read(send(&hub, &hub.config.token, "{}")), (200, "".into()));
        assert_eq!(hub.lock().live.len(), 1);

        let mut c = TcpStream::connect((Ipv4Addr::LOCALHOST, hub.config.port)).unwrap();
        write!(
            c,
            "POST {} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Length: {}\r\n\r\n",
            Source::User.path(),
            hub.config.token,
            MAX_BODY + 1
        )
        .unwrap();
        assert_eq!(read(c).0, 413);
    }

    #[test]
    fn decision_reaches_every_copy_of_the_request() {
        let hub = hub();
        read(send(&hub, &hub.config.token, &fixture("PreToolUse")));
        let (first, ask) = held(&hub, "PermissionRequest:Bash");
        let body = fixture("PermissionRequest:Bash");
        let copy = send_from(Source::User, &hub, &hub.config.token, &body);
        until(|| hub.lock().waiters[&ask].len() == 2);
        assert!(hub.answer(&ask, &["x".into()]).is_err());
        hub.decide(&ask, false, Some("нет")).unwrap();
        for c in [first, copy] {
            let (code, body) = read(c);
            assert_eq!(code, 200);
            assert!(body.contains(r#""behavior":"deny""#) && body.contains("нет"));
        }
        assert!(hub.decide(&ask, true, None).is_err());
        assert!(asks(&hub).is_empty() && hub.lock().waiters.is_empty());
    }

    #[test]
    fn question_needs_an_answer() {
        let hub = hub();
        let (c, ask) = held(&hub, "PermissionRequest:AskUserQuestion");
        assert!(hub.decide(&ask, true, None).is_err());
        for wrong in [&[][..], &[" ".into()], &["Red".into(), "Blue".into()]] {
            assert!(hub.answer(&ask, wrong).is_err());
        }
        hub.answer(&ask, &["Red".into()]).unwrap();
        let body: Value = serde_json::from_str(&read(c).1).unwrap();
        let input = &body["hookSpecificOutput"]["decision"]["updatedInput"];
        assert_eq!(input["answers"]["Red or blue?"], "Red");
        assert_eq!(input["questions"][0]["header"], "Color");
    }

    #[test]
    fn without_a_decision_the_reply_is_empty() {
        let hub = hub();
        // Сессия завершилась.
        let (c, _) = held(&hub, "PermissionRequest:Bash");
        let end = fixture("SessionEnd").replace("00000006-", "00000001-");
        read(send(&hub, &hub.config.token, &end));
        assert_eq!(read(c), (200, "".into()));
        // MADE закрывается.
        let (c, _) = held(&hub, "PermissionRequest:Bash");
        hub.release_all();
        assert_eq!(read(c), (200, "".into()));
        until(|| asks(&hub).is_empty());
        // Сессии нет в списке.
        let (c, _) = held(&hub, "PermissionRequest:Bash");
        hub.sync(&[], now_ms() + UNLISTED + 1000);
        assert_eq!(read(c), (200, "".into()));
        let unsaved = hub.take_unsaved();
        assert!(matches!(&unsaved[..], [(_, None)]), "{unsaved:?}");
    }

    #[test]
    fn dropped_connection_leaves_nothing_behind() {
        let hub = hub();
        let (c, ask) = held(&hub, "PermissionRequest:Bash");
        drop(c);
        until(|| asks(&hub).is_empty());
        assert!(hub.lock().waiters.is_empty());
        assert!(hub.decide(&ask, true, None).is_err());
    }

    #[test]
    fn busy_port_is_reported_and_not_replaced() {
        let config = Config::generate().unwrap();
        let other = StdListener::bind((Ipv4Addr::LOCALHOST, config.port)).unwrap();
        let hub = Arc::new(Hub::new(config, HashMap::new()));
        tauri::async_runtime::spawn(serve(hub.clone()));
        until(|| hub.error().is_some());
        assert!(hub.error().unwrap().contains(&hub.config.port.to_string()));
        drop(other);
    }

    #[test]
    fn too_many_or_too_big_requests_go_to_the_terminal() {
        let hub = hub();
        let body = fixture("PermissionRequest:Bash");
        let big = body.replace("touch perm-test.txt", &"x".repeat(200_000));
        assert_eq!(read(send(&hub, &hub.config.token, &big)), (200, "".into()));
        assert!(asks(&hub).is_empty());
        let count = || hub.lock().waiters.values().map(Vec::len).sum::<usize>();
        let mut held = vec![];
        for i in 0..16 {
            held.push(send(
                &hub,
                &hub.config.token,
                &body.replace("perm-test", &i.to_string()),
            ));
        }
        until(|| count() == 16);
        assert_eq!(read(send(&hub, &hub.config.token, &body)), (200, "".into()));
        for i in 100..148 {
            let other = body.replace("00000001-0000", &format!("0000{i:04}-0000"));
            held.push(send(&hub, &hub.config.token, &other));
        }
        until(|| count() == 64);
        let other = body.replace("00000001-0000", "99999999-0000");
        assert_eq!(
            read(send(&hub, &hub.config.token, &other)),
            (200, "".into())
        );
        assert_eq!(count(), 64);
    }

    fn session(kind: Kind) -> Session {
        let id = "00000001-0000-4000-8000-000000000001";
        Session {
            id: id.into(),
            provider: Provider::Claude,
            short_id: None,
            project: "demo".into(),
            project_path: "/p".into(),
            cwd: "/p".into(),
            name: "demo".into(),
            kind,
            alive: true,
            started_at: Some(1),
            phase: Phase::Working,
        }
    }

    fn held_by_subagent(hub: &Hub) -> (TcpStream, String) {
        let mut body: Value = serde_json::from_str(&fixture("PermissionRequest:Bash")).unwrap();
        body["agent_id"] = "x".into();
        body["agent_type"] = "Explore".into();
        let c = send(hub, &hub.config.token, &body.to_string());
        until(|| asks(hub).len() == 1);
        (c, asks(hub).remove(0))
    }

    #[test]
    fn terminal_gets_the_subagent_ask_after_the_limit() {
        let hub = hub();
        for sessions in [vec![session(Kind::Interactive)], vec![]] {
            let (c, ask) = held_by_subagent(&hub);
            hub.hand_over(&sessions, HAND_OVER, now_ms() + HAND_OVER - 1000);
            assert_eq!(asks(&hub).len(), 1);
            hub.hand_over(&sessions, HAND_OVER, now_ms() + HAND_OVER);
            assert_eq!(read(c), (200, "".into()));
            assert!(hub.decide(&ask, true, None).is_err());
            assert!(asks(&hub).is_empty() && hub.is_waiting(&ask));
            assert!(hub.lock().waiters.is_empty());
        }
    }

    #[test]
    fn background_session_keeps_the_subagent_ask() {
        let hub = hub();
        let (c, ask) = held_by_subagent(&hub);
        hub.hand_over(
            &[session(Kind::Background)],
            HAND_OVER,
            now_ms() + 100 * HAND_OVER,
        );
        hub.decide(&ask, true, None).unwrap();
        assert!(read(c).1.contains("allow"));
    }

    #[test]
    fn decision_racing_the_hand_over_is_delivered_or_refused() {
        let hub = hub();
        for _ in 0..50 {
            let (c, ask) = held_by_subagent(&hub);
            let other = hub.clone();
            let late = thread::spawn(move || other.hand_over(&[], HAND_OVER, now_ms() + HAND_OVER));
            let decided = hub.decide(&ask, true, None);
            late.join().unwrap();
            assert_eq!(decided.is_ok(), read(c).1.contains("allow"));
            assert!(asks(&hub).is_empty());
        }
    }

    #[test]
    fn handed_over_ask_keeps_the_card_waiting_without_a_second_call() {
        use crate::domain::{Group, Tracker};
        let hub = hub();
        let (_c, _) = held_by_subagent(&hub);
        let sessions = [session(Kind::Interactive)];
        let mut tracker = Tracker::new(Some(HashMap::new()));
        let now = now_ms();
        let calls = |tracker: &mut Tracker, sessions: &[Session], at| {
            let changes = tracker.update(sessions, &hub.asks(), at, at);
            changes
                .iter()
                .filter(|c| matches!(c.session.phase, Phase::Waiting(_)))
                .count()
        };
        assert_eq!(calls(&mut tracker, &sessions, now), 1);
        let since = tracker.cards(&sessions, &hub.asks())[0].since;
        hub.hand_over(&sessions, HAND_OVER, now + 2 * HAND_OVER);
        assert!(asks(&hub).is_empty());
        for at in [2, 3] {
            hub.sync(&sessions, now + at * HAND_OVER);
            assert_eq!(calls(&mut tracker, &sessions, now + at * HAND_OVER), 0);
            let card = &tracker.cards(&sessions, &hub.asks())[0];
            assert_eq!((card.group, card.since), (Group::Waiting, since));
        }
        // Диалог появился, и опрос тоже это увидел.
        let mut waiting = session(Kind::Interactive);
        waiting.phase = Phase::Waiting(crate::domain::WaitReason::Permission);
        assert_eq!(calls(&mut tracker, &[waiting], now + 4 * HAND_OVER), 0);
    }

    #[test]
    fn new_settings_apply_to_a_held_request_and_survive_a_restart() {
        use crate::{monitor::Monitor, store::Store};
        use serde_json::json;
        let path = std::env::temp_dir().join(format!("made-settings-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let hub = hub();
        let open = || Monitor::new(Store::open(&path).unwrap(), hub.clone(), vec![]).unwrap();
        let monitor = open();
        let minutes = |m: &Monitor| {
            json!(m.snapshot())["settings"]["handoverMinutes"]
                .as_i64()
                .unwrap()
        };
        assert_eq!(minutes(&monitor), 3);

        let (c, ask) = held_by_subagent(&hub);
        let later = now_ms() + 2 * 60_000;
        let set = |handover_minutes: i64, now| {
            let change = json!({ "handoverMinutes": handover_minutes });
            monitor.change_settings(&change, now).unwrap();
        };
        set(10, later);
        assert_eq!(asks(&hub).len(), 1);
        hub.changed.wait(Duration::ZERO);
        set(1, later);
        assert_eq!(read(c), (200, "".into()));
        // Окно получит снимок сразу, а отпущенный запрос назад не вернётся.
        assert!(hub.changed.is_raised());
        set(60, later);
        assert!(asks(&hub).is_empty() && hub.is_waiting(&ask));

        assert!(monitor
            .set_settings(&json!({ "handoverMinutes": 61 }), false)
            .is_err());
        assert_eq!(minutes(&monitor), 60);
        drop(monitor);
        assert_eq!(minutes(&open()), 60);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn records_left_after_disconnects_are_limited_too() {
        let hub = hub();
        let body = fixture("PermissionRequest:Bash");
        let records = || -> usize { hub.lock().live.values().map(|l| l.waits().count()).sum() };
        for i in 0..2 * MAX_HELD_BY_SESSION {
            let c = send(
                &hub,
                &hub.config.token,
                &body.replace("perm-test", &i.to_string()),
            );
            if i < MAX_HELD_BY_SESSION {
                until(|| records() == i + 1);
                drop(c);
                until(|| asks(&hub).is_empty());
            } else {
                assert_eq!(read(c), (200, "".into()));
            }
        }
        assert_eq!(records(), MAX_HELD_BY_SESSION);
    }

    fn event(session: usize, n: usize) -> Event {
        Event {
            session: format!("s{session}"),
            cwd: "/p".into(),
            agent: None,
            bypass: None,
            source: Source::Server,
            kind: EventKind::Permission {
                tool: "Bash".into(),
                input: serde_json::json!({ "command": format!("rm {n}") }),
            },
        }
    }

    fn quiet() -> Hub {
        Hub::new(Config::generate().unwrap(), HashMap::new())
    }

    #[test]
    fn decision_is_sent_once_and_closes_the_ask_only_when_confirmed() {
        let hub = quiet();
        for confirmed in [false, true] {
            let (tx, rx) = std::sync::mpsc::channel();
            let (go, wait) = std::sync::mpsc::channel::<()>();
            let deliver = move |decision| {
                tx.send(decision).unwrap();
                wait.recv().unwrap();
                match confirmed {
                    true => Ok(()),
                    false => Err("связь оборвалась".into()),
                }
            };
            let n = confirmed.into();
            let ask = hub.request(event(n, 0), Some(Box::new(deliver))).unwrap();
            thread::scope(|s| {
                let first = s.spawn(|| hub.decide(&ask, true, None));
                assert!(matches!(
                    rx.recv().unwrap(),
                    Decision::Verdict { allow: true, .. }
                ));
                // Пока ответ в пути, второго не будет, но запрос ещё виден.
                assert!(hub.decide(&ask, false, None).is_err());
                assert!(hub.is_waiting(&ask));
                go.send(()).unwrap();
                assert_eq!(first.join().unwrap().is_ok(), confirmed);
            });
            assert_eq!(hub.is_waiting(&ask), !confirmed);
        }
    }

    #[test]
    fn withdrawn_ask_disappears_even_while_a_decision_is_on_its_way() {
        let hub = Arc::new(quiet());
        let ask = hub
            .request(event(0, 0), Some(Box::new(|_| Ok(()))))
            .unwrap();
        hub.withdraw(&ask);
        assert!(!hub.is_waiting(&ask) && hub.decide(&ask, true, None).is_err());

        let (own, id) = (hub.clone(), Arc::new(Mutex::new(String::new())));
        let known = id.clone();
        let deliver = move |_| {
            own.withdraw(&known.lock().unwrap());
            Err(gone().into())
        };
        let ask = hub.request(event(0, 1), Some(Box::new(deliver))).unwrap();
        id.lock().unwrap().clone_from(&ask);
        assert!(hub.decide(&ask, true, None).is_err());
        assert!(!hub.is_waiting(&ask));
    }

    #[test]
    fn asks_without_a_connection_are_not_limited() {
        let hub = quiet();
        for n in 0..=MAX_HELD {
            // Ответить на такой можно только в терминале, но он виден.
            let ask = hub.request(event(0, n), None).unwrap();
            assert!(hub.is_waiting(&ask) && hub.decide(&ask, true, None).is_err());
        }
        assert_eq!(hub.asks().open["s0"].len(), MAX_HELD + 1);
        assert!(hub.lock().has_room("s0"));
    }

    #[test]
    fn decide_after_an_answer_in_the_terminal_is_an_error() {
        let hub = hub();
        let (c, ask) = held_by_subagent(&hub);
        let mut now = session(Kind::Interactive);
        now.phase = Phase::Waiting(crate::domain::WaitReason::Permission);
        hub.sync(&[now], now_ms() + 1000);
        hub.sync(&[session(Kind::Interactive)], now_ms() + 2000);
        assert!(hub.decide(&ask, true, None).is_err());
        assert_eq!(read(c), (200, "".into()));
    }
}
