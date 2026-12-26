use crate::strings::t;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    Untrusted,
    NoMicrophone,
    /// Ни одной модели распознавания ещё нет.
    NoModel,
    /// Параметры отключают запросы разрешений, а человек ещё не согласился.
    Bypass,
    Other,
}

/// Ошибка команды в том виде, в каком её получает окно (`ApiError` в `src/api.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Error {
    pub code: Code,
    pub message: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl<T: ToString> From<T> for Error {
    fn from(message: T) -> Self {
        Self {
            code: Code::Other,
            message: message.to_string(),
        }
    }
}

pub fn bypass() -> Error {
    Error {
        code: Code::Bypass,
        message: t(
            "С этими параметрами Claude Code не спрашивает разрешений",
            "With these parameters Claude Code doesn't ask for permissions",
        )
        .into(),
    }
}

pub fn no_model() -> Error {
    Error {
        code: Code::NoModel,
        message: t(
            "Сначала нужно скачать модель распознавания",
            "Download a speech model first",
        )
        .into(),
    }
}
