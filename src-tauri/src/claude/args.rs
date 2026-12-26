//! Какие параметры человек может добавить к запуску Claude Code.

use std::path::Path;

use serde_json::Value;

use crate::{
    error::{Error, Result},
    launch,
    strings::{say, t},
};

/// Два незнакомых параметра в конце пробного запуска. Claude Code жалуется на первый из
/// них, а если на второй, то первый ушёл в значение последнего параметра человека.
pub const PROBE: [&str; 2] = ["--made-probe-end", "--made-probe"];

/// Почему параметр не подходит.
#[derive(Clone, Copy)]
enum Why {
    Settings,
    Hooks,
    Print,
    Session,
    Elsewhere,
    Info,
    Prompt,
}

impl Why {
    fn text(self) -> &'static str {
        match self {
            Self::Settings => t(
                "свои настройки MADE передаёт так же, и без них не увидит вопросов сессии",
                "MADE passes its own settings the same way and won't see the session's questions without them",
            ),
            Self::Hooks => t(
                "он отключает хуки, без которых MADE не увидит вопросов сессии",
                "it turns off hooks, and MADE won't see the session's questions without them",
            ),
            Self::Print => t(
                "он нужен для запуска без сессии, а MADE запускает сессии",
                "it is for running without a session, and MADE runs sessions",
            ),
            Self::Session => t(
                "какую сессию и как запустить, решает MADE",
                "MADE decides which session to start and how",
            ),
            Self::Elsewhere => t(
                "с ним задача откроется не в MADE",
                "the task would open outside MADE",
            ),
            Self::Info => t(
                "он показывает справку вместо запуска задачи",
                "it prints information instead of starting a task",
            ),
            Self::Prompt => t(
                "после него идёт текст задачи, его добавит MADE",
                "the task text goes after it, and MADE adds that",
            ),
        }
    }
}

/// Проверено по 2.1.358. Части этих параметров нет в `--help`.
const REFUSED: &[(Why, &[&str])] = &[
    (Why::Prompt, &["--", "--prefill"]),
    (Why::Settings, &["--settings", "--managed-settings"]),
    (Why::Hooks, &["--bare", "--safe-mode"]),
    (
        Why::Print,
        &[
            "-p",
            "--print",
            "--input-format",
            "--output-format",
            "--json-schema",
            "--include-hook-events",
            "--include-partial-messages",
            "--replay-user-messages",
            "--forward-subagent-text",
            "--no-session-persistence",
            "--max-budget-usd",
            "--max-turns",
            "--permission-prompts",
            "--permission-prompt-tool",
            "--allow-account-switch",
            "--sdk-url",
        ],
    ),
    (
        Why::Session,
        &[
            "--bg",
            "--background",
            "-r",
            "--resume",
            "-c",
            "--continue",
            "--session-id",
            "--parent-session-id",
            "--resume-session-at",
            "--rewind-files",
            "--fork-session",
            "--from-pr",
            "--init-only",
        ],
    ),
    (
        Why::Elsewhere,
        &[
            "--cloud",
            "--environment",
            "--remote",
            "--teleport",
            "--remote-control",
            "--rc",
            "--desktop",
            "--tmux",
        ],
    ),
    (Why::Info, &["-h", "--help", "-v", "--version"]),
];

/// Параметры без значения.
const FLAGS: &[&str] = &[
    "--allow-dangerously-skip-permissions",
    "--ax-screen-reader",
    "--brief",
    "--chrome",
    "--debug-to-stderr",
    "--dangerously-skip-permissions",
    "--disable-slash-commands",
    "--enable-auto-mode",
    "--exclude-dynamic-system-prompt-sections",
    "--ide",
    "--init",
    "--maintenance",
    "--no-chrome",
    "--restricted",
    "--strict-mcp-config",
    "--verbose",
];
/// Значение можно не писать.
const OPTIONAL: &[&str] = &["-d", "--debug", "--prompt-suggestions", "-w", "--worktree"];
/// Ровно одно значение.
const SINGLE: &[&str] = &[
    "--advisor",
    "--agent",
    "--agents",
    "--append-system-prompt",
    "--append-system-prompt-file",
    "--autocompact",
    "--debug-file",
    "--effort",
    "--fallback-model",
    "--messaging-socket-path",
    "--model",
    "-n",
    "--name",
    "--permission-mode",
    "--plugin-dir",
    "--plugin-url",
    "--remote-control-session-name-prefix",
    "--setting-sources",
    "--system-prompt",
    "--system-prompt-file",
    "--system-prompt-snapshot",
    "--workload",
];
/// Сколько угодно значений.
const MANY: &[&str] = &[
    "--add-dir",
    "--allowedTools",
    "--allowed-tools",
    "--betas",
    "--channels",
    "--disallowedTools",
    "--disallowed-tools",
    "--file",
    "--mcp-config",
    "--tools",
];
/// Без этих файлов сессия падает сразу после запуска, а пробный запуск их не открывает.
const FILES: &[&str] = &[
    "--append-system-prompt-file",
    "--mcp-config",
    "--system-prompt-file",
];

#[derive(Debug)]
pub struct Args {
    /// Для командной строки.
    pub words: Vec<String>,
    /// Сессия с ними не спрашивает разрешений.
    pub bypass: bool,
}

/// Проверяет то, чего не покажет пробный запуск: как параметры уживутся с остальной командой
/// MADE и что в их значениях.
pub fn read(text: &str) -> Result<Args> {
    let words = launch::split(text)?;
    let mut bypass = false;
    let mut rest = words.iter().peekable();
    while let Some(word) = rest.next() {
        if !is_flag(word) {
            return Err(say!(
                "«{word}» — не параметр. Текст задачи пиши при запуске",
                "\"{word}\" isn't a parameter. Write the task text when you start a task"
            )
            .into());
        }
        let (names, inline) = names(word);
        for name in &names {
            let found = REFUSED.iter().find(|(_, all)| all.contains(&&**name));
            if let Some((why, _)) = found {
                let why = why.text();
                return Err(
                    say!("{name} не подходит: {why}", "{name} can't be used: {why}").into(),
                );
            }
        }
        let name = names.last().map_or("", |n| &**n);
        let mut values: Vec<&str> = inline.into_iter().collect();
        let known = |all: &[&str]| all.contains(&name);
        let required = known(SINGLE) || known(MANY);
        if inline.is_none() {
            let room = match () {
                _ if known(MANY) => usize::MAX,
                _ if known(SINGLE) || known(OPTIONAL) => 1,
                _ => 0,
            };
            while values.len() < room {
                let Some(value) = rest.next_if(|w| !is_flag(w)) else {
                    break;
                };
                values.push(value);
            }
            let next = rest.peek();
            // Запрещённый параметр на месте значения назовёт следующий шаг.
            if required && values.is_empty() && next.map_or(true, |w| !is_refused(w)) {
                return Err(say!(
                    "Параметру {name} не хватает значения. Если оно начинается с «-», пиши {name}=значение",
                    "{name} needs a value. If it starts with \"-\", write {name}=value"
                )
                .into());
            }
            // Иначе слово могло бы оказаться текстом задачи.
            if !required && !known(OPTIONAL) && !known(FLAGS) && next.is_some_and(|w| !is_flag(w)) {
                return Err(say!(
                    "MADE не знает параметр {name}. Если у него есть значение, пиши {name}=значение",
                    "MADE doesn't know the parameter {name}. If it takes a value, write {name}=value"
                )
                .into());
            }
        }
        if known(FILES) {
            for value in &values {
                check_file(name, value)?;
            }
        }
        bypass |= name == "--dangerously-skip-permissions"
            || name == "--permission-mode" && values.contains(&BYPASS);
        if name == "--agents" {
            for value in &values {
                bypass |= has_bypass(&agents(value)?);
            }
        }
    }
    Ok(Args { words, bypass })
}

const BYPASS: &str = "bypassPermissions";

fn is_flag(word: &str) -> bool {
    word.len() > 1 && word.starts_with('-')
}

fn is_refused(word: &str) -> bool {
    let (names, _) = names(word);
    let refused = |name: &String| REFUSED.iter().any(|(_, all)| all.contains(&&**name));
    names.iter().any(refused)
}

/// Имена параметров в одном слове и значение, если оно там же: `--a=1`, `-pc`, `-nимя`.
fn names(word: &str) -> (Vec<String>, Option<&str>) {
    if word.starts_with("--") {
        let (name, value) = word
            .split_once('=')
            .map_or((word, None), |(n, v)| (n, Some(v)));
        return (vec![name.into()], value);
    }
    let mut names = vec![];
    let mut letters = word[1..].chars();
    for c in letters.by_ref() {
        names.push(format!("-{c}"));
        // Эти забирают остаток слова себе, остальные короткие параметры склеиваются.
        if !"pchv".contains(c) {
            break;
        }
    }
    (
        names,
        Some(letters.as_str()).filter(|rest| !rest.is_empty()),
    )
}

fn is_object(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|v| v.is_object())
}

/// Путь должен быть полным: задачи запускаются в разных папках.
fn check_file(name: &str, value: &str) -> Result<()> {
    if name == "--mcp-config" && is_object(value) {
        return Ok(());
    }
    let path = Path::new(value);
    if path.is_absolute() && path.is_file() {
        return Ok(());
    }
    Err(say!(
        "{name}: нет файла «{value}». Нужен полный путь, без ~",
        "{name}: no such file \"{value}\". Use a full path, without ~"
    )
    .into())
}

fn agents(value: &str) -> Result<Value> {
    let parsed = serde_json::from_str::<Value>(value).ok();
    parsed.filter(Value::is_object).ok_or_else(|| {
        Error::from(t(
            "--agents: нужен JSON прямо в строке, файл Claude Code здесь не принимает",
            "--agents: write the JSON right here, Claude Code doesn't accept a file in this case",
        ))
    })
}

fn has_bypass(value: &Value) -> bool {
    match value {
        Value::Object(all) => all
            .iter()
            .any(|(key, value)| key == "permissionMode" && value == BYPASS || has_bypass(value)),
        Value::Array(all) => all.iter().any(has_bypass),
        _ => false,
    }
}

/// Что Claude Code сказал о параметрах в пробном запуске.
pub fn verdict(stderr: &str) -> Result<()> {
    let unknown = |flag: &str| format!("error: unknown option '{flag}'");
    let has = |text: &str| stderr.lines().any(|l| l.trim() == text);
    if has(&unknown(PROBE[1])) {
        return Err(t(
            "Последнему параметру не хватает значения",
            "The last parameter needs a value",
        )
        .into());
    }
    let accepted = has(&unknown(PROBE[0]));
    let mut lines = stderr.lines().map(str::trim);
    let warned = lines.clone().find(|l| l.starts_with("Warning: Unknown"));
    let reason = match (warned, accepted) {
        (None, true) => return Ok(()),
        (Some(warning), _) => warning.trim_start_matches("Warning: ").to_string(),
        (None, false) => {
            let first = lines.find(|l| l.to_lowercase().starts_with("error"));
            let all: Vec<_> = first.into_iter().chain(lines).collect();
            all.join(" ").trim_start_matches("error: ").trim().into()
        }
    };
    if reason.is_empty() {
        return Err(t(
            "Не удалось проверить параметры: Claude Code ответил непонятно",
            "Couldn't check the parameters: Claude Code gave an unclear answer",
        )
        .into());
    }
    Err(say!(
        "Claude Code не принимает параметры: {reason}",
        "Claude Code doesn't accept the parameters: {reason}"
    )
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_parameters_pass() {
        for ok in [
            "",
            "--model opus --effort high",
            "--model=opus -n имя --verbose",
            "-nимя -w -d",
            "--add-dir /a /b --allowedTools 'Bash(git *)' Edit",
            "--append-system-prompt 'be --settings free' --brand-new-flag --other=x",
            "--append-system-prompt='- be short'",
            "--init --debug-to-stderr --model opus",
            "--mcp-config /etc/hosts '{\"mcpServers\":{}}' --system-prompt-file=/etc/hosts",
            "--allow-dangerously-skip-permissions",
        ] {
            assert!(read(ok).is_ok(), "{ok}: {:?}", read(ok));
        }
    }

    #[test]
    fn parameters_that_break_sessions_are_named_in_the_refusal() {
        for (_, all) in REFUSED {
            for flag in *all {
                let e = read(&format!("--model opus {flag}")).unwrap_err();
                assert!(e.message.starts_with(flag), "{flag}: {e:?}");
            }
        }
        for (bad, name) in [
            ("--settings={}", "--settings"),
            ("--model opus -pc", "-p"),
            ("-cp", "-c"),
            ("-rabc", "-r"),
            // Значением параметра это не считаем: ошибка здесь стоила бы хуков.
            ("--model --settings x", "--settings"),
            ("--resume=1", "--resume"),
        ] {
            let e = read(bad).unwrap_err();
            assert!(e.message.starts_with(&format!("{name} ")), "{bad}: {e:?}");
        }
    }

    #[test]
    fn stray_words_are_refused() {
        for bad in [
            "mcp list",
            "привет --model opus",
            "--model opus привет",
            "--model=opus привет",
            "--verbose привет",
            "-nимя привет",
            "''",
            "-",
            "--init 'Reply only STRAY'",
            "--debug-to-stderr 'Reply only STRAY'",
            "--advisor --model 'Reply only STRAY'",
            "--workload --model 'Reply only STRAY'",
            "--add-dir=/a /b",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn bypass_is_seen_in_every_form() {
        let bypass = |s: &str| read(s).unwrap().bypass;
        for yes in [
            "--dangerously-skip-permissions",
            "--dangerously-skip-permissions=true",
            "--permission-mode bypassPermissions",
            "--permission-mode=bypassPermissions --permission-mode plan",
            r#"--agents '{"a":{"permissionMode":"bypassPermissions"}}'"#,
            r#"--agents='{"a":{"permissionMode":"bypass\u0050ermissions"}}'"#,
        ] {
            assert!(bypass(yes), "{yes}");
        }
        for no in [
            "",
            "--permission-mode acceptEdits",
            "--allowedTools Bash",
            "--append-system-prompt 'never use bypassPermissions'",
            r#"--agents '{"a":{"prompt":"no bypassPermissions"}}'"#,
            "--allow-dangerously-skip-permissions",
        ] {
            assert!(!bypass(no), "{no}");
        }
    }

    #[test]
    fn values_that_would_break_every_task_name_their_parameter() {
        for (bad, name) in [
            ("--mcp-config /nonexist.json", "--mcp-config"),
            ("--mcp-config /etc/hosts ./mcp.json", "--mcp-config"),
            ("--mcp-config '{oops'", "--mcp-config"),
            (
                "--append-system-prompt-file=/nonexist",
                "--append-system-prompt-file",
            ),
            ("--system-prompt-file ~/prompt.md", "--system-prompt-file"),
            ("--system-prompt-file /etc", "--system-prompt-file"),
            ("--agents /etc/hosts", "--agents"),
            ("--agents '{oops'", "--agents"),
            ("--model", "--model"),
            ("--agents --verbose", "--agents"),
            ("--brand-new-flag x", "--brand-new-flag"),
        ] {
            let e = read(bad).unwrap_err();
            assert!(e.message.contains(name), "{bad}: {e:?}");
        }
    }

    /// Ответы настоящего 2.1.358.
    #[test]
    fn probe_answers() {
        let end = "error: unknown option '--made-probe-end'\n";
        verdict(end).unwrap();
        let why = |s: &str| verdict(s).unwrap_err().message;
        assert!(
            why("error: unknown option '--nope'\n(Did you mean --name?)\n")
                .ends_with("unknown option '--nope' (Did you mean --name?)")
        );
        assert!(
            why("Error processing --setting-sources: Invalid setting source: foo.")
                .contains("Invalid setting source")
        );
        let effort = "Warning: Unknown --effort value 'foo' — ignoring it.\n";
        assert!(why(&format!("{effort}{end}")).contains("'foo'"));
        assert!(why("error: unknown option '--made-probe'").contains("не хватает"));
        assert!(why("").contains("непонятно"));
    }
}
