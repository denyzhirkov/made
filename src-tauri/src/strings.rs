//! Язык бэкенда и тексты уведомлений. Строки окна лежат в `src/strings.ts` и `src/strings.en.ts`.

use std::sync::atomic::{AtomicBool, Ordering};

use crate::domain::{Phase, WaitReason};

/// Язык выбирает окно и сообщает при каждой загрузке. До этого показывать нечего.
static ENGLISH: AtomicBool = AtomicBool::new(false);

pub fn set_english(on: bool) {
    ENGLISH.store(on, Ordering::Relaxed);
}

pub fn english() -> bool {
    ENGLISH.load(Ordering::Relaxed)
}

pub fn t(ru: &'static str, en: &'static str) -> &'static str {
    if english() {
        en
    } else {
        ru
    }
}

/// `format!` на выбранном языке: сначала русский образец, потом английский.
macro_rules! say {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if crate::strings::english() {
            format!($en $(, $arg)*)
        } else {
            format!($ru $(, $arg)*)
        }
    };
}
pub(crate) use say;

pub fn notification(phase: Phase) -> Option<&'static str> {
    Some(match phase {
        Phase::Waiting(WaitReason::Permission) => t("Ждёт разрешения", "Waiting for permission"),
        Phase::Waiting(WaitReason::Answer) => t("Ждёт ответа", "Waiting for an answer"),
        Phase::Waiting(WaitReason::Dialog) => {
            t("Открыт диалог, нужен ты", "A dialog is open and needs you")
        }
        Phase::Waiting(WaitReason::Unspecified) => t("Ждёт тебя", "Waiting for you"),
        Phase::Done | Phase::Idle => t("Готово, нужно посмотреть", "Done, take a look"),
        Phase::Failed => t("Сессия упала", "The session crashed"),
        Phase::Working | Phase::Stopped | Phase::Unknown => return None,
    })
}
