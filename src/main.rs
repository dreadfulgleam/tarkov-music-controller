#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod media;
mod parser;
mod tray;
mod updater;
mod watcher;

use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use tray_icon::menu::MenuEvent;
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, MSG, PostQuitMessage, PostThreadMessageW, TranslateMessage,
    WM_APP,
};

use crate::config::AppConfig;
use crate::media::{SmartMediaController, WindowsMediaBackend};
use crate::tray::{TrayAction, TrayController};
use crate::updater::UpdateCheckResult;
use crate::watcher::{LogWatcherHandle, WatcherEvent, spawn_log_watcher};

const WM_APP_WAKE: u32 = WM_APP + 1;

enum AppEvent {
    MenuClicked(tray_icon::menu::MenuId),
    UpdateChecked {
        result: UpdateCheckResult,
        manual: bool,
    },
}

#[derive(Clone, Copy)]
struct UiWaker {
    thread_id: u32,
}

impl UiWaker {
    fn current_thread() -> Self {
        let thread_id = unsafe { GetCurrentThreadId() };
        Self { thread_id }
    }

    fn wake(&self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

struct ComGuard;

impl ComGuard {
    fn init() -> Self {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        Self
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        unsafe {
            CoUninitialize();
        }
    }
}

fn main() {
    let _com = ComGuard::init();

    let config_path = AppConfig::default_config_path();
    let mut config = init_config(&config_path, tray::prompt_first_run_update_check);

    println!(
        "Tarkov Music Controller v{} starting. Config: {}",
        updater::CURRENT_VERSION,
        config_path.display()
    );

    let mut media_ctrl = SmartMediaController::new(WindowsMediaBackend::new(), config.enabled);
    let mut in_raid_source: Option<String> = None;

    let initial_status = if config.enabled {
        "Menu (Idle)"
    } else {
        "Disabled"
    };

    let mut tray_ctrl = match TrayController::new(&config, initial_status) {
        Ok(ctrl) => ctrl,
        Err(err) => {
            eprintln!("Fatal: {err}");
            return;
        }
    };

    let waker = UiWaker::current_thread();
    let (app_tx, app_rx) = mpsc::channel::<AppEvent>();

    {
        let menu_tx = Mutex::new(app_tx.clone());
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            if let Ok(tx) = menu_tx.lock() {
                let _ = tx.send(AppEvent::MenuClicked(event.id));
            }
            waker.wake();
        })));
    }

    let (watcher_tx, watcher_rx) = mpsc::channel::<WatcherEvent>();
    let watcher_handle = spawn_log_watcher(config.watched_sources(), watcher_tx, move || {
        waker.wake();
    });

    if config.auto_check_updates {
        spawn_update_check(config.github_repo.clone(), false, app_tx.clone(), waker);
    }

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        while let Ok(watcher_event) = watcher_rx.try_recv() {
            handle_watcher_event(
                watcher_event,
                &mut media_ctrl,
                &mut in_raid_source,
                &tray_ctrl,
            );
        }

        while let Ok(app_event) = app_rx.try_recv() {
            match app_event {
                AppEvent::UpdateChecked { result, manual } => {
                    println!("Update check finished: {result:?}");
                    tray_ctrl.apply_update_result(&result);

                    if manual && let UpdateCheckResult::UpdateAvailable { release_url, .. } = result
                    {
                        let _ = updater::open_in_browser(&release_url);
                    }
                }

                AppEvent::MenuClicked(menu_id) => {
                    if let Some(action) = tray_ctrl.resolve_action(&menu_id) {
                        handle_tray_action(
                            action,
                            &mut config,
                            &config_path,
                            &mut media_ctrl,
                            &mut tray_ctrl,
                            &watcher_handle,
                            in_raid_source.as_deref(),
                            &app_tx,
                            waker,
                        );
                    }
                }
            }
        }
    }

    watcher_handle.shutdown();
}

#[allow(clippy::too_many_arguments)]
fn handle_tray_action(
    action: TrayAction,
    config: &mut AppConfig,
    config_path: &Path,
    media_ctrl: &mut SmartMediaController<WindowsMediaBackend>,
    tray_ctrl: &mut TrayController,
    watcher_handle: &LogWatcherHandle,
    in_raid_source: Option<&str>,
    app_tx: &Sender<AppEvent>,
    waker: UiWaker,
) {
    match action {
        TrayAction::ToggleEnabled(enabled) => {
            config.enabled = enabled;
            media_ctrl.set_enabled(enabled);
            let _ = config.save(config_path);
            refresh_tray_status(tray_ctrl, enabled, in_raid_source);
            println!("Auto pause/resume enabled = {enabled}");
        }
        TrayAction::ToggleAutoUpdate(auto_check) => {
            config.auto_check_updates = auto_check;
            let _ = config.save(config_path);
            println!("Auto-check updates = {auto_check}");
        }
        TrayAction::AddCustomPath => {
            if let Some(folder) = tray::pick_custom_logs_folder()
                && config.add_custom_path(folder.clone())
            {
                let _ = config.save(config_path);
                apply_config_sources(config, tray_ctrl, watcher_handle, in_raid_source);
                println!("Added custom logs folder: {}", folder.display());
            }
        }
        TrayAction::RemoveCustomPath(index) => {
            if config.remove_custom_path_at(index) {
                let _ = config.save(config_path);
                apply_config_sources(config, tray_ctrl, watcher_handle, in_raid_source);
                println!("Removed custom logs folder at index {index}");
            }
        }
        TrayAction::OpenConfigFile => {
            ensure_config_file_exists(config, config_path);
            let _ = open::that(config_path);
        }
        TrayAction::ReloadConfig => match AppConfig::load_or_create(config_path) {
            Ok(reloaded) => {
                *config = reloaded;
                media_ctrl.set_enabled(config.enabled);
                apply_config_sources(config, tray_ctrl, watcher_handle, in_raid_source);
                refresh_tray_status(tray_ctrl, config.enabled, in_raid_source);
                println!("Reloaded configuration from {}", config_path.display());
            }
            Err(err) => eprintln!("Failed to reload config: {err}"),
        },
        TrayAction::CheckOrOpenUpdate => {
            if let Some(url) = tray_ctrl.pending_update_url() {
                let _ = updater::open_in_browser(url);
            } else {
                tray_ctrl.set_checking_updates();
                spawn_update_check(config.github_repo.clone(), true, app_tx.clone(), waker);
            }
        }
        TrayAction::OpenGitHubRepo => {
            let url = updater::repo_page_url(&config.github_repo);
            let _ = updater::open_in_browser(&url);
        }
        TrayAction::Quit => {
            println!("Shutting down...");
            unsafe { PostQuitMessage(0) };
        }
    }
}

fn apply_config_sources(
    config: &AppConfig,
    tray_ctrl: &mut TrayController,
    watcher_handle: &LogWatcherHandle,
    in_raid_source: Option<&str>,
) {
    watcher_handle.update_sources(config.watched_sources());
    let status = current_status_text(config.enabled, in_raid_source);
    tray_ctrl.rebuild_menu(config, &status);
}

fn init_config<F>(config_path: &Path, prompt_auto_update: F) -> AppConfig
where
    F: FnOnce() -> bool,
{
    if config_path.exists() {
        return match AppConfig::load(config_path) {
            Ok(cfg) => cfg,
            Err(err) => {
                eprintln!("Config error ({err}); falling back to defaults.");
                AppConfig::default()
            }
        };
    }

    let config = AppConfig {
        auto_check_updates: prompt_auto_update(),
        ..AppConfig::default()
    };
    if let Err(err) = config.save(config_path) {
        eprintln!("Config error ({err}); continuing with in-memory settings.");
    }
    config
}

fn ensure_config_file_exists(config: &AppConfig, config_path: &Path) {
    if !config_path.exists() {
        let _ = config.save(config_path);
    }
}

fn handle_watcher_event(
    event: WatcherEvent,
    media_ctrl: &mut SmartMediaController<WindowsMediaBackend>,
    in_raid_source: &mut Option<String>,
    tray_ctrl: &TrayController,
) {
    match event {
        WatcherEvent::RaidEntered { source_label } => {
            println!("Raid entered ({source_label})");
            *in_raid_source = Some(source_label);
            match media_ctrl.on_raid_entered() {
                Ok(true) => println!("Paused active media playback."),
                Ok(false) => println!("No active media paused (already paused or disabled)."),
                Err(err) => eprintln!("Media pause error: {err}"),
            }
        }
        WatcherEvent::RaidExited { source_label } => {
            println!("Raid exited ({source_label})");
            *in_raid_source = None;
            match media_ctrl.on_raid_exited() {
                Ok(true) => println!("Resumed previously paused media playback."),
                Ok(false) => println!("No media resumed (was not paused by us or disabled)."),
                Err(err) => eprintln!("Media resume error: {err}"),
            }
        }
    }

    refresh_tray_status(
        tray_ctrl,
        media_ctrl.is_enabled(),
        in_raid_source.as_deref(),
    );
}

fn current_status_text(enabled: bool, in_raid_source: Option<&str>) -> String {
    if !enabled {
        "Disabled".to_string()
    } else if let Some(source) = in_raid_source {
        format!("In Raid ({source})")
    } else {
        "Menu (Idle)".to_string()
    }
}

fn refresh_tray_status(tray_ctrl: &TrayController, enabled: bool, in_raid_source: Option<&str>) {
    let text = current_status_text(enabled, in_raid_source);
    tray_ctrl.set_status(&text);
}

fn spawn_update_check(github_repo: String, manual: bool, app_tx: Sender<AppEvent>, waker: UiWaker) {
    let _ = thread::Builder::new()
        .name("update-checker".to_string())
        .spawn(move || {
            let result = updater::check_for_updates(&github_repo);
            let _ = app_tx.send(AppEvent::UpdateChecked { result, manual });
            waker.wake();
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn ensure_config_file_exists_does_not_overwrite_existing_file() {
        let dir = std::env::temp_dir().join("tarkov_music_controller_test_open_config");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let broken_user_toml = "enabled = tru\n";
        fs::write(&path, broken_user_toml).unwrap();

        ensure_config_file_exists(&AppConfig::default(), &path);
        assert_eq!(fs::read_to_string(&path).unwrap(), broken_user_toml);

        fs::remove_file(&path).unwrap();
        ensure_config_file_exists(&AppConfig::default(), &path);
        assert!(path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn init_config_prompts_only_on_first_run_and_persists_choice() {
        for choice in [true, false] {
            let dir = std::env::temp_dir()
                .join(format!("tarkov_music_controller_test_first_run_{choice}"));
            let _ = fs::remove_dir_all(&dir);
            let path = dir.join("config.toml");

            let mut prompt_calls = 0;
            let first = init_config(&path, || {
                prompt_calls += 1;
                choice
            });
            assert_eq!(prompt_calls, 1);
            assert_eq!(first.auto_check_updates, choice);
            assert!(path.exists());

            let second = init_config(&path, || {
                prompt_calls += 1;
                !choice
            });
            assert_eq!(prompt_calls, 1);
            assert_eq!(second.auto_check_updates, choice);

            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn init_config_does_not_prompt_or_overwrite_on_invalid_existing_config() {
        let dir = std::env::temp_dir().join("tarkov_music_controller_test_invalid_config");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");

        let broken_toml = "enabled = tru\n";
        fs::write(&path, broken_toml).unwrap();

        let mut prompt_calls = 0;
        let cfg = init_config(&path, || {
            prompt_calls += 1;
            true
        });

        assert_eq!(prompt_calls, 0);
        assert!(!cfg.auto_check_updates);
        assert_eq!(fs::read_to_string(&path).unwrap(), broken_toml);

        let _ = fs::remove_dir_all(&dir);
    }
}
