mod activity;
mod attachments;
mod claude;
mod codex;
mod commands;
mod domain;
mod driver;
mod error;
mod hook_server;
mod hook_settings;
mod hooks;
mod hub;
mod job;
mod keeper;
mod launch;
mod models;
mod monitor;
mod notifier;
mod recorder;
mod settings;
mod shell_env;
mod sound;
mod speech;
mod steps;
mod store;
mod strings;
mod terminal;
mod updates;
mod voice;
mod voice_setup;
mod window;

use std::{
    fs, process,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use hub::{Config, Hub};
use monitor::Monitor;
use store::Store;
use tauri::{webview::PageLoadEvent, Manager, RunEvent, WindowEvent};
use terminal::Terminals;

static RELOADS: Mutex<Vec<Instant>> = Mutex::new(vec![]);

/// Три падения за минуту: страница падает стабильно, перезагрузка не поможет.
fn may_reload(past: &mut Vec<Instant>, now: Instant) -> bool {
    past.retain(|at| now.duration_since(*at) < Duration::from_secs(60));
    past.push(now);
    past.len() <= 3
}

pub fn run() {
    if let Some(code) = speech::run_as_helper() {
        process::exit(code);
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .manage(Terminals::default())
        .manage(updates::Updates::new())
        .invoke_handler(tauri::generate_handler![
            commands::snapshot,
            commands::mark_reviewed,
            commands::set_language,
            commands::set_claude_path,
            commands::pick_project,
            commands::remove_project,
            commands::start_task,
            commands::take_files,
            commands::paste_files,
            commands::stop_session,
            commands::hide_sessions,
            commands::decide,
            commands::answer,
            commands::set_settings,
            commands::plan_hooks,
            commands::apply_hooks,
            commands::open_terminal,
            commands::write_terminal,
            commands::resize_terminal,
            commands::close_terminal,
            commands::voice,
            commands::choose_voice,
            commands::cancel_voice_download,
            commands::remove_voice_model,
            commands::start_recording,
            commands::stop_recording,
            commands::cancel_recording,
            commands::open_microphone_settings,
            commands::update_state,
            commands::check_updates,
            commands::download_update,
            commands::install_update,
            commands::open_releases,
            window::set_panel,
            window::set_spill,
            window::set_keyboard,
        ])
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            fs::create_dir_all(&dir)?;
            let pasted = attachments::Pasted::new(&dir);
            pasted.keep_clean();
            app.manage(pasted);
            let store = Store::open(&dir.join("made.db"))?;
            let voice_choice = store.voice_choice()?;
            let config = store.hooks_config(Config::generate)?;
            let hooks_file = dir.join("hooks.json");
            hook_settings::write_session_file(
                &hooks_file,
                config.endpoint(activity::Source::Session),
            )
            .map_err(|e| e.message)?;
            let hub = Arc::new(Hub::new(config, store.load_activity()?));
            tauri::async_runtime::spawn(hook_server::serve(hub.clone()));
            let claude = claude::Claude::new(store.claude_path()?.map(Into::into), hooks_file);
            let codex = codex::Codex::new(&dir, hub.clone());
            let drivers: Vec<Box<dyn driver::Driver>> = vec![Box::new(claude), Box::new(codex)];
            app.manage(Monitor::new(store, hub, drivers)?);
            voice_setup::setup(app.handle(), &dir, voice_choice);
            window::setup(app.handle())?;
            notifier::request_permission();
            monitor::start(app.handle().clone());
            updates::start(app.handle().clone());
            Ok(())
        })
        .on_page_load(|webview, page| {
            if page.event() == PageLoadEvent::Started {
                voice_setup::page_lost(webview.app_handle());
            }
        })
        // Сам WebKit после гибели своего процесса страницу не загружает, окно осталось бы пустым.
        .on_web_content_process_terminate(|webview| {
            voice_setup::page_lost(webview.app_handle());
            // Новая страница начинает с капсулы.
            window::shrink(webview.app_handle());
            if !may_reload(&mut RELOADS.lock().unwrap(), Instant::now()) {
                return eprintln!("окно падает раз за разом, больше его не перезагружаю");
            }
            if let Err(e) = webview.reload() {
                eprintln!("окно не перезагрузилось: {e}");
            }
        })
        // Вместо закрытия панель сворачивается, иначе пропадут уведомления. Выход — Cmd+Q.
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                window::request(window.app_handle(), false);
            }
        })
        .build(tauri::generate_context!())
        .expect("не удалось запустить приложение")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                app.state::<Monitor>().shutdown();
                voice_setup::shutdown(app);
            }
            if let RunEvent::Reopen { .. } = event {
                window::request(app, true);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reloads_stop_after_three_crashes_in_a_minute() {
        let (mut past, start) = (vec![], Instant::now());
        let tries = [0, 1, 2, 3, 70].map(|s| may_reload(&mut past, start + Duration::from_secs(s)));
        assert_eq!(tries, [true, true, true, false, true]);
    }
}
