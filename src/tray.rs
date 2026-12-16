use std::path::PathBuf;

use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::config::AppConfig;
use crate::updater::{CURRENT_VERSION, UpdateCheckResult};

const TRAY_ICON_PNG: &[u8] = include_bytes!("../assets/icon.png");

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleEnabled(bool),
    ToggleAutoUpdate(bool),
    AddCustomPath,
    RemoveCustomPath(usize),
    OpenConfigFile,
    ReloadConfig,
    CheckOrOpenUpdate,
    OpenGitHubRepo,
    Quit,
}

pub struct TrayController {
    tray_icon: TrayIcon,
    status_item: MenuItem,
    enabled_item: CheckMenuItem,
    auto_update_item: CheckMenuItem,
    update_item: MenuItem,
    add_path_id: MenuId,
    remove_path_ids: Vec<(MenuId, usize)>,
    open_config_id: MenuId,
    reload_config_id: MenuId,
    open_repo_id: MenuId,
    quit_id: MenuId,
    pending_update_url: Option<String>,
}

impl TrayController {
    pub fn new(config: &AppConfig, status_text: &str) -> Result<Self, String> {
        let built = build_menu(config, status_text, None);
        let icon = load_tray_icon()?;
        let tooltip = format!("Tarkov Music Controller v{CURRENT_VERSION} — {status_text}");

        let tray_icon = TrayIconBuilder::new()
            .with_tooltip(tooltip)
            .with_icon(icon)
            .with_menu(Box::new(built.menu))
            .build()
            .map_err(|err| format!("Failed to create system tray icon: {err}"))?;

        Ok(Self {
            tray_icon,
            status_item: built.status_item,
            enabled_item: built.enabled_item,
            auto_update_item: built.auto_update_item,
            update_item: built.update_item,
            add_path_id: built.add_path_id,
            remove_path_ids: built.remove_path_ids,
            open_config_id: built.open_config_id,
            reload_config_id: built.reload_config_id,
            open_repo_id: built.open_repo_id,
            quit_id: built.quit_id,
            pending_update_url: None,
        })
    }

    pub fn rebuild_menu(&mut self, config: &AppConfig, status_text: &str) {
        let update_label = self
            .pending_update_url
            .as_ref()
            .map(|_| self.update_item.text());
        let built = build_menu(config, status_text, update_label.as_deref());

        self.tray_icon.set_menu(Some(Box::new(built.menu)));
        self.status_item = built.status_item;
        self.enabled_item = built.enabled_item;
        self.auto_update_item = built.auto_update_item;
        self.update_item = built.update_item;
        self.add_path_id = built.add_path_id;
        self.remove_path_ids = built.remove_path_ids;
        self.open_config_id = built.open_config_id;
        self.reload_config_id = built.reload_config_id;
        self.open_repo_id = built.open_repo_id;
        self.quit_id = built.quit_id;
    }

    pub fn set_status(&self, status_text: &str) {
        self.status_item.set_text(format!("Status: {status_text}"));
        let tooltip = format!("Tarkov Music Controller v{CURRENT_VERSION} — {status_text}");
        let _ = self.tray_icon.set_tooltip(Some(tooltip));
    }

    pub fn apply_update_result(&mut self, result: &UpdateCheckResult) {
        match result {
            UpdateCheckResult::UpdateAvailable {
                latest,
                release_url,
                ..
            } => {
                self.pending_update_url = Some(release_url.clone());
                self.update_item
                    .set_text(format!("Update Available (v{latest}) — Open GitHub"));
            }
            UpdateCheckResult::UpToDate { current } => {
                self.pending_update_url = None;
                self.update_item
                    .set_text(format!("Check for Updates (v{current} — Up to Date)"));
            }
            UpdateCheckResult::Failed(_) => {
                self.pending_update_url = None;
                self.update_item
                    .set_text("Check for Updates (Check Failed — Retry)");
            }
        }
    }

    pub fn pending_update_url(&self) -> Option<&str> {
        self.pending_update_url.as_deref()
    }

    pub fn set_checking_updates(&self) {
        self.update_item.set_text("Checking for Updates...");
    }

    pub fn resolve_action(&self, clicked_id: &MenuId) -> Option<TrayAction> {
        if clicked_id == self.enabled_item.id() {
            return Some(TrayAction::ToggleEnabled(self.enabled_item.is_checked()));
        }
        if clicked_id == self.auto_update_item.id() {
            return Some(TrayAction::ToggleAutoUpdate(
                self.auto_update_item.is_checked(),
            ));
        }
        if clicked_id == &self.add_path_id {
            return Some(TrayAction::AddCustomPath);
        }
        if let Some((_, index)) = self.remove_path_ids.iter().find(|(id, _)| id == clicked_id) {
            return Some(TrayAction::RemoveCustomPath(*index));
        }
        if clicked_id == &self.open_config_id {
            return Some(TrayAction::OpenConfigFile);
        }
        if clicked_id == &self.reload_config_id {
            return Some(TrayAction::ReloadConfig);
        }
        if clicked_id == self.update_item.id() {
            return Some(TrayAction::CheckOrOpenUpdate);
        }
        if clicked_id == &self.open_repo_id {
            return Some(TrayAction::OpenGitHubRepo);
        }
        if clicked_id == &self.quit_id {
            return Some(TrayAction::Quit);
        }
        None
    }
}

pub fn pick_custom_logs_folder() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Select Tarkov / Arena / SPT Logs Folder")
        .pick_folder()
}

struct BuiltMenu {
    menu: Menu,
    status_item: MenuItem,
    enabled_item: CheckMenuItem,
    auto_update_item: CheckMenuItem,
    update_item: MenuItem,
    add_path_id: MenuId,
    remove_path_ids: Vec<(MenuId, usize)>,
    open_config_id: MenuId,
    reload_config_id: MenuId,
    open_repo_id: MenuId,
    quit_id: MenuId,
}

fn build_menu(config: &AppConfig, status_text: &str, update_label: Option<&str>) -> BuiltMenu {
    let menu = Menu::new();

    let status_item = MenuItem::new(format!("Status: {status_text}"), false, None);
    let enabled_item =
        CheckMenuItem::new("Enabled (Auto Pause/Resume)", true, config.enabled, None);

    let paths_submenu = Submenu::new("Watched Paths", true);
    for source in config.watched_sources() {
        let marker = if source.path.exists() {
            "[OK]"
        } else {
            "[Missing]"
        };
        let label = format!("{marker} {}: {}", source.label, source.path.display());
        let info_item = MenuItem::new(label, false, None);
        let _ = paths_submenu.append(&info_item);
    }

    let _ = paths_submenu.append(&PredefinedMenuItem::separator());
    let add_path_item = MenuItem::new("Add Custom Logs Folder (SPT / Custom)...", true, None);
    let add_path_id = add_path_item.id().clone();
    let _ = paths_submenu.append(&add_path_item);

    let mut remove_path_ids = Vec::new();
    if !config.custom_logs_paths.is_empty() {
        let remove_submenu = Submenu::new("Remove Custom Path", true);
        for (index, path) in config.custom_logs_paths.iter().enumerate() {
            let item = MenuItem::new(path.display().to_string(), true, None);
            remove_path_ids.push((item.id().clone(), index));
            let _ = remove_submenu.append(&item);
        }
        let _ = paths_submenu.append(&remove_submenu);
    }

    let _ = paths_submenu.append(&PredefinedMenuItem::separator());
    let open_config_item = MenuItem::new("Open config.toml", true, None);
    let open_config_id = open_config_item.id().clone();
    let reload_config_item = MenuItem::new("Reload Config", true, None);
    let reload_config_id = reload_config_item.id().clone();
    let _ = paths_submenu.append(&open_config_item);
    let _ = paths_submenu.append(&reload_config_item);

    let auto_update_item = CheckMenuItem::new(
        "Auto-Check Updates on Startup",
        true,
        config.auto_check_updates,
        None,
    );
    let update_text = update_label.unwrap_or("Check for Updates");
    let update_item = MenuItem::new(update_text, true, None);
    let open_repo_item = MenuItem::new("Open GitHub Repository", true, None);
    let open_repo_id = open_repo_item.id().clone();

    let quit_item = MenuItem::new("Quit", true, None);
    let quit_id = quit_item.id().clone();

    let _ = menu.append(&status_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&enabled_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&paths_submenu);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&auto_update_item);
    let _ = menu.append(&update_item);
    let _ = menu.append(&open_repo_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&quit_item);

    BuiltMenu {
        menu,
        status_item,
        enabled_item,
        auto_update_item,
        update_item,
        add_path_id,
        remove_path_ids,
        open_config_id,
        reload_config_id,
        open_repo_id,
        quit_id,
    }
}

fn load_tray_icon() -> Result<Icon, String> {
    let image = image::load_from_memory(TRAY_ICON_PNG)
        .map_err(|err| format!("Failed to decode embedded tray icon PNG: {err}"))?
        .into_rgba8();
    let (width, height) = image.dimensions();

    Icon::from_rgba(image.into_raw(), width, height)
        .map_err(|err| format!("Failed to build tray icon: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tray_icon_decodes_cleanly() {
        load_tray_icon().expect("assets/icon.png should decode into a valid tray icon");
    }
}
