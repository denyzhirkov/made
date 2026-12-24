//! Человеческие описания вызовов инструментов. Чистые функции.

use crate::strings::{say, t};
use serde_json::Value;

use crate::activity::{Question, StepKind};

pub const QUESTION_TOOL: &str = "AskUserQuestion";
/// Правка нескольких файлов одним вызовом, есть у Codex.
pub const PATCH_TOOL: &str = "apply_patch";
/// Не вызов, а сообщение MADE в ходе агента.
pub const NOTE_TOOL: &str = "made_note";
const STEP_LIMIT: usize = 80;

/// Шаг по вызову инструмента: «правит vat/round.ts», «запускает cargo test».
pub fn describe(tool: &str, input: &Value, root: &str, cwd: &str) -> (StepKind, String) {
    let text = |key: &str| input[key].as_str().unwrap_or_default();
    let path = || relative(target(input).unwrap_or_default(), root, cwd);
    let (kind, line) = match tool {
        "Edit" | "MultiEdit" | "NotebookEdit" => {
            (StepKind::Edit, say!("правит {}", "edits {}", path()))
        }
        "Write" => (StepKind::Edit, say!("пишет {}", "writes {}", path())),
        PATCH_TOOL => {
            let files = edited_files(tool, input, root, cwd).join(", ");
            (StepKind::Edit, say!("правит {}", "edits {}", files))
        }
        "Read" => (StepKind::Read, say!("читает {}", "reads {}", path())),
        "Grep" => (
            StepKind::Read,
            say!("ищет {}", "searches for {}", text("pattern")),
        ),
        "Glob" => (
            StepKind::Read,
            say!("ищет файлы {}", "looks for files {}", text("pattern")),
        ),
        "Bash" | "Monitor" => (
            StepKind::Run,
            say!("запускает {}", "runs {}", without_cd(text("command"))),
        ),
        "WebSearch" => (
            StepKind::Read,
            say!("ищет в сети {}", "searches the web for {}", text("query")),
        ),
        "WebFetch" => (
            StepKind::Read,
            say!("открывает {}", "opens {}", text("url")),
        ),
        "Agent" | "Task" => (
            StepKind::Other,
            say!("поручает: {}", "delegates: {}", text("description")),
        ),
        "Skill" => (
            StepKind::Other,
            say!("применяет навык {}", "uses the skill {}", text("skill")),
        ),
        "ToolSearch" => (
            StepKind::Other,
            t("подбирает инструменты", "picks tools").into(),
        ),
        "TaskCreate" | "TaskUpdate" | "TaskList" | "TaskGet" | "TodoWrite" => (
            StepKind::Other,
            t("ведёт список задач", "updates the task list").into(),
        ),
        "SubagentHandback" => (
            StepKind::Other,
            t("отдаёт результат", "hands back the result").into(),
        ),
        "ExitPlanMode" => (
            StepKind::Other,
            t("предлагает план", "proposes a plan").into(),
        ),
        NOTE_TOOL => (StepKind::Other, text("text").into()),
        QUESTION_TOOL => (
            StepKind::Wait,
            t("ждёт ответа", "waiting for an answer").into(),
        ),
        _ => (
            StepKind::Other,
            say!("вызывает {}", "calls {}", tool_name(tool)),
        ),
    };
    (kind, one_line(&line, STEP_LIMIT))
}

/// Заголовок и подробности запроса разрешения. Человек разрешает то, что видит,
/// поэтому здесь ничего не сокращаем, а путь показываем целиком: в рабочей копии
/// и в основной папке файлы называются одинаково.
pub fn permission(tool: &str, input: &Value) -> (String, String) {
    let mut shown = vec![];
    let mut text = |key: &'static str| {
        let value = input[key].as_str();
        shown.extend(value.map(|_| key));
        value.unwrap_or_default().to_string()
    };
    let (title, main) = match tool {
        "Bash" | "Monitor" => {
            let about = text("description");
            let title = match about.trim() {
                "" => t("Запустить команду", "Run a command").into(),
                _ => about,
            };
            (title, text("command"))
        }
        "Edit" => (
            say!("Изменить {}", "Edit {}", text("file_path")),
            marked('-', &text("old_string")) + &marked('+', &text("new_string")),
        ),
        "Write" => (
            say!("Записать {}", "Write {}", text("file_path")),
            text("content"),
        ),
        PATCH_TOOL => (text("description"), text("diff")),
        "WebFetch" => (t("Открыть страницу", "Open a page").into(), text("url")),
        "WebSearch" => (t("Искать в сети", "Search the web").into(), text("query")),
        "ExitPlanMode" => (
            t("Начать работу по плану", "Start working on the plan").into(),
            text("plan"),
        ),
        _ => (
            say!("Вызвать {}", "Call {}", tool_name(tool)),
            String::new(),
        ),
    };
    let short = one_line(&title, 200);
    let mut rest = vec![];
    if short != title {
        rest.push(title);
    }
    match input.as_object() {
        Some(fields) => {
            let hidden = fields.iter().filter(|(k, _)| !shown.contains(&k.as_str()));
            rest.extend(hidden.map(|(key, value)| match value.as_str() {
                Some(value) => format!("{key}: {value}"),
                None => format!("{key}: {value:#}"),
            }));
        }
        None => rest.push(input.to_string()),
    }
    let parts = [main, rest.join("\n")];
    let parts: Vec<_> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    (short, parts.join("\n\n"))
}

pub fn questions(input: &Value) -> Vec<Question> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    list(&input["questions"])
        .iter()
        .filter_map(|q| {
            Some(Question {
                text: q["question"].as_str()?.into(),
                options: list(&q["options"])
                    .iter()
                    .filter_map(|o| Some(o["label"].as_str()?.to_string()))
                    .collect(),
                multiple: q["multiSelect"].as_bool().unwrap_or(false),
            })
        })
        .collect()
}

/// Файлы, которые меняет вызов.
pub fn edited_files(tool: &str, input: &Value, root: &str, cwd: &str) -> Vec<String> {
    let paths: Vec<_> = match tool {
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => target(input).into_iter().collect(),
        PATCH_TOOL => {
            let files = input["files"].as_array().into_iter().flatten();
            files.filter_map(Value::as_str).collect()
        }
        _ => vec![],
    };
    let short = paths.into_iter().map(|p| relative(p, root, cwd));
    short.collect()
}

fn target(input: &Value) -> Option<&str> {
    ["file_path", "notebook_path"]
        .iter()
        .find_map(|key| input[key].as_str())
}

/// Путь относительно проекта. Файл вне проекта остаётся с полным путём.
fn relative(path: &str, root: &str, cwd: &str) -> String {
    let inside = |dir: &str| {
        let dir = dir.trim_end_matches('/');
        path.strip_prefix(dir)
            .filter(|_| !dir.is_empty())
            .and_then(|rest| rest.strip_prefix('/'))
    };
    let Some(rest) = inside(root).or_else(|| inside(cwd)) else {
        return path.into();
    };
    // Рабочая копия сессии: `.claude/worktrees/<имя>/<файл>`.
    rest.strip_prefix(".claude/worktrees/")
        .and_then(|r| r.split_once('/'))
        .map_or(rest, |(_, file)| file)
        .into()
}

/// Claude часто начинает команду с `cd <папка> &&`, для шага это шум.
fn without_cd(command: &str) -> &str {
    match command.split_once(" && ") {
        Some((cd, rest)) if cd.starts_with("cd ") && !cd.contains('\n') => rest,
        _ => command,
    }
}

/// `mcp__server__tool` показываем как `server: tool`.
fn tool_name(tool: &str) -> String {
    match tool.strip_prefix("mcp__").and_then(|t| t.split_once("__")) {
        Some((server, name)) => format!("{server}: {name}"),
        None => tool.into(),
    }
}

fn marked(sign: char, text: &str) -> String {
    // `split`, а не `lines`: перевод строки в конце тоже меняет файл.
    text.split('\n').map(|l| format!("{sign} {l}\n")).collect()
}

pub fn one_line(text: &str, limit: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(limit) {
        Some(_) => line.chars().take(limit - 1).chain(['…']).collect(),
        None => line,
    }
}

pub fn clip(text: &str, limit: usize) -> String {
    match text.char_indices().nth(limit) {
        Some((end, _)) => say!(
            "{}\n… обрезано, целиком видно в терминале",
            "{}\n… truncated, see the terminal for the rest",
            &text[..end]
        ),
        None => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn step(tool: &str, input: Value) -> String {
        describe(tool, &input, "/p/app", "/p/app/sub").1
    }

    #[test]
    fn steps_are_short_and_human() {
        assert_eq!(
            step("Edit", json!({"file_path": "/p/app/vat/round.ts"})),
            "правит vat/round.ts"
        );
        assert_eq!(
            step("Bash", json!({"command": "cd /p/app && cargo test"})),
            "запускает cargo test"
        );
        assert_eq!(
            step("Grep", json!({"pattern": "roundHalf"})),
            "ищет roundHalf"
        );
        assert_eq!(step("mcp__db__query", json!({})), "вызывает db: query");
        let long = step("Bash", json!({"command": "я".repeat(500)}));
        assert_eq!(long.chars().count(), STEP_LIMIT);
    }

    #[test]
    fn paths_are_relative_to_the_project() {
        let rel = |p| relative(p, "/p/app", "/p/app");
        assert_eq!(rel("/p/app/.claude/worktrees/fix/src/a.rs"), "src/a.rs");
        assert_eq!(rel("/p/app/.claude/settings.json"), ".claude/settings.json");
        assert_eq!(rel("/p/application/a.rs"), "/p/application/a.rs");
        assert_eq!(rel("/etc/hosts"), "/etc/hosts");
    }

    #[test]
    fn permission_shows_every_input_and_the_real_path() {
        let detail = |tool, input| permission(tool, &input).1;
        let bash = json!({"command": "ls", "description": "Список", "dangerouslyDisableSandbox": true, "run_in_background": true});
        let shown = detail("Bash", bash);
        assert!(shown.contains("dangerouslyDisableSandbox: true"), "{shown}");
        assert!(shown.contains("run_in_background: true"));
        let edit = json!({"file_path": "/p/app/a", "old_string": "a", "new_string": "b", "replace_all": true});
        assert!(detail("Edit", edit).contains("replace_all: true"));
        let fetch = json!({"url": "https://x", "prompt": "секрет"});
        assert!(detail("WebFetch", fetch).contains("prompt: секрет"));
        // Поле неожиданного типа не должно исчезнуть.
        assert!(detail("Bash", json!({"command": ["rm", "-rf"]})).contains("rm"));
        let long = "x".repeat(50_000);
        assert!(detail("Bash", json!({"command": long})).contains(&long));
        let long = format!("{} хвост", "я".repeat(300));
        assert!(detail("Bash", json!({"command": "ls", "description": long})).contains("хвост"));

        let copy = "/p/app/.claude/worktrees/fix/src/a.rs";
        for tool in ["Edit", "Write"] {
            let (title, _) = permission(tool, &json!({"file_path": copy}));
            assert!(title.contains(copy), "{title}");
        }
    }
}
