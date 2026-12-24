//! Настройки поведения, `Settings` в `src/api.ts`.

use crate::strings::{english, say};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::Result;

pub const MAX_HANDOVER: i64 = 60;

/// Новое поле добавляется сюда: сохранённым настройкам без него достанется значение
/// по умолчанию.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    pub handover_minutes: i64,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            handover_minutes: 3,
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
        assert_eq!(json!(Settings::default()), json!({ "handoverMinutes": 3 }));
    }

    #[test]
    fn minutes_agree_with_the_number() {
        let text = |handover_minutes| Settings { handover_minutes }.handover_text();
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
