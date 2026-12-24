//! Связывает голосовой ввод с приложением: микрофон, распознавание, события окна, горячая клавиша.

use std::{path::Path, sync::Arc, thread};

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

use crate::{
    error::{no_model, Result},
    job::Job,
    models::{Choice, Models, Outside, Overview},
    monitor::Monitor,
    recorder::{self, Recorder},
    speech,
    voice::{Ports, Tape, Voice},
};

const MODELS_EVENT: &str = "voice";
const LEVEL_EVENT: &str = "voice-level";
const ENDED_EVENT: &str = "voice-ended";
const KEY_EVENT: &str = "voice-key";
const KEY: &str = "Ctrl+Alt+Space";

struct System {
    app: AppHandle,
    models: Arc<Models>,
}

impl Ports for System {
    fn allowed(&self, waiting: &dyn Fn() -> bool) -> Result<bool> {
        recorder::allowed(waiting)
    }
    fn record(&self, file: &Path) -> Result<Box<dyn Tape>> {
        Ok(Box::new(Recorder::start(file)?))
    }
    fn recognize(&self, job: &Job, samples: &[f32]) -> Result<String> {
        let model = self.models.borrow()?.ok_or_else(no_model)?;
        speech::recognize(job, &model, samples)
    }
    fn on_level(&self, level: f32) {
        let _ = self.app.emit(LEVEL_EVENT, level);
    }
    fn on_ended(&self) {
        let _ = self.app.emit(ENDED_EVENT, ());
    }
}

struct Window(AppHandle);

impl Outside for Window {
    fn save(&self, choice: Choice) -> Result<()> {
        self.0.state::<Monitor>().save_voice_choice(&choice)
    }
    fn on_change(&self, overview: Overview) {
        let _ = self.0.emit(MODELS_EVENT, overview);
    }
}

pub fn setup(app: &AppHandle, data: &Path, choice: Choice) {
    let models = Arc::new(Models::new(
        data.join("models"),
        speech::MODELS,
        choice,
        Box::new(Window(app.clone())),
    ));
    app.manage(models.clone());
    let ports = System {
        app: app.clone(),
        models,
    };
    app.manage(Arc::new(Voice::new(
        data.join("recording"),
        Box::new(ports),
    )));
    // Без клавиши голос работает от кнопки, поэтому это не повод не запускаться.
    if let Err(e) = listen_key(app) {
        eprintln!("клавиша ⌃⌥Пробел недоступна: {e}");
    }
}

fn listen_key(app: &AppHandle) -> std::result::Result<(), Box<dyn std::error::Error>> {
    app.plugin(tauri_plugin_global_shortcut::Builder::new().build())?;
    app.global_shortcut().on_shortcut(KEY, |app, _, event| {
        if event.state == ShortcutState::Pressed {
            let _ = app.emit(KEY_EVENT, ());
        }
    })?;
    Ok(())
}

/// Страница пропала или загружается заново: о записи, которую начала прежняя, она не знает.
/// Остановка записи занимает время, поэтому не на главном потоке.
pub fn page_lost(app: &AppHandle) {
    // Первая загрузка бывает раньше `setup`.
    if let Some(voice) = app.try_state::<Arc<Voice>>() {
        let voice = voice.inner().clone();
        thread::spawn(move || voice.cancel());
    }
}

/// После выхода не остаётся ни curl, ни распознавания, ни файла с голосом.
pub fn shutdown(app: &AppHandle) {
    app.state::<Arc<Models>>().kill();
    app.state::<Arc<Voice>>().cancel();
}
