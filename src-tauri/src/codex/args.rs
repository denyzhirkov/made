//! Параметры запуска Codex. MADE говорит с его сервером, а не с командной строкой, поэтому
//! понимает только модель и настройки.

use serde_json::{Map, Value};

use crate::{
    error::{Error, Result},
    launch,
    strings::{say, t},
};

#[derive(Debug, Default, PartialEq)]
pub struct Args {
    pub model: Option<String>,
    pub config: Map<String, Value>,
}

/// Эти имена решают, у кого и о чём Codex спрашивает, в каком бы разделе ни стояли.
/// `config_file` подключает файл, в котором может быть любое из них.
const GUARDED: [&str; 7] = [
    "approval_policy",
    "approvals_reviewer",
    "approval_mode",
    "default_tools_approval_mode",
    "sandbox_mode",
    "trust_level",
    "config_file",
];
/// Разделы целиком.
const GUARDED_ROOTS: [&str; 6] = [
    "profile",
    "profiles",
    "projects",
    "auto_review",
    "computer_use",
    "browser_use",
];
/// Части имён в корне и среди `features`: новое защитное имя тоже должно попасть сюда.
const GUARDED_PARTS: [&str; 10] = [
    "approv",
    "sandbox",
    "permission",
    "hook",
    "guardian",
    "network",
    "landlock",
    "request_rule",
    "bypass",
    "full_cdp_access",
];
/// Настройки, которые ставит сам MADE.
const OWN: [&str; 1] = ["features.default_mode_request_user_input"];

pub fn read(text: &str) -> Result<Args> {
    let mut args = Args::default();
    let mut by_key = None;
    let mut words = launch::split(text)?.into_iter();
    while let Some(word) = words.next() {
        let (model, inline) = flag(&word).ok_or_else(|| unsupported(&word))?;
        let value = inline
            .map(String::from)
            .or_else(|| words.next().filter(|w| !w.starts_with('-')))
            .filter(|v| !v.is_empty())
            .ok_or_else(|| {
                Error::from(say!(
                    "Параметру {word} не хватает значения",
                    "{word} needs a value"
                ))
            })?;
        if model {
            args.model = Some(value);
            continue;
        }
        let (key, value) = setting(&value)?;
        match (key.as_str(), value) {
            ("model", Value::String(model)) => by_key = Some(model),
            ("model", _) => return Err(broken("model")),
            (_, value) => {
                args.config.insert(key, value);
            }
        }
    }
    args.model = args.model.or(by_key);
    Ok(args)
}

/// Модель это или настройка и значение, если оно в том же слове.
fn flag(word: &str) -> Option<(bool, Option<&str>)> {
    for (long, short, model) in [("--model", "-m", true), ("--config", "-c", false)] {
        if word == long || word == short {
            return Some((model, None));
        }
        if let Some(value) = word.strip_prefix(long).and_then(|w| w.strip_prefix('=')) {
            return Some((model, Some(value)));
        }
        if let Some(value) = word.strip_prefix(short) {
            return Some((model, Some(value.strip_prefix('=').unwrap_or(value))));
        }
    }
    None
}

fn unsupported(word: &str) -> Error {
    say!(
        "{word} не подходит: для Codex MADE понимает только -m (--model) и -c (--config)",
        "{word} can't be used: for Codex, MADE only supports -m (--model) and -c (--config)"
    )
    .into()
}

fn broken(setting: &str) -> Error {
    say!(
        "Не понимаю настройку «{setting}». Нужен вид ключ=значение",
        "Can't read the setting \"{setting}\". It should look like key=value"
    )
    .into()
}

fn setting(text: &str) -> Result<(String, Value)> {
    let (key, raw) = text.split_once('=').ok_or_else(|| broken(text))?;
    let (key, raw) = (key.trim(), raw.trim());
    let plain = |part: &str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || "-_".contains(c);
        !part.is_empty() && part.chars().all(ok)
    };
    if !key.split('.').all(plain) {
        return Err(broken(text));
    }
    // Так же читает значение сам Codex: `-c model=o3` пишут без кавычек.
    let parsed = toml::from_str::<toml::Table>(&format!("_x_ = {raw}"));
    let value = match parsed.ok().and_then(|mut t| t.remove("_x_")) {
        Some(value) => json(value),
        None => raw.trim_matches(|c| c == '"' || c == '\'').into(),
    };
    check(&key.split('.').collect::<Vec<_>>(), &value)?;
    Ok((key.into(), value))
}

fn json(value: toml::Value) -> Value {
    match value {
        toml::Value::String(s) => s.into(),
        toml::Value::Integer(n) => n.into(),
        toml::Value::Float(n) => n.into(),
        toml::Value::Boolean(b) => b.into(),
        toml::Value::Datetime(d) => d.to_string().into(),
        toml::Value::Array(all) => all.into_iter().map(json).collect(),
        toml::Value::Table(all) => {
            let all = all.into_iter().map(|(k, v)| (k, json(v)));
            Value::Object(all.collect())
        }
    }
}

/// Запретное имя бывает и внутри значения: `-c 'agents={a={config_file="x"}}'`.
fn check(path: &[&str], value: &Value) -> Result<()> {
    let key = path.join(".");
    // Раздел целиком стёр бы то, что ставит в нём MADE.
    if OWN
        .iter()
        .any(|own| *own == key || own.starts_with(&format!("{key}.")))
    {
        return Err(say!(
            "{key} не подходит: MADE сам меняет эту настройку. Другие в том же разделе задавай по одной, например features.имя=true",
            "{key} can't be used: MADE sets it itself. Set others in the same section one by one, for example features.name=true"
        )
        .into());
    }
    let guarded_part = |name: &&str| GUARDED_PARTS.iter().any(|part| name.contains(part));
    let near_root = match path {
        ["features", name, ..] => guarded_part(name),
        [root, ..] => GUARDED_ROOTS.contains(root) || guarded_part(root),
        [] => false,
    };
    if near_root || path.iter().any(|name| GUARDED.contains(name)) {
        let why = t(
            "от этой настройки зависит, спросит ли Codex разрешения у тебя",
            "it affects whether Codex asks you for approvals",
        );
        return Err(say!("{key} не подходит: {why}", "{key} can't be used: {why}").into());
    }
    match value {
        Value::Object(all) => all
            .iter()
            .try_for_each(|(name, value)| check(&[path, &[name.as_str()]].concat(), value)),
        Value::Array(all) => all.iter().try_for_each(|value| check(path, value)),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config(text: &str) -> Value {
        read(text).unwrap().config.into()
    }

    #[test]
    fn model_and_settings_in_every_form() {
        assert_eq!(read("").unwrap(), Args::default());
        for text in [
            "-m o3",
            "-mo3",
            "-m=o3",
            "--model o3",
            "--model=o3",
            "-c model=o3",
        ] {
            let args = read(text).unwrap();
            assert_eq!(
                (args.model.as_deref(), args.config.len()),
                (Some("o3"), 0),
                "{text}"
            );
        }
        assert_eq!(read("-m a -c model=b").unwrap().model.as_deref(), Some("a"));
        assert_eq!(
            config(
                r#"-c model_reasoning_effort="high" --config=tool_output_token_limit=5 -cweb_search='"live"' -c 'mcp_servers.a={command="x", args=["b", 1.5]}' -c hide_agent_reasoning=true"#
            ),
            json!({
                "model_reasoning_effort": "high",
                "tool_output_token_limit": 5,
                "web_search": "live",
                "mcp_servers.a": { "command": "x", "args": ["b", 1.5] },
                "hide_agent_reasoning": true,
            })
        );
        assert_eq!(
            config("-c features.memories=true"),
            json!({ "features.memories": true })
        );
        assert_eq!(
            config("-c developer_instructions='a = b'"),
            json!({ "developer_instructions": "a = b" })
        );
    }

    #[test]
    fn everything_else_is_refused() {
        for bad in [
            "привет",
            "--",
            "-a never",
            "-s danger-full-access",
            "--yolo",
            "--dangerously-bypass-approvals-and-sandbox",
            "--full-auto",
            "-p work",
            "--enable hooks",
            "--model-x o3",
            "-m",
            "-m -c",
            "-m ''",
            "-c",
            "-c model",
            "-c =1",
            "-c a..b=1",
            "-c 'a.\"b\"=1'",
            "-c model=5",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn settings_that_weaken_the_guard_are_refused() {
        for key in [
            "approval_policy=never",
            "approvals_reviewer=auto_review",
            "sandbox_mode=danger-full-access",
            "sandbox_workspace_write.network_access=true",
            "sandbox_workspace_write={network_access=true}",
            "default_permissions=x",
            "permissions.x.network.enabled=true",
            "profile=x",
            "profiles.x.model=o3",
            "projects={\"/p\"={trust_level=\"trusted\"}}",
            "hooks.PermissionRequest=[]",
            "auto_review.policy=x",
            "computer_use.default_app_access=allow",
            "browser_use={x=1}",
            "features.browser_use_full_cdp_access=true",
            "agents.a.config_file=x",
            "agents={a={config_file=\"x\"}}",
            "apps._default.default_tools_approval_mode=approve",
            "mcp_servers.a={command=\"x\", default_tools_approval_mode=\"approve\"}",
            "mcp_servers.a.tools.b.approval_mode=approve",
            "features.guardian_approval=true",
            "features.exec_permission_approvals=true",
            "features.network_proxy=true",
            "features.default_mode_request_user_input=false",
            "features={memories=true}",
        ] {
            let e = read(&format!("-c '{key}'")).unwrap_err();
            assert!(e.message.contains("не подходит"), "{key}: {e:?}");
        }
    }
}
