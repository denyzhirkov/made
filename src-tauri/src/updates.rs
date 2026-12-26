//! Новые версии MADE из релизов на GitHub. Проверяет сам, ставит только по нажатию.

use std::{
    io::ErrorKind,
    path::Path,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::Serialize;
use tauri::{
    async_runtime::{spawn, spawn_blocking},
    AppHandle, Emitter, Manager,
};
use tauri_plugin_updater::{Error as Problem, Update, UpdaterExt};
use tokio::{sync::Mutex as Turn, time::sleep};

use crate::{
    error::Result,
    monitor::{now_ms, Monitor},
    strings::t,
};

pub const RELEASES: &str = "https://github.com/denyzhirkov/made/releases/latest";
const EVENT: &str = "update";
/// Даём окну открыться, а сети подняться после входа в систему.
const LAUNCH: Duration = Duration::from_secs(15);
/// Во сне Mac таймеры стоят, поэтому часто смотрим на часы, а не ждём сутки одним куском.
const TICK: Duration = Duration::from_secs(10 * 60);
const EVERY: u64 = 24 * 60 * 60 * 1000;
/// Если GitHub не ответил.
const RETRY: u64 = 60 * 60 * 1000;
const CONNECT: Duration = Duration::from_secs(15);
/// Столько можно ждать описание версии целиком или следующий кусок файла.
const SILENCE: Duration = Duration::from_secs(30);
/// Описание приходит из сети, окну незачем показывать его без конца.
const MAX_NOTES: usize = 4000;

/// `Update` в `src/api.ts`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum State {
    Nothing,
    Available { version: String, notes: String },
    Loading { done: f64 },
    Failed { message: String },
}

pub struct Updates {
    state: Mutex<State>,
    /// Проверка, скачивание и установка идут по одной.
    flight: Turn<Flight>,
}

#[derive(Default)]
struct Flight {
    update: Option<Update>,
    /// Скачано, и подпись сошлась. Ждёт, когда можно будет перезапуститься.
    package: Option<Arc<Vec<u8>>>,
    last: Option<Attempt>,
}

#[derive(Clone, Copy)]
struct Attempt {
    at: i64,
    answered: bool,
}

/// Часы могли перевести и назад, поэтому важен только размер разницы.
fn is_due(last: Option<Attempt>, now: i64) -> bool {
    last.map_or(true, |last| {
        now.abs_diff(last.at) >= if last.answered { EVERY } else { RETRY }
    })
}

fn available(update: &Update) -> State {
    State::Available {
        version: update.version.clone(),
        notes: update
            .body
            .iter()
            .flat_map(|notes| notes.trim().chars())
            .take(MAX_NOTES)
            .collect(),
    }
}

impl Updates {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(State::Nothing),
            flight: Turn::default(),
        }
    }

    pub fn state(&self) -> State {
        self.state.lock().expect("поток обновления упал").clone()
    }

    fn show(&self, app: &AppHandle, state: State) {
        *self.state.lock().expect("поток обновления упал") = state.clone();
        let _ = app.emit(EVENT, state);
    }
}

/// Сборка для разработки сама в сеть не ходит.
pub fn start(app: AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    spawn(async move {
        sleep(LAUNCH).await;
        loop {
            let last = app.state::<Updates>().flight.lock().await.last;
            if app.state::<Monitor>().settings().check_updates && is_due(last, now_ms()) {
                if let Err(e) = check(&app).await {
                    eprintln!("новая версия не проверена: {}", e.message);
                }
            }
            sleep(TICK).await;
        }
    });
}

/// Ошибку получает только тот, кто просил: найденная раньше версия остаётся на месте.
pub async fn check(app: &AppHandle) -> Result<State> {
    let updates = app.state::<Updates>();
    if let loading @ State::Loading { .. } = updates.state() {
        return Ok(loading);
    }
    let mut flight = updates.flight.lock().await;
    let found = ask(app).await;
    flight.last = Some(Attempt {
        at: now_ms(),
        answered: !matches!(&found, Err(Problem::Reqwest(_))),
    });
    let found = found.map_err(|e| explain(&e))?;
    let signature = |update: &Option<Update>| update.as_ref().map(|u| u.signature.clone());
    if signature(&found) != signature(&flight.update) {
        flight.package = None;
    }
    updates.show(app, found.as_ref().map_or(State::Nothing, available));
    flight.update = found;
    Ok(updates.state())
}

async fn ask(app: &AppHandle) -> std::result::Result<Option<Update>, Problem> {
    let updater = app
        .updater_builder()
        .timeout(SILENCE)
        .configure_client(|client| client.connect_timeout(CONNECT).read_timeout(SILENCE))
        .build()?;
    updater.check().await
}

/// Готова ли новая версия к установке. Если нет, причина уже в состоянии.
pub async fn download(app: &AppHandle) -> bool {
    let updates = app.state::<Updates>();
    let mut flight = updates.flight.lock().await;
    let Some(update) = flight.update.clone() else {
        return false;
    };
    if flight.package.is_none() {
        updates.show(app, State::Loading { done: 0. });
        match fetch(app, &update).await {
            Ok(package) => flight.package = Some(Arc::new(package)),
            Err(message) => {
                updates.show(app, State::Failed { message });
                return false;
            }
        }
    }
    updates.show(app, available(&update));
    true
}

async fn fetch(app: &AppHandle, update: &Update) -> std::result::Result<Vec<u8>, String> {
    let exe = tauri::process::current_binary(&app.env()).map_err(|e| e.to_string())?;
    if let Some(reason) = immovable(&exe) {
        return Err(reason.into());
    }
    let (mut got, mut shown) = (0, 0);
    let on_chunk = |size: usize, total: Option<u64>| {
        got += size as u64;
        let percent = (got * 100 / total.unwrap_or(u64::MAX).max(1)).min(100);
        if percent != shown {
            shown = percent;
            let done = percent as f64 / 100.;
            app.state::<Updates>().show(app, State::Loading { done });
        }
    };
    let package = update.download(on_chunk, || {}).await;
    package.map_err(|e| explain(&e))
}

/// Ставит скачанное и перезапускает MADE. Возвращается, только если этого не произошло:
/// с ошибкой, если сейчас нельзя, иначе причина в состоянии.
pub async fn install(app: &AppHandle) -> Result<()> {
    let updates = app.state::<Updates>();
    let flight = updates.flight.lock().await;
    let (Some(update), Some(package)) = (flight.update.clone(), flight.package.clone()) else {
        return Err(t(
            "Сначала скачай новую версию",
            "Download the new version first",
        )
        .into());
    };
    let app = app.clone();
    // Не в главном потоке: только так перезапуск проходит через `RunEvent::Exit`.
    spawn_blocking(move || {
        let monitor = app.state::<Monitor>();
        let Some(_quiet) = monitor.quiet() else {
            return Err(t(
                "Подожди, пока уйдёт ответ или задача, и нажми ещё раз",
                "Wait until your reply or task is sent, then try again",
            )
            .into());
        };
        if let Err(e) = update.install(&*package) {
            let message = explain(&e);
            app.state::<Updates>().show(&app, State::Failed { message });
            return Ok(());
        }
        app.restart()
    })
    .await?
}

fn move_first() -> &'static str {
    t(
        "MADE запущена из папки, где её нельзя заменить. Перенеси её в «Программы» и открой оттуда",
        "MADE is running from a folder where it can't be replaced. Move it to Applications and open it from there",
    )
}

/// Почему эту копию заменить нельзя. Без пакета `.app` установка заменила бы папку сборки.
fn immovable(exe: &Path) -> Option<&'static str> {
    let bundle = exe.ancestors().nth(3);
    if !bundle.is_some_and(|b| b.extension().is_some_and(|e| e == "app")) {
        return Some(t(
            "Эта копия собрана для разработки и сама не обновляется",
            "This is a development build, it doesn't update itself",
        ));
    }
    // Скачанное и не перенесённое приложение macOS запускает из временного места только для чтения.
    exe.components()
        .any(|c| c.as_os_str() == "AppTranslocation")
        .then(move_first)
}

// Tauri и так требует Rust новее заявленного в Cargo.toml.
#[allow(clippy::incompatible_msrv)]
fn explain(problem: &Problem) -> String {
    match problem {
        Problem::Reqwest(e) if !e.is_decode() => t(
            "GitHub не отвечает. Проверь интернет",
            "GitHub isn't responding. Check your connection",
        ),
        Problem::ReleaseNotFound | Problem::Reqwest(_) | Problem::Serialization(_) => t(
            "На GitHub нет понятного описания последней версии",
            "GitHub has no readable description of the latest version",
        ),
        Problem::Minisign(_)
        | Problem::Base64(_)
        | Problem::SignatureUtf8(_)
        | Problem::SignedVersionMismatch { .. }
        | Problem::MissingSignedVersion => t(
            "Подпись новой версии не сошлась, поэтому она не установлена",
            "The new version's signature doesn't match, so it was not installed",
        ),
        Problem::Io(e) if e.kind() == ErrorKind::ReadOnlyFilesystem => move_first(),
        Problem::Io(e) if e.kind() == ErrorKind::PermissionDenied => t(
            "macOS не дала заменить приложение",
            "macOS didn't allow the app to be replaced",
        ),
        other => return other.to_string(),
    }
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn checks_at_launch_then_daily_and_sooner_after_a_failure() {
        const HOUR: i64 = RETRY as i64;
        let due = |answered, passed| {
            is_due(
                Some(Attempt {
                    at: 100 * HOUR,
                    answered,
                }),
                100 * HOUR + passed,
            )
        };
        assert!(is_due(None, 0));
        assert!(!due(true, 23 * HOUR) && due(true, 24 * HOUR));
        assert!(!due(false, HOUR - 1) && due(false, HOUR));
        // Часы перевели назад: ждать, пока они догонят прежнее время, не нужно.
        assert!(!due(true, -HOUR) && due(true, -30 * HOUR));
    }

    #[test]
    fn states_match_the_contract() {
        let available = State::Available {
            version: "0.3.0".into(),
            notes: "a".into(),
        };
        assert_eq!(json!(State::Nothing), json!({ "kind": "nothing" }));
        assert_eq!(
            json!(available),
            json!({ "kind": "available", "version": "0.3.0", "notes": "a" })
        );
        assert_eq!(
            json!(State::Loading { done: 0.5 }),
            json!({ "kind": "loading", "done": 0.5 })
        );
        assert_eq!(
            json!(State::Failed {
                message: "m".into()
            }),
            json!({ "kind": "failed", "message": "m" })
        );
    }

    #[test]
    fn only_a_real_bundle_in_its_own_place_can_be_replaced() {
        let fixed = |path: &str| immovable(Path::new(path)).is_some();
        assert!(!fixed("/Applications/MADE.app/Contents/MacOS/made"));
        assert!(!fixed("/Users/a/Applications/MADE.app/Contents/MacOS/made"));
        assert!(fixed("/Users/a/made/src-tauri/target/release/made"));
        assert!(fixed(
            "/private/var/folders/x/T/AppTranslocation/1-2/d/MADE.app/Contents/MacOS/made"
        ));
    }

    #[test]
    fn a_broken_signature_and_a_read_only_place_are_named() {
        let wrong = Problem::SignedVersionMismatch {
            signed: "0.2.0".into(),
            announced: "9.0.0".into(),
        };
        assert!(explain(&wrong).starts_with("Подпись"));
        // Плагин оборачивает ошибку системы, остаётся только её вид.
        let read_only = std::io::Error::new(ErrorKind::ReadOnlyFilesystem, "x");
        assert_eq!(explain(&Problem::Io(read_only)), move_first());
    }
}
