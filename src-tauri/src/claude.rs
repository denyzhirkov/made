//! Единственное место, которое знает о Claude Code: где лежит бинарник,
//! как его вызвать и как выглядит его JSON.

use crate::strings::{say, t};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use serde::Deserialize;

use crate::{
    domain::{project_name, project_path, Kind, Phase, Provider, Session, WaitReason},
    driver::Driver,
    error::{Code, Error, Result},
    shell_env,
    terminal::{run_until, Outcome, Program},
};

const TIMEOUT: Duration = Duration::from_secs(10);
/// Первый запуск поднимает фоновую службу Claude Code и занимает больше времени.
const START_TIMEOUT: Duration = Duration::from_secs(30);
const REPLY_TIMEOUT: Duration = Duration::from_secs(10);
/// Занятая сессия ничем не показывает, что приняла текст. Обычно хватает 0,4 с.
const BUSY_SETTLE: Duration = Duration::from_secs(4);
/// Сразу после `stop` сессия ещё числится запущенной, и продолжение создаёт копию.
const STOP_SETTLE: Duration = Duration::from_millis(1500);

pub struct Claude {
    /// Путь, который указал человек.
    path: Mutex<Option<PathBuf>>,
    /// Файл с хуками для сессий, которые запускает MADE.
    hooks_file: PathBuf,
}

impl Claude {
    pub fn new(path: Option<PathBuf>, hooks_file: PathBuf) -> Self {
        Self {
            path: Mutex::new(path),
            hooks_file,
        }
    }

    fn path(&self) -> Result<PathBuf> {
        self.binary().ok_or_else(|| {
            t(
                "Claude Code не найден. Укажи путь к нему в настройках.",
                "Claude Code not found. Set its path in settings.",
            )
            .into()
        })
    }
}

impl Driver for Claude {
    fn provider(&self) -> Provider {
        Provider::Claude
    }

    fn binary(&self) -> Option<PathBuf> {
        let saved = self.path.lock().expect("поток монитора упал").clone();
        saved.or_else(find_binary)
    }

    fn set_binary(&self, path: Option<&Path>) -> Result<()> {
        if let Some(path) = path {
            check_binary(path)?;
        }
        *self.path.lock().expect("поток монитора упал") = path.map(Into::into);
        Ok(())
    }

    fn list(&self) -> Result<Vec<Session>> {
        list_sessions(&self.path()?)
    }

    fn start(&self, project: &Path, prompt: &str) -> Result<String> {
        start(&self.path()?, project, prompt, &self.hooks_file)
    }

    fn reply(&self, session: &Session, text: &str) -> Result<()> {
        reply(&self.path()?, session, text)
    }

    fn stop(&self, short_id: &str) -> Result<()> {
        stop(&self.path()?, short_id)
    }

    fn attach(&self, short_id: &str) -> Result<Program> {
        Ok(Program {
            bin: self.path()?,
            args: attach_args(short_id),
            cwd: shell_env::home(),
        })
    }

    fn trust(&self, project: &Path) -> Result<Program> {
        Ok(Program {
            bin: self.path()?,
            args: vec![],
            cwd: project.into(),
        })
    }
}

/// Все поля, кроме идентификатора, необязательны: формат в research preview.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSession {
    session_id: Option<String>,
    id: Option<String>,
    cwd: Option<String>,
    kind: Option<String>,
    started_at: Option<i64>,
    name: Option<String>,
    pid: Option<u32>,
    status: Option<String>,
    state: Option<String>,
    waiting_for: Option<String>,
}

fn list_sessions(claude: &Path) -> Result<Vec<Session>> {
    parse_sessions(&run(claude, &["agents", "--json", "--all"], None, TIMEOUT)?)
}

fn check_binary(claude: &Path) -> Result<()> {
    let version = run(claude, &["--version"], None, TIMEOUT)?;
    if version.contains("Claude Code") {
        Ok(())
    } else {
        Err(say!(
            "{} не похож на Claude Code",
            "{} doesn't look like Claude Code",
            claude.display()
        )
        .into())
    }
}

fn find_binary() -> Option<PathBuf> {
    shell_env::find("claude", Some(".claude/local"))
}

/// Запускает фоновую сессию и возвращает её короткий идентификатор.
/// Настройки из `settings` сессия помнит сама: при ответе и продолжении
/// передавать их снова нельзя, иначе появится копия.
fn start(claude: &Path, project: &Path, prompt: &str, settings: &Path) -> Result<String> {
    let settings = settings.to_string_lossy();
    let out = run(
        claude,
        &["--bg", "--settings", &settings, "--", prompt],
        Some(project),
        START_TIMEOUT,
    )?;
    started_id(&out).ok_or_else(|| {
        t(
            "Claude Code не сообщил идентификатор сессии",
            "Claude Code didn't report a session id",
        )
        .into()
    })
}

fn stop(claude: &Path, short_id: &str) -> Result<()> {
    run(claude, &["stop", short_id], None, TIMEOUT)?;
    thread::sleep(STOP_SETTLE);
    Ok(())
}

/// Отправляет текст фоновой сессии как её следующий ход.
fn reply(claude: &Path, session: &Session, text: &str) -> Result<()> {
    if session.kind == Kind::Interactive {
        // `--resume` открыл бы вторую копию разговора.
        return Err(t(
            "Эта сессия открыта в твоём терминале, ответь там",
            "This session is open in your terminal, reply there",
        )
        .into());
    }
    let cwd = Path::new(&session.cwd);
    if !session.alive {
        let args = ["--bg", "--resume", &session.id, "--", text];
        let id = started_id(&run(claude, &args, Some(cwd), START_TIMEOUT)?);
        if id != session.short_id {
            let copy = id.unwrap_or_default();
            return Err(say!(
                "Claude Code отправил текст в копию сессии: {copy}",
                "Claude Code sent the text to a copy of the session: {copy}"
            )
            .into());
        }
        return Ok(());
    }
    if matches!(session.phase, Phase::Waiting(r) if r != WaitReason::Unspecified) {
        return Err(t(
            "Сессия ждёт решения, ответь в её терминале",
            "The session is waiting for a decision, answer in its terminal",
        )
        .into());
    }
    // Живой сессии команда отдаёт текст, только если запущена в терминале,
    // и сразу открывает просмотр. Он не нужен, поэтому закрываем.
    let program = Program {
        bin: claude.into(),
        args: ["--resume", &session.id, "--", text]
            .map(String::from)
            .into(),
        cwd: cwd.into(),
    };
    // Доставку подтверждает сама сессия: из покоя она переходит к работе.
    let was_working = session.phase == Phase::Working;
    let started_working = || {
        list_sessions(claude).is_ok_and(|all| {
            all.iter()
                .any(|s| s.id == session.id && s.phase == Phase::Working)
        })
    };
    let outcome = run_until(&program, REPLY_TIMEOUT, |since_output| {
        if was_working {
            since_output > BUSY_SETTLE
        } else {
            started_working()
        }
    })?;
    match outcome {
        Outcome::Done | Outcome::Exited(true, _) => Ok(()),
        Outcome::Exited(false, message) => Err(failure(&message)),
        Outcome::TimedOut => Err(
            t("Не вижу, что сессия приняла текст. Проверь в терминале, прежде чем повторять", "Can't confirm that the session received the text. Check the terminal before sending it again").into(),
        ),
    }
}

fn attach_args(short_id: &str) -> Vec<String> {
    vec!["attach".into(), short_id.into()]
}

fn started_id(out: &str) -> Option<String> {
    let id: String = out
        .split("backgrounded · ")
        .nth(1)?
        .chars()
        .take_while(char::is_ascii_hexdigit)
        .collect();
    (!id.is_empty()).then_some(id)
}

fn failure(stderr: &str) -> Error {
    if stderr.contains("Workspace not trusted") {
        return Error {
            code: Code::Untrusted,
            message: t(
                "Claude Code ещё не доверяет этой папке",
                "Claude Code doesn't trust this folder yet",
            )
            .into(),
        };
    }
    if stderr.contains("no saved transcript") {
        return Error {
            code: Code::NoTranscript,
            message: t(
                "Сессию остановили до первого ответа, продолжить её нельзя",
                "The session was stopped before its first reply and can't be continued",
            )
            .into(),
        };
    }
    say!(
        "Claude Code завершился с ошибкой: {}",
        "Claude Code failed: {}",
        stderr.trim()
    )
    .into()
}

fn run(claude: &Path, args: &[&str], cwd: Option<&Path>, timeout: Duration) -> Result<String> {
    let mut command = Command::new(claude);
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    let mut child = command
        .args(args)
        .env_clear()
        .envs(shell_env::vars())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| {
            say!(
                "Не удалось запустить {}: {e}",
                "Couldn't start {}: {e}",
                claude.display()
            )
        })?;

    // Читаем в потоках: иначе большой вывод заполнит pipe и процесс зависнет.
    let stdout = read_all(child.stdout.take());
    let stderr = read_all(child.stderr.take());

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break status,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(t(
                    "Claude Code не ответил вовремя",
                    "Claude Code didn't respond in time",
                )
                .into());
            }
            None => thread::sleep(Duration::from_millis(10)),
        }
    };
    if !status.success() {
        return Err(failure(&stderr.join().unwrap_or_default()));
    }
    Ok(stdout.join().unwrap_or_default())
}

fn read_all(pipe: Option<impl Read + Send + 'static>) -> thread::JoinHandle<String> {
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

fn parse_sessions(json: &str) -> Result<Vec<Session>> {
    let raw: Vec<RawSession> = serde_json::from_str(json).map_err(|e| {
        say!(
            "Неизвестный формат ответа Claude Code: {e}",
            "Unknown response format from Claude Code: {e}"
        )
    })?;
    Ok(raw.into_iter().filter_map(to_session).collect())
}

fn to_session(raw: RawSession) -> Option<Session> {
    let phase = phase(&raw);
    let cwd = raw.cwd.unwrap_or_default();
    let project_path = project_path(&cwd).to_string();
    Some(Session {
        id: raw.session_id.or_else(|| raw.id.clone())?,
        provider: Provider::Claude,
        short_id: raw.id,
        project: project_name(&project_path).into(),
        project_path,
        cwd,
        name: raw.name.unwrap_or_default(),
        kind: match raw.kind.as_deref() {
            Some("background") => Kind::Background,
            // Незнакомой сессии не пишем и считаем, что её терминал кто-то видит.
            _ => Kind::Interactive,
        },
        alive: raw.pid.is_some(),
        started_at: raw.started_at,
        phase,
    })
}

/// `status` живого процесса точнее, чем `state` задачи, поэтому важнее.
fn phase(raw: &RawSession) -> Phase {
    match (raw.status.as_deref(), raw.state.as_deref()) {
        (Some("waiting"), _) => Phase::Waiting(wait_reason(raw.waiting_for.as_deref())),
        (Some("busy"), _) => Phase::Working,
        (_, Some("blocked")) => Phase::Waiting(wait_reason(raw.waiting_for.as_deref())),
        (_, Some("working")) => Phase::Working,
        (_, Some("done")) => Phase::Done,
        (_, Some("failed")) => Phase::Failed,
        (_, Some("stopped")) => Phase::Stopped,
        (Some("idle"), None) => Phase::Idle,
        _ => Phase::Unknown,
    }
}

fn wait_reason(waiting_for: Option<&str>) -> WaitReason {
    match waiting_for {
        Some("permission prompt" | "sandbox request" | "worker request") => WaitReason::Permission,
        Some("input needed") => WaitReason::Answer,
        Some("dialog open") => WaitReason::Dialog,
        _ => WaitReason::Unspecified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_output() {
        let sessions = parse_sessions(include_str!("../fixtures/agents.json")).unwrap();
        assert!(sessions.len() > 5);
        assert!(sessions.iter().all(|s| s.phase != Phase::Unknown));
        let has = |p: Phase| sessions.iter().any(|s| s.phase == p);
        assert!(has(Phase::Waiting(WaitReason::Permission)));
        assert!(has(Phase::Waiting(WaitReason::Answer)));
        assert!(has(Phase::Working));
        assert!(has(Phase::Idle));
        assert!(has(Phase::Done));
        assert!(has(Phase::Failed));
        // Сессия без процесса, которая числится ждущей.
        assert!(sessions
            .iter()
            .any(|s| !s.alive && s.phase == Phase::Waiting(WaitReason::Unspecified)));
    }

    #[test]
    fn live_status_wins_over_state() {
        let s = parse_sessions(r#"[{"sessionId":"a","status":"busy","state":"blocked"}]"#).unwrap();
        assert_eq!(s[0].phase, Phase::Working);
    }

    #[test]
    fn unknown_values_do_not_break_the_list() {
        let json = r#"[{"sessionId":"a","status":"dreaming","extra":1},{"cwd":"/x"}]"#;
        let s = parse_sessions(json).unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].phase, Phase::Unknown);
        assert!(parse_sessions("{}").is_err());
    }

    #[test]
    fn start_output_and_failures() {
        let out = "Starting background service…\nbackgrounded · e1cc8c46 · t1\n  claude agents\n";
        assert_eq!(started_id(out).as_deref(), Some("e1cc8c46"));
        assert_eq!(started_id("что-то новое"), None);
        assert_eq!(
            failure("Workspace not trusted. Run …").code,
            Code::Untrusted
        );
        assert_eq!(
            failure("Starting background service…\nThis session has no saved transcript — it was stopped").code,
            Code::NoTranscript
        );
        assert_eq!(failure("boom").code, Code::Other);
    }

    #[test]
    fn reply_refuses_interactive_and_blocked_sessions() {
        let json = r#"[{"sessionId":"a","kind":"interactive","pid":1,"status":"idle"},
            {"sessionId":"b","id":"b","kind":"background","pid":1,"status":"waiting","waitingFor":"permission prompt"}]"#;
        for s in parse_sessions(json).unwrap() {
            // Путь не существует: до запуска дело дойти не должно.
            let e = reply(Path::new("/нет"), &s, "x").unwrap_err();
            assert!(e.message.contains("ответь"), "{e:?}");
        }
    }
}

/// Проверка на настоящем Claude Code. Запуск: `MADE_TEST_REPO=<папка> cargo test --lib -- --ignored`, тратит лимит Claude.
#[cfg(test)]
mod live {
    use super::*;
    use crate::terminal::Terminals;
    use std::env;

    fn wait_for(claude: &Path, id: &str, what: &str, ready: impl Fn(&Session) -> bool) -> Session {
        let deadline = Instant::now() + Duration::from_secs(40);
        loop {
            let all = list_sessions(claude).unwrap();
            let found = all.into_iter().find(|s| s.short_id.as_deref() == Some(id));
            match found {
                Some(s) if ready(&s) => return s,
                last if Instant::now() > deadline => panic!("не дождались «{what}»: {last:?}"),
                _ => thread::sleep(Duration::from_millis(150)),
            }
        }
    }

    #[test]
    #[ignore = "запускает настоящие сессии"]
    fn full_cycle() {
        let repo = env::var("MADE_TEST_REPO").expect("папка с доверием Claude Code");
        let repo = Path::new(&repo);
        let claude = find_binary().expect("claude не найден");

        let settings = env::temp_dir().join("made-empty-settings.json");
        std::fs::write(&settings, "{}").unwrap();

        let strange = env::temp_dir().join("made-untrusted");
        std::fs::create_dir_all(&strange).unwrap();
        assert_eq!(
            start(&claude, &strange, "hi", &settings).unwrap_err().code,
            Code::Untrusted
        );

        let prompt = "-1 + 3 = ? Reply with only the number";
        let id = start(&claude, repo, prompt, &settings).unwrap();
        let done = |s: &Session| s.phase == Phase::Done;
        let session = wait_for(&claude, &id, "готово", done);

        reply(
            &claude,
            &session,
            "Run exactly this bash command: touch live.txt",
        )
        .unwrap();
        let blocked = wait_for(&claude, &id, "разрешение", |s| {
            s.phase == Phase::Waiting(WaitReason::Permission)
        });
        assert!(reply(&claude, &blocked, "x").is_err());

        // Ответ в терминале, как это сделает человек.
        let terminals = Terminals::default();
        let program = Program {
            bin: claude.clone(),
            args: attach_args(&id),
            cwd: repo.into(),
        };
        let tab = terminals.open(&program, 120, 40, |_| {}).unwrap();
        thread::sleep(Duration::from_secs(2));
        terminals.write(tab, "1");
        wait_for(&claude, &id, "готово после разрешения", done);
        terminals.close(tab);
        assert!(repo.join("live.txt").exists());

        stop(&claude, &id).unwrap();
        let stopped = wait_for(&claude, &id, "остановка", |s| !s.alive);
        reply(&claude, &stopped, "Reply with only OK").unwrap();
        wait_for(
            &claude,
            &id,
            "продолжение той же сессии",
            |s| s.alive && done(s),
        );

        stop(&claude, &id).unwrap();
        run(&claude, &["rm", &id], None, TIMEOUT).unwrap();
        std::fs::remove_file(repo.join("live.txt")).unwrap();
    }

    /// Хуки: решение, ответ на вопрос и запрос субагента без терминала.
    #[test]
    #[ignore = "запускает настоящие сессии"]
    fn hooks_cycle() {
        use crate::{
            activity::{Activity, Ask, MAIN},
            domain::{Card, Group, Tracker},
            hook_server::serve,
            hook_settings::write_session_file,
            hub::{Config, Hub},
        };
        use std::{cell::RefCell, collections::HashMap, sync::Arc};

        let repo = env::var("MADE_TEST_REPO").expect("папка с доверием Claude Code");
        let repo = Path::new(&repo);
        let claude = find_binary().expect("claude не найден");
        let config = Config::generate().unwrap();
        let settings = env::temp_dir().join("made-hooks-live.json");
        write_session_file(&settings, config.endpoint(crate::activity::Source::Session)).unwrap();
        let hub = Arc::new(Hub::new(config, HashMap::new()));
        tauri::async_runtime::spawn(serve(hub.clone()));

        // Сверяем с опросом так же, как монитор.
        let tracker = RefCell::new(Tracker::new(Some(HashMap::new())));
        let calls = RefCell::new(vec![]);
        let see = |id: &str| -> (Option<Card>, Activity) {
            let polled_at = crate::monitor::now_ms();
            let mut all = list_sessions(&claude).unwrap();
            hub.sync(&all, polled_at);
            all.retain(|s| s.short_id.as_deref() == Some(id));
            let polled = all.first().map(|s| s.phase);
            let mut tracker = tracker.borrow_mut();
            let changes = tracker.update(&all, &hub.asks(), polled_at, crate::monitor::now_ms());
            for c in changes {
                if matches!(c.session.phase, Phase::Waiting(_)) {
                    eprintln!("зовём: {:?}, опрос: {polled:?}", c.session.phase);
                    calls.borrow_mut().push(c.session.phase);
                }
            }
            let (mut activity, asks) = hub.view(&all);
            let card = tracker.cards(&all, &asks).pop();
            let activity = card.as_ref().and_then(|c| activity.remove(&c.session.id));
            (card, activity.unwrap_or_default())
        };
        let wait = |id: &str, what: &str, ready: &dyn Fn(&Activity) -> bool| -> Activity {
            let deadline = Instant::now() + Duration::from_secs(60);
            loop {
                let (card, a) = see(id);
                let phase = card.map(|c| c.session.phase);
                if ready(&a) {
                    eprintln!("{what}: {phase:?}");
                    return a;
                }
                assert!(
                    Instant::now() < deadline,
                    "не дождались «{what}»: {phase:?} {a:?}"
                );
                thread::sleep(Duration::from_millis(200));
            }
        };
        let asked = |a: &Activity| !a.asks.is_empty();
        // Пока субагент работает, главный может закончить ход промежуточной репликой.
        let over = |a: &Activity| {
            a.agents.iter().all(|a| a.ended_at.is_some())
                && a.summary.as_ref().is_some_and(|s| s.contains("Blue"))
        };

        let prompt = "Use the AskUserQuestion tool to ask me 'Red or blue?' with options Red and Blue. Then run exactly this bash command: touch hook-main.txt . Then launch one general-purpose subagent with run_in_background true whose only job is to run exactly this bash command: touch hook-sub.txt . When it is finished, reply with the chosen colour only.";
        let id = start(&claude, repo, prompt, &settings).unwrap();

        let a = wait(&id, "вопрос", &asked);
        assert!(
            matches!(&a.asks[0], Ask::Question { questions, .. } if questions[0].options.len() == 2)
        );
        hub.answer(a.asks[0].id(), &["Blue".into()]).unwrap();

        let a = wait(&id, "разрешение", &asked);
        assert!(
            matches!(&a.asks[0], Ask::Permission { detail, agent_id, .. }
            if detail.contains("hook-main.txt") && agent_id == MAIN)
        );
        hub.decide(a.asks[0].id(), true, None).unwrap();
        assert!(hub.decide(a.asks[0].id(), true, None).is_err());

        let a = wait(&id, "разрешение субагента", &asked);
        assert!(matches!(&a.asks[0], Ask::Permission { agent_id, .. } if agent_id != MAIN));
        // Опрос не должен снять запрос, пока на него не ответили.
        for _ in 0..15 {
            let (card, now) = see(&id);
            let card = card.unwrap();
            assert_eq!(now.asks.len(), 1);
            assert_eq!(card.group, Group::Waiting);
            assert_eq!(card.session.phase, Phase::Waiting(WaitReason::Permission));
            let Ask::Permission { at, .. } = now.asks[0] else {
                panic!("{:?}", now.asks)
            };
            assert_eq!(card.since, Some(at));
            thread::sleep(Duration::from_millis(400));
        }
        hub.decide(a.asks[0].id(), true, None).unwrap();

        assert_ne!(see(&id).0.unwrap().group, Group::Waiting);

        let a = wait(&id, "итог", &over);
        // Вопрос, команда и субагент: по одному уведомлению.
        let permission = Phase::Waiting(WaitReason::Permission);
        assert_eq!(
            calls.take(),
            [Phase::Waiting(WaitReason::Answer), permission, permission]
        );
        eprintln!("{a:#?}");
        assert_eq!(a.agents.len(), 2);
        for file in ["hook-main.txt", "hook-sub.txt"] {
            std::fs::remove_file(repo.join(file)).unwrap();
        }
        stop(&claude, &id).unwrap();
        run(&claude, &["rm", &id], None, TIMEOUT).unwrap();
    }

    /// Обычная сессия в терминале: диалог субагента появляется, когда MADE отпустил запрос.
    #[test]
    #[ignore = "запускает настоящие сессии"]
    fn subagent_dialog_returns_to_the_terminal() {
        use crate::{
            hook_server::serve,
            hook_settings::write_session_file,
            hub::{Config, Hub},
            monitor::now_ms,
            terminal::plain,
        };
        use std::{
            collections::HashMap,
            sync::{Arc, Mutex},
        };

        let repo = env::var("MADE_TEST_REPO").expect("папка с доверием Claude Code");
        let repo = Path::new(&repo).canonicalize().unwrap();
        let claude = find_binary().expect("claude не найден");
        let config = Config::generate().unwrap();
        let settings = env::temp_dir().join("made-hooks-terminal.json");
        write_session_file(&settings, config.endpoint(crate::activity::Source::Session)).unwrap();
        let hub = Arc::new(Hub::new(config, HashMap::new()));
        tauri::async_runtime::spawn(serve(hub.clone()));

        let before: Vec<_> = list_sessions(&claude)
            .unwrap()
            .into_iter()
            .map(|s| s.id)
            .collect();
        let own = || -> Option<Session> {
            let all = list_sessions(&claude).unwrap().into_iter();
            let mut new = all.filter(|s| !before.contains(&s.id));
            new.find(|s| Path::new(&s.cwd) == repo && s.kind == Kind::Interactive)
        };
        let screen = Arc::new(Mutex::new(vec![]));
        let until = |what: &str, ready: &dyn Fn() -> bool| {
            let deadline = Instant::now() + Duration::from_secs(40);
            while !ready() {
                assert!(
                    Instant::now() < deadline,
                    "не дождались «{what}»: {}",
                    plain(&String::from_utf8_lossy(&screen.lock().unwrap()))
                );
                thread::sleep(Duration::from_millis(200));
            }
        };

        let prompt = "Launch one general-purpose subagent with run_in_background true and end your turn immediately. Its only job is to run exactly this bash command: touch term-sub.txt";
        let settings = settings.to_string_lossy();
        // Без настроек человека: там auto mode, в котором диалога нет, и хуки
        // установленного MADE, который перехватил бы запрос.
        let args = [
            "--settings",
            &settings,
            "--setting-sources",
            "project,local",
            prompt,
        ];
        let program = Program {
            bin: claude.clone(),
            args: args.map(String::from).into(),
            cwd: repo.clone(),
        };
        let output = screen.clone();
        let terminals = Terminals::default();
        let on_data = move |data: Vec<u8>| output.lock().unwrap().extend(data);
        let tab = terminals.open(&program, 120, 40, on_data).unwrap();
        let asks_here = || {
            let shown = plain(&String::from_utf8_lossy(&screen.lock().unwrap()));
            let shown: String = shown.split_whitespace().collect();
            shown.contains("Doyouwanttoproceed?")
        };

        until("запрос субагента", &|| {
            own().is_some_and(|s| {
                !hub.view(std::slice::from_ref(&s))
                    .0
                    .get(&s.id)
                    .map_or(true, |a| a.asks.is_empty())
            })
        });
        thread::sleep(Duration::from_secs(3));
        assert_eq!(own().unwrap().phase, Phase::Working);
        assert!(!asks_here(), "диалог виден, пока запрос держит MADE");

        hub.hand_over(&[own().unwrap()], 60_000, now_ms() + 60_000);
        until("диалог в терминале", &asks_here);
        until("ожидание в опросе", &|| {
            own().is_some_and(|s| s.phase == Phase::Waiting(WaitReason::Permission))
        });
        assert_eq!(hub.asks().open.len(), 1);
        terminals.write(tab, "1");
        until("файл", &|| repo.join("term-sub.txt").exists());
        until("конец ожидания", &|| {
            hub.asks().open.is_empty()
        });

        terminals.close(tab);
        std::fs::remove_file(repo.join("term-sub.txt")).unwrap();
    }
}
