//! Настройки поведения, `Settings` в `src/api.ts`.

use crate::strings::{english, say};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{domain::Provider, error::Result};

pub const MAX_HANDOVER: i64 = 60;

/// Новое поле добавляется сюда: сохранённым настройкам без него достанется значение
/// по умолчанию.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub handover_minutes: i64,
    /// Спрашивать ли GitHub о новой версии без просьбы.
    pub check_updates: bool,
    /// Параметры запуска новых задач, как в командной строке.
    pub claude_args: String,
    pub codex_args: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            handover_minutes: 3,
            check_updates: true,
            claude_args: String::new(),
            codex_args: String::new(),
        }
    }
}

impl Settings {
    /// Единственный вход для значений из окна и из базы.
    pub fn parse(value: Value) -> Result<Self> {
        let settings: Self = serde_json::from_value(value)
            .map_err(|e| say!("Не понимаю настройки: {e}", "Can't parse settings: {e}"))?;
        if !(1..=MAX_HANDOVER).contains(&settings.handover_minutes) {
            return Err(say!(
                "Нужно целое число минут от 1 до {MAX_HANDOVER}",
                "Enter a whole number of minutes from 1 to {MAX_HANDOVER}"
            )
            .into());
        }
        Ok(settings)
    }

    /// Те же настройки с другими значениями присланных полей.
    pub fn with(&self, change: &Value) -> Result<Self> {
        let mut all = serde_json::json!(self);
        if let (Some(all), Some(change)) = (all.as_object_mut(), change.as_object()) {
            all.extend(change.clone());
        }
        Self::parse(all)
    }

    pub fn args(&self, provider: Provider) -> &str {
        match provider {
            Provider::Claude => &self.claude_args,
            Provider::Codex => &self.codex_args,
        }
    }

    pub fn handover_ms(&self) -> i64 {
        self.handover_minutes * 60_000
    }

    /// «до 1 минуты», «до 3 минут».
    pub fn handover_text(&self) -> String {
        let n = self.handover_minutes;
        if english() {
            return format!("up to {n} min");
        }
        let word = if n % 10 == 1 && n % 100 != 11 {
            "минуты"
        } else {
            "минут"
        };
        format!("до {n} {word}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_whole_minutes_in_bounds_are_accepted() {
        let minutes = |v: Value| Settings::parse(json!({ "handoverMinutes": v }));
        for ok in [1, 3, 60] {
            assert_eq!(minutes(json!(ok)).unwrap().handover_minutes, ok);
        }
        for bad in [
            json!(0),
            json!(61),
            json!(-1),
            json!(2.5),
            json!("3"),
            json!(null),
        ] {
            assert!(minutes(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(Settings::parse(json!({})).unwrap(), Settings::default());
        assert_eq!(Settings::default().handover_minutes, 3);
        assert_eq!(
            json!(Settings::default()),
            json!({ "handoverMinutes": 3, "checkUpdates": true, "claudeArgs": "", "codexArgs": "" })
        );
    }

    #[test]
    fn settings_saved_by_an_older_version_get_defaults() {
        let old = Settings::parse(json!({ "handoverMinutes": 10 })).unwrap();
        assert!(old.check_updates && old.handover_minutes == 10);
        assert_eq!((&*old.claude_args, &*old.codex_args), ("", ""));
    }

    #[test]
    fn a_change_keeps_the_other_fields() {
        let off = Settings::default()
            .with(&json!({ "checkUpdates": false }))
            .unwrap();
        let both = off.with(&json!({ "handoverMinutes": 7 })).unwrap();
        assert!(!both.check_updates && both.handover_minutes == 7);
        assert!(off.with(&json!({ "checkUpdates": 1 })).is_err());
    }

    #[test]
    fn minutes_agree_with_the_number() {
        let text = |handover_minutes| {
            let settings = Settings {
                handover_minutes,
                ..Settings::default()
            };
            settings.handover_text()
        };
        let got = [1, 2, 3, 5, 11, 21, 60].map(text);
        assert_eq!(
            got,
            [
                "до 1 минуты",
                "до 2 минут",
                "до 3 минут",
                "до 5 минут",
                "до 11 минут",
                "до 21 минуты",
                "до 60 минут"
            ]
        );
    }
}
