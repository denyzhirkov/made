//! Команды окна. Контракт описан в `src/api.ts`.
//! `(async)` стоит там, где команда ждёт процесс или человека.

use crate::strings::{say, t};
use std::{path::PathBuf, process::Command, sync::Arc};

use serde::Deserialize;
use serde_json::Value;
use tauri::{
    async_runtime::spawn_blocking,
    ipc::{Channel, InvokeResponseBody},
    AppHandle, State,
};
use tauri_plugin_dialog::DialogExt;
use tokio::sync::oneshot;

use crate::{
    attachments::{self, Found, Pasted},
    domain::{Project, Provider},
    error::{no_model, Result},
    hook_settings::Plan,
    models::{Id, Models, Overview},
    monitor::{Monitor, Snapshot},
    terminal::Terminals,
    updates::{self, Updates},
    voice::Voice,
};

#[tauri::command(async)]
pub fn snapshot(monitor: State<Monitor>) -> Snapshot {
    monitor.snapshot()
}

#[tauri::command]
pub fn mark_reviewed(monitor: State<Monitor>, id: &str) -> Result<Snapshot> {
    monitor.mark_reviewed(id)
}

#[tauri::command]
pub fn set_language(language: &str) {
    crate::strings::set_english(language == "en");
}

#[tauri::command(async)]
pub fn set_claude_path(monitor: State<Monitor>, path: &str) -> Result<()> {
    monitor.set_claude_path(path)
}

#[tauri::command(async)]
pub fn pick_project(app: AppHandle, monitor: State<Monitor>) -> Result<Option<Project>> {
    let Some(folder) = app
        .dialog()
        .file()
        .set_title(t("Папка проекта", "Project folder"))
        .set_can_create_directories(true)
        .blocking_pick_folder()
    else {
        return Ok(None);
    };
    let path = folder.into_path()?;
    monitor.add_project(&path.to_string_lossy()).map(Some)
}

#[tauri::command]
pub fn remove_project(monitor: State<Monitor>, path: &str) -> Result<()> {
    monitor.remove_project(path)
}

#[tauri::command(async)]
pub fn start_task(
    monitor: State<Monitor>,
    project_path: &str,
    prompt: &str,
    provider: Provider,
    keep: bool,
) -> Result<String> {
    monitor.start_task(project_path, prompt, provider, keep)
}

#[tauri::command(async)]
pub fn take_files(pasted: State<Pasted>, paths: Vec<PathBuf>) -> Found {
    pasted.take(paths)
}

#[tauri::command]
pub async fn paste_files(app: AppHandle, pasted: State<'_, Pasted>) -> Result<Found> {
    let (send, found) = oneshot::channel();
    // AppKit читает буфер в главном потоке, а перекодировать большой снимок там нельзя: окно замрёт.
    app.run_on_main_thread(move || {
        let _ = send.send(attachments::read_clipboard());
    })?;
    let (found, pasted) = (found.await?, pasted.inner().clone());
    spawn_blocking(move || pasted.save(found)).await?
}

#[tauri::command(async)]
pub fn stop_session(monitor: State<Monitor>, short_id: &str) -> Result<()> {
    monitor.stop(short_id)
}

#[tauri::command]
pub fn hide_sessions(monitor: State<Monitor>, ids: Vec<String>) -> Result<()> {
    monitor.hide(&ids)
}

#[tauri::command(async)]
pub fn decide(
    monitor: State<Monitor>,
    ask_id: &str,
    allow: bool,
    message: Option<&str>,
) -> Result<()> {
    monitor.decide(ask_id, allow, message)
}

#[tauri::command(async)]
pub fn answer(monitor: State<Monitor>, ask_id: &str, answers: Vec<String>) -> Result<()> {
    monitor.answer(ask_id, &answers)
}

/// Разбираем сами: ошибку разбора Tauri вернул бы не как `ApiError`.
#[tauri::command(async)]
pub fn set_settings(monitor: State<Monitor>, change: Value, consent: bool) -> Result<()> {
    monitor.set_settings(&change, consent)
}

#[tauri::command(async)]
pub fn plan_hooks(monitor: State<Monitor>, install: bool) -> Result<Plan> {
    monitor.plan_hooks(install)
}

#[tauri::command(async)]
pub fn apply_hooks(monitor: State<Monitor>, install: bool, diff: &str) -> Result<String> {
    monitor.apply_hooks(install, diff)
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Target {
    Session { short_id: String },
    Trust { project_path: String },
}

#[tauri::command(async)]
pub fn open_terminal(
    monitor: State<Monitor>,
    terminals: State<Terminals>,
    target: Target,
    cols: u16,
    rows: u16,
    channel: Channel<InvokeResponseBody>,
) -> Result<u32> {
    let (program, viewer) = match target {
        Target::Session { short_id } => (monitor.attach(&short_id)?, Some(monitor.view(&short_id))),
        Target::Trust { project_path } => (monitor.trust(&project_path)?, None),
    };
    terminals.open(&program, cols, rows, move |data| {
        // Живёт вместе с терминалом.
        let _ = &viewer;
        let _ = channel.send(InvokeResponseBody::Raw(data));
    })
}

/// Не `(async)`: параллельные вызовы перепутали бы порядок клавиш.
#[tauri::command]
pub fn write_terminal(terminals: State<Terminals>, id: u32, data: &str) {
    terminals.write(id, data)
}

#[tauri::command]
pub fn resize_terminal(terminals: State<Terminals>, id: u32, cols: u16, rows: u16) -> Result<()> {
    terminals.resize(id, cols, rows)
}

#[tauri::command]
pub fn close_terminal(terminals: State<Terminals>, id: u32) {
    terminals.close(id)
}

/// Голос ждёт человека и распознавание долго, а потоки команд нужны и серверу хуков.
/// Заодно паника внутри становится обычной ошибкой.
async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    spawn_blocking(work).await.unwrap_or_else(|_| {
        Err(t(
            "Голосовой ввод сломался, попробуй ещё раз",
            "Voice input broke, try again",
        )
        .into())
    })
}

#[tauri::command]
pub fn voice(models: State<Arc<Models>>) -> Overview {
    models.overview()
}

#[tauri::command]
pub async fn choose_voice(models: State<'_, Arc<Models>>, id: Option<Id>) -> Result<()> {
    let models = models.inner().clone();
    background(move || models.choose(id)).await
}

#[tauri::command]
pub async fn cancel_voice_download(models: State<'_, Arc<Models>>) -> Result<()> {
    let models = models.inner().clone();
    background(move || {
        models.cancel();
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn remove_voice_model(models: State<'_, Arc<Models>>, id: Id) -> Result<()> {
    let models = models.inner().clone();
    background(move || models.remove(id)).await
}

#[tauri::command]
pub async fn start_recording(
    models: State<'_, Arc<Models>>,
    voice: State<'_, Arc<Voice>>,
) -> Result<()> {
    if !models.any_ready() {
        return Err(no_model());
    }
    let voice = voice.inner().clone();
    background(move || voice.start()).await
}

#[tauri::command]
pub async fn stop_recording(voice: State<'_, Arc<Voice>>) -> Result<String> {
    let voice = voice.inner().clone();
    background(move || voice.stop()).await
}

#[tauri::command]
pub async fn cancel_recording(voice: State<'_, Arc<Voice>>) -> Result<()> {
    let voice = voice.inner().clone();
    background(move || {
        voice.cancel();
        Ok(())
    })
    .await
}

fn open(url: &str) -> Result<bool> {
    Ok(Command::new("/usr/bin/open").arg(url).status()?.success())
}

#[tauri::command(async)]
pub fn open_microphone_settings() -> Result<()> {
    if !open("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")? {
        return Err(t("Не удалось открыть настройки. Нужен раздел «Конфиденциальность и безопасность», «Микрофон»", "Couldn't open settings. Go to Privacy & Security, then Microphone").into());
    }
    Ok(())
}

#[tauri::command]
pub fn update_state(updates: State<Updates>) -> updates::State {
    updates.state()
}

#[tauri::command]
pub async fn check_updates(app: AppHandle) -> Result<updates::State> {
    updates::check(&app).await
}

#[tauri::command]
pub async fn download_update(app: AppHandle) -> bool {
    updates::download(&app).await
}

#[tauri::command]
pub async fn install_update(app: AppHandle) -> Result<()> {
    updates::install(&app).await
}

/// Адрес свой, а не из описания версии: оно пришло из сети.
#[tauri::command(async)]
pub fn open_releases() -> Result<()> {
    if !open(updates::RELEASES)? {
        return Err(say!(
            "Не удалось открыть {}",
            "Couldn't open {}",
            updates::RELEASES
        )
        .into());
    }
    Ok(())
}
