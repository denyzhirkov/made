//! Формат хуков Claude Code: события на входе, решения на выходе и запись
//! для настроек.

use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::{
    activity::{AgentRef, Event, EventKind, Source},
    hook_settings::Endpoint,
    hub::Decision,
    settings::MAX_HANDOVER,
};

const PATH: &str = "/made/hook/";

impl Source {
    /// Источники, которые присылают события по HTTP.
    pub const ALL: [Self; 2] = [Self::Session, Self::User];

    pub fn path(self) -> String {
        let name = match self {
            Self::Session => "session",
            Self::User => "user",
            Self::Server => "server",
        };
        format!("{PATH}{name}")
    }
}
const PERMISSION: &str = "PermissionRequest";
/// `SessionStart` не поддерживает HTTP, начало сессии видно по опросу.
pub const EVENTS: [&str; 13] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    PERMISSION,
    "SubagentStart",
    "SubagentStop",
    "TaskCreated",
    "TaskCompleted",
    "Stop",
    "StopFailure",
    "Interrupt",
    "SessionEnd",
];
/// Зависший MADE не должен заметно тормозить сессию.
const TIMEOUT: u32 = 5;
/// Сколько секунд запрос ждёт решения в MADE. Потом остаётся диалог в терминале.
const PERMISSION_TIMEOUT: u32 = 12 * 60 * 60;
/// Запрос отпускает MADE, а не таймаут хука, с запасом на редкий опрос.
const _: () = assert!(PERMISSION_TIMEOUT as i64 > (MAX_HANDOVER + 5) * 60);

/// Одна запись хука, одной строкой: так diff настроек остаётся читаемым.
/// Токен стоит прямо в заголовке: через `env` он достался бы командам сессии.
pub fn entry(event: &str, to: Endpoint) -> String {
    let (port, token, path) = (to.port, to.token, to.source.path());
    let timeout = if event == PERMISSION {
        PERMISSION_TIMEOUT
    } else {
        TIMEOUT
    };
    format!(
        r#"{{ "type": "http", "url": "http://127.0.0.1:{port}{path}", "headers": {{ "Authorization": "Bearer {token}" }}, "timeout": {timeout} }}"#
    )
}

/// Запись поставил MADE, возможно, с прежним портом или токеном.
pub fn is_ours(hook: &Value) -> bool {
    let url = hook["url"].as_str().unwrap_or_default();
    let ours = |s: &Source| url.ends_with(&s.path());
    hook["type"] == "http" && url.starts_with("http://127.0.0.1:") && Source::ALL.iter().any(ours)
}

/// Все поля, кроме имени и сессии, необязательны: формат может измениться.
#[derive(Deserialize)]
struct Raw {
    hook_event_name: String,
    session_id: String,
    #[serde(default)]
    cwd: String,
    #[serde(default)]
    prompt_id: String,
    agent_id: Option<String>,
    permission_mode: Option<String>,
    #[serde(default)]
    agent_type: String,
    #[serde(default)]
    tool_name: String,
    #[serde(default)]
    tool_input: Value,
    #[serde(default)]
    tool_response: Value,
    #[serde(default)]
    tool_use_id: String,
    #[serde(default)]
    task_id: String,
    #[serde(default)]
    task_subject: String,
    last_assistant_message: Option<String>,
    #[serde(default)]
    background_tasks: Vec<Value>,
}

/// `None`, если событие незнакомо или не нужно.
pub fn parse(body: &[u8], source: Source) -> Option<Event> {
    let raw: Raw = serde_json::from_slice(body).ok()?;
    let kind = match raw.hook_event_name.as_str() {
        "UserPromptSubmit" => EventKind::Prompt { id: raw.prompt_id },
        "PreToolUse" => EventKind::ToolStart {
            id: raw.tool_use_id,
            tool: raw.tool_name,
            input: raw.tool_input,
        },
        name @ ("PostToolUse" | "PostToolUseFailure") => EventKind::ToolEnd {
            id: raw.tool_use_id,
            tool: raw.tool_name,
            input: raw.tool_input,
            ok: name == "PostToolUse",
            agent: (raw.tool_response["status"] == "completed")
                .then(|| raw.tool_response["agentId"].as_str().map(String::from))
                .flatten(),
        },
        PERMISSION => EventKind::Permission {
            tool: raw.tool_name,
            input: raw.tool_input,
        },
        "SubagentStart" => EventKind::AgentStart,
        "SubagentStop" => EventKind::AgentStop,
        "TaskCreated" => EventKind::TaskCreated {
            id: raw.task_id,
            text: raw.task_subject,
        },
        "TaskCompleted" => EventKind::TaskDone {
            id: raw.task_id,
            text: raw.task_subject,
        },
        "Stop" | "StopFailure" => EventKind::Stop {
            words: raw.last_assistant_message.filter(|w| !w.is_empty()),
            background: raw
                .background_tasks
                .iter()
                .any(|t| t["status"] == "running"),
        },
        "Interrupt" => EventKind::Interrupt,
        "SessionEnd" => EventKind::End,
        _ => return None,
    };
    Some(Event {
        source,
        session: raw.session_id,
        cwd: raw.cwd,
        agent: raw.agent_id.map(|id| AgentRef {
            id,
            name: raw.agent_type,
        }),
        bypass: raw.permission_mode.map(|mode| mode == "bypassPermissions"),
        kind,
    })
}

/// Тело ответа на `PermissionRequest`. Пустое оставляет решение за терминалом.
pub fn reply(decision: Option<Decision>, input: &Value) -> String {
    match decision {
        Some(Decision::Verdict { allow, message }) => verdict(allow, message.as_deref()),
        Some(Decision::Answers(list)) => answers(input, &list),
        None => String::new(),
    }
}

fn verdict(allow: bool, message: Option<&str>) -> String {
    let message = message.map(str::trim).filter(|m| !m.is_empty());
    wrap(match (allow, message) {
        (true, _) => json!({ "behavior": "allow" }),
        (false, None) => json!({ "behavior": "deny" }),
        (false, Some(m)) => json!({ "behavior": "deny", "message": m }),
    })
}

/// Ответы на вопросы: исходные аргументы и `answers` с ключами по тексту вопроса.
fn answers(input: &Value, answers: &[String]) -> String {
    let texts = input["questions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|q| q["question"].as_str());
    let by_question: Map<_, _> = texts
        .zip(answers)
        .map(|(q, a)| (q.to_string(), json!(a)))
        .collect();
    let mut updated = input.clone();
    updated["answers"] = by_question.into();
    wrap(json!({ "behavior": "allow", "updatedInput": updated }))
}

fn wrap(decision: Value) -> String {
    json!({ "hookSpecificOutput": { "hookEventName": PERMISSION, "decision": decision } })
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_is_valid_and_recognized() {
        for event in EVENTS {
            for source in Source::ALL {
                let to = Endpoint {
                    port: 4242,
                    token: "abc",
                    source,
                };
                let hook: Value = serde_json::from_str(&entry(event, to)).unwrap();
                assert!(is_ours(&hook));
                assert_eq!(hook["headers"]["Authorization"], "Bearer abc");
            }
        }
        assert!(!is_ours(
            &json!({"type": "http", "url": "http://127.0.0.1:80/other"})
        ));
        assert!(!is_ours(&json!({"type": "command", "command": "x"})));
    }

    #[test]
    fn garbage_and_unknown_events_are_ignored() {
        assert_eq!(parse(b"nope", Source::User), None);
        assert_eq!(
            parse(
                br#"{"hook_event_name":"New","session_id":"a"}"#,
                Source::User
            ),
            None
        );
    }

    #[test]
    fn decisions_have_the_documented_shape() {
        let input = json!({"questions": [{"question": "A?"}, {"question": "B?"}]});
        let v = |d| serde_json::from_str::<Value>(&reply(Some(d), &input)).unwrap();
        let verdict = |allow, message: Option<&str>| Decision::Verdict {
            allow,
            message: message.map(Into::into),
        };
        assert_eq!(
            v(verdict(true, None)),
            json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": {"behavior": "allow"}}})
        );
        let deny = v(verdict(false, Some("не сейчас")));
        assert_eq!(
            deny["hookSpecificOutput"]["decision"],
            json!({"behavior": "deny", "message": "не сейчас"})
        );
        let both = v(Decision::Answers(vec!["1".into(), "2, 3".into()]));
        assert_eq!(
            both["hookSpecificOutput"]["decision"]["updatedInput"],
            json!({"questions": [{"question": "A?"}, {"question": "B?"}], "answers": {"A?": "1", "B?": "2, 3"}})
        );
        assert_eq!(reply(None, &input), "");
    }
}
