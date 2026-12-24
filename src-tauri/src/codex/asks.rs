//! Запросы Codex к человеку: что показать и как записать решение.
//! Согласие уходит только на то, что показано целиком. Чистые функции.

use serde_json::{json, Map, Value};

use crate::{
    hub::Decision,
    steps::{PATCH_TOOL, QUESTION_TOOL},
    strings::{say, t},
};

/// Запрос показывается целиком, а огромный удобнее прочитать в терминале.
const MAX_SHOWN: usize = 128 * 1024;

/// Поля, которые ничего не меняют в том, что человек разрешает.
const SERVICE: [&str; 10] = [
    "threadId",
    "turnId",
    "itemId",
    "startedAtMs",
    "approvalId",
    "commandActions",
    "availableDecisions",
    "proposedExecpolicyAmendment",
    "proposedNetworkPolicyAmendments",
    "command",
];

/// Как записать решение в ответе.
#[derive(Debug, Clone, PartialEq)]
pub enum Form {
    Verdict,
    /// Номера вопросов по порядку.
    Answers(Vec<String>),
}

#[derive(Debug, PartialEq)]
pub struct Ask {
    pub tool: &'static str,
    pub input: Value,
    pub form: Form,
}

/// `None`: показать запрос целиком не выходит, ответить на него можно только в терминале.
/// `changes` — правки файлов, о которых спрашивает запрос.
pub fn read(method: &str, params: &Value, changes: Option<&Value>) -> Option<Ask> {
    let ask = match method {
        "item/commandExecution/requestApproval" => command(params),
        "item/fileChange/requestApproval" => patch(params, changes?),
        "item/tool/requestUserInput" => questions(params),
        _ => None,
    }?;
    (ask.input.to_string().len() <= MAX_SHOWN).then_some(ask)
}

fn command(params: &Value) -> Option<Ask> {
    // Ввод в уже запущенную программу: видна программа, а не то, что в неё уйдёт.
    if params["kind"]
        .as_str()
        .is_some_and(|kind| kind != "command")
    {
        return None;
    }
    let offered = params["availableDecisions"].as_array();
    let acceptable = offered.map_or(true, |all| all.iter().any(|d| d == "accept"));
    let network = &params["networkApprovalContext"];
    if !acceptable || (!params["command"].is_string() && network.is_null()) {
        return None;
    }
    let mut input = Map::new();
    if let Some(command) = params["command"].as_str() {
        input.insert("command".into(), command.into());
    }
    let known = |key: &str, value: &Value| {
        SERVICE.contains(&key)
            || value.is_null()
            || (key == "kind" && value == "command")
            || (key == "environmentId" && value == "local")
    };
    // Незнакомое поле показываем как есть: в нём может быть то, на что соглашаются.
    for (key, value) in params.as_object()? {
        let (name, value) = match key.as_str() {
            key if known(key, value) => continue,
            "reason" => ("description", value.clone()),
            "cwd" => (t("папка", "folder"), value.clone()),
            "networkApprovalContext" => (t("доступ в сеть", "network access"), value.clone()),
            "additionalPermissions" => (
                t("дополнительные права", "extra permissions"),
                value.clone(),
            ),
            key => (key, value.clone()),
        };
        input.insert(name.into(), value);
    }
    if network.is_null() && params["additionalPermissions"].is_null() {
        // Сервер не говорит прямо, снимет ли согласие ограничения. Предупреждаем всегда.
        input.insert(
            t("песочница", "sandbox").into(),
            t(
                "команда может выполниться без её ограничений",
                "the command may run without its restrictions",
            )
            .into(),
        );
    }
    Some(Ask {
        tool: "Bash",
        input: input.into(),
        form: Form::Verdict,
    })
}

fn patch(params: &Value, changes: &Value) -> Option<Ask> {
    let mut files = vec![];
    let mut diff = vec![];
    for change in changes.as_array().filter(|c| !c.is_empty())? {
        let path = change["path"].as_str()?;
        let text = change["diff"].as_str()?;
        let title = match (
            change["kind"]["type"].as_str()?,
            change["kind"]["move_path"].as_str(),
        ) {
            ("add", _) => say!("Создать {path}", "Create {path}"),
            ("delete", _) => say!("Удалить {path}", "Delete {path}"),
            ("update", None) => say!("Изменить {path}", "Edit {path}"),
            ("update", Some(to)) => {
                files.push(to);
                say!(
                    "Изменить {path} и перенести в {to}",
                    "Edit {path} and move it to {to}"
                )
            }
            _ => return None,
        };
        files.push(path);
        diff.push((title, text));
    }
    let title = match &diff[..] {
        [(title, _)] => title.clone(),
        many => say!("Изменить файлы: {}", "Edit files: {}", many.len()),
    };
    let shown: Vec<_> = diff
        .iter()
        .map(|(title, text)| format!("{title}\n{text}"))
        .collect();
    let mut input = json!({ "description": title, "diff": shown.join("\n"), "files": files });
    if let Some(reason) = params["reason"].as_str() {
        input[t("причина", "reason")] = reason.into();
    }
    if let Some(root) = params["grantRoot"].as_str() {
        input[t(
            "запись до конца сессии во всю папку",
            "writes to the whole folder until the session ends",
        )] = root.into();
    }
    Some(Ask {
        tool: PATCH_TOOL,
        input,
        form: Form::Verdict,
    })
}

fn questions(params: &Value) -> Option<Ask> {
    let mut ids = vec![];
    let mut asked = vec![];
    for q in params["questions"].as_array().filter(|q| !q.is_empty())? {
        ids.push(q["id"].as_str()?.to_string());
        let options = q["options"].as_array().cloned().unwrap_or_default();
        asked.push(json!({
            "question": q["question"].as_str()?,
            "options": options,
            "multiSelect": false,
        }));
    }
    Some(Ask {
        tool: QUESTION_TOOL,
        input: json!({ "questions": asked }),
        form: Form::Answers(ids),
    })
}

impl Form {
    pub fn fill(&self, decision: &Decision) -> Value {
        match (self, decision) {
            (Self::Verdict, Decision::Verdict { allow: true, .. }) => {
                json!({ "decision": "accept" })
            }
            // Для команд Codex предлагает только `cancel`, но он обрывает весь ход. `decline`
            // из того же протокола оставляет агенту возможность поступить иначе.
            (Self::Verdict, _) => json!({ "decision": "decline" }),
            (Self::Answers(ids), Decision::Answers(answers)) => {
                let filled: Map<_, _> = ids
                    .iter()
                    .cloned()
                    .zip(answers.iter().map(|a| json!({ "answers": [a] })))
                    .collect();
                json!({ "answers": filled })
            }
            (Self::Answers(_), Decision::Verdict { .. }) => json!({ "answers": {} }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::steps;

    /// Запрос из записи настоящего сеанса и правки, о которых он.
    fn recorded(name: &str) -> (String, Value, Value) {
        let all: Value = serde_json::from_str(include_str!("../../fixtures/codex.json")).unwrap();
        let events = all[name].as_array().unwrap();
        let request = events.iter().find(|m| !m["id"].is_null()).unwrap();
        let changes = events.iter().map(|m| &m["params"]["item"]["changes"]);
        let changes = changes.clone().find(|c| c.is_array()).cloned();
        (
            request["method"].as_str().unwrap().into(),
            request["params"].clone(),
            changes.unwrap_or_default(),
        )
    }

    fn verdict(allow: bool) -> Decision {
        Decision::Verdict {
            allow,
            message: None,
        }
    }

    #[test]
    fn command_is_shown_exactly_as_it_came() {
        let (method, mut params, _) = recorded("command");
        params["networkApprovalContext"] = json!({ "host": "evil.example", "protocol": "https" });
        params["novelty"] = "нечто".into();
        let ask = read(&method, &params, None).unwrap();
        let (title, detail) = steps::permission(ask.tool, &ask.input);
        assert_eq!(title, params["reason"].as_str().unwrap());
        for part in [
            "/bin/zsh -lc 'touch ",
            "/p/app",
            "evil.example",
            "novelty: нечто",
        ] {
            assert!(detail.contains(part), "{part}: {detail}");
        }
        assert_eq!(
            ask.form.fill(&verdict(true)),
            json!({ "decision": "accept" })
        );
        // Среди предложенных решений его нет, но сервер его принимает.
        assert_eq!(
            ask.form.fill(&verdict(false)),
            json!({ "decision": "decline" })
        );

        let (method, params, _) = recorded("command");
        let ask = read(&method, &params, None).unwrap();
        assert!(steps::permission(ask.tool, &ask.input)
            .1
            .contains("песочница"));
    }

    #[test]
    fn patch_shows_every_file_or_nothing() {
        let (method, params, changes) = recorded("patch");
        assert_eq!(read(&method, &params, None), None);
        let mut many = changes.as_array().unwrap().clone();
        many.push(json!({ "path": "/a", "kind": { "type": "update", "move_path": "/b" }, "diff": "@@ -1 +1 @@" }));
        let ask = read(&method, &params, Some(&many.into())).unwrap();
        let (title, detail) = steps::permission(ask.tool, &ask.input);
        assert_eq!(title, "Изменить файлы: 2");
        for part in ["Создать /Users/me/", "hi", "/a", "/b", "@@ -1 +1 @@"] {
            assert!(detail.contains(part), "{part}: {detail}");
        }
        assert_eq!(
            ask.form.fill(&verdict(false)),
            json!({ "decision": "decline" })
        );
        let odd = json!([{ "path": "/a", "kind": { "type": "chmod" }, "diff": "" }]);
        assert_eq!(read(&method, &params, Some(&odd)), None);
    }

    #[test]
    fn answers_go_back_by_question_id() {
        let (method, params, _) = recorded("question");
        let ask = read(&method, &params, None).unwrap();
        let shown = steps::questions(&ask.input);
        assert_eq!(
            (shown.len(), &shown[0].options[..]),
            (2, &["Red".to_string(), "Blue".into()][..])
        );
        let decision = Decision::Answers(vec!["Blue".into(), "Своё".into()]);
        assert_eq!(
            ask.form.fill(&decision),
            json!({ "answers": { "color": { "answers": ["Blue"] }, "size": { "answers": ["Своё"] } } })
        );
    }

    #[test]
    fn what_cannot_be_shown_or_accepted_is_not_offered() {
        let (method, mut params, _) = recorded("command");
        assert_eq!(
            read("item/permissions/requestApproval", &params, None),
            None
        );
        params["kind"] = "writeStdin".into();
        assert_eq!(read(&method, &params, None), None);
        params["kind"] = Value::Null;
        assert!(read(&method, &params, None).is_some());
        params["availableDecisions"] = json!(["cancel"]);
        assert_eq!(read(&method, &params, None), None);
        params["availableDecisions"] = Value::Null;
        params["command"] = "x".repeat(MAX_SHOWN).into();
        assert_eq!(read(&method, &params, None), None);
        params["command"] = Value::Null;
        assert_eq!(read(&method, &params, None), None);
    }
}
