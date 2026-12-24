//! Окружение для процессов агентов. Приложение из Finder получает урезанный
//! PATH, а фоновая сессия наследует его: без node, cargo и прочего она бесполезна.

use std::{
    env,
    path::PathBuf,
    process::{Command, Stdio},
    sync::{mpsc, OnceLock},
    thread,
    time::Duration,
};

const MARK: &str = "__MADE_PATH__";

/// Переменные, по которым Claude Code узнаёт, что запущен внутри другой сессии.
/// Настройки пользователя вроде CLAUDE_CONFIG_DIR сюда не входят.
const PARENT_SESSION: [&str; 9] = [
    "CLAUDECODE",
    "CLAUDE_PID",
    "CLAUDE_EFFORT",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_",
    "CLAUDE_CODE_SESSION_",
    "CLAUDE_CODE_CHILD_",
    "CLAUDE_CODE_STARTER_",
];

/// Полный набор переменных для дочернего процесса.
pub fn vars() -> Vec<(String, String)> {
    let mut vars: Vec<_> = env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .filter(|(k, _)| k != "PATH" && !is_parent_session(k))
        .collect();
    vars.push(("PATH".into(), path().into()));
    if !vars.iter().any(|(k, _)| k == "LANG" || k == "LC_ALL") {
        vars.push(("LANG".into(), "en_US.UTF-8".into()));
    }
    vars
}

pub fn path() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| login_path().unwrap_or_else(|| env::var("PATH").unwrap_or_default()))
}

pub fn home() -> PathBuf {
    env::var_os("HOME").map_or_else(|| "/".into(), PathBuf::from)
}

/// Ищет программу в PATH и в обычных местах установки: приложение из Finder не
/// получает PATH терминала. `own` — папка этой программы внутри домашней.
pub fn find(program: &str, own: Option<&str>) -> Option<PathBuf> {
    let home = home();
    let usual = [
        Some(home.join(".local/bin")),
        own.map(|dir| home.join(dir)),
        Some("/opt/homebrew/bin".into()),
        Some("/usr/local/bin".into()),
    ];
    env::split_paths(path())
        .chain(usual.into_iter().flatten())
        .map(|dir| dir.join(program))
        .find(|p| p.is_file())
}

fn is_parent_session(key: &str) -> bool {
    PARENT_SESSION.iter().any(|p| {
        if p.ends_with('_') {
            key.starts_with(p)
        } else {
            key == *p
        }
    })
}

/// PATH из настроек оболочки пользователя. `printenv` одинаков для zsh, bash и fish.
fn login_path() -> Option<String> {
    let shell = env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let mut child = Command::new(shell)
        .args([
            "-lic",
            &format!("echo {MARK}; /usr/bin/printenv PATH; echo {MARK}"),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut out = Vec::new();
        let _ = std::io::Read::read_to_end(&mut stdout, &mut out);
        let _ = tx.send(String::from_utf8_lossy(&out).into_owned());
    });
    let out = rx.recv_timeout(Duration::from_secs(5)).ok();
    let _ = child.kill();
    let _ = child.wait();
    parse_path(&out?)
}

fn parse_path(out: &str) -> Option<String> {
    let path = out.split(MARK).nth(1)?.trim();
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_is_found_among_shell_noise() {
        let out = format!("Добро пожаловать\n{MARK}\n/a:/b\n{MARK}\nпока");
        assert_eq!(parse_path(&out).as_deref(), Some("/a:/b"));
        assert_eq!(parse_path("ничего"), None);
    }

    #[test]
    fn parent_session_is_hidden_but_user_settings_stay() {
        assert!(is_parent_session("CLAUDECODE"));
        assert!(is_parent_session("CLAUDE_CODE_SESSION_ID"));
        assert!(!is_parent_session("CLAUDE_CONFIG_DIR"));
        assert!(!is_parent_session("CLAUDE_CODE_USE_BEDROCK"));
    }
}
