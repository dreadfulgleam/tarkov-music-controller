use crate::parser::GameKind;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW};
use windows::core::HSTRING;

const EFT_UNINSTALL_KEYS: &[&str] = &[
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkov",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkov_live",
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkov",
];

const ARENA_UNINSTALL_KEYS: &[&str] = &[
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkovArena_live",
    r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkovArena",
    r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\EscapeFromTarkovArena_live",
];

pub const DEFAULT_GITHUB_REPO: &str = "dreadfulgleam/tarkov-music-controller";

fn detect_logs_path(subkeys: &[&str]) -> Option<PathBuf> {
    for subkey in subkeys {
        if let Some(install_dir) = read_hklm_string(subkey, "InstallLocation") {
            let cleaned = install_dir.trim().trim_matches('"');
            if !cleaned.is_empty() {
                return Some(PathBuf::from(cleaned).join("Logs"));
            }
        }
    }

    None
}

fn read_hklm_string(subkey: &str, value_name: &str) -> Option<String> {
    let subkey_wide = HSTRING::from(subkey);
    let value_wide = HSTRING::from(value_name);
    let mut byte_len: u32 = 0;

    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &subkey_wide,
            &value_wide,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut byte_len),
        )
    };
    if status.is_err() || byte_len == 0 {
        return None;
    }

    let mut buffer = vec![0u16; (byte_len as usize).div_ceil(2)];

    let status = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            &subkey_wide,
            &value_wide,
            RRF_RT_REG_SZ,
            None,
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut byte_len),
        )
    };
    if status.is_err() {
        return None;
    }

    let str_len = buffer
        .iter()
        .position(|&code_unit| code_unit == 0)
        .unwrap_or(buffer.len());

    Some(String::from_utf16_lossy(&buffer[..str_len]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchedSource {
    pub label: String,
    pub path: PathBuf,
    pub kind: GameKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppConfig {
    pub enabled: bool,
    pub auto_check_updates: bool,
    pub github_repo: String,
    pub eft_logs_path: PathBuf,
    pub arena_logs_path: PathBuf,
    pub custom_logs_paths: Vec<PathBuf>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            auto_check_updates: false,
            github_repo: DEFAULT_GITHUB_REPO.to_string(),
            eft_logs_path: detect_logs_path(EFT_UNINSTALL_KEYS).unwrap_or_default(),
            arena_logs_path: detect_logs_path(ARENA_UNINSTALL_KEYS).unwrap_or_default(),
            custom_logs_paths: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn default_config_path() -> PathBuf {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        base.join("tarkov-music-controller").join("config.toml")
    }

    pub fn load(path: &Path) -> Result<Self, String> {
        let content = fs::read_to_string(path)
            .map_err(|err| format!("Failed to read config file {}: {err}", path.display()))?;

        toml::from_str(&content)
            .map_err(|err| format!("Failed to parse config file {}: {err}", path.display()))
    }

    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if !path.exists() {
            let config = Self::default();
            config.save(path)?;
            return Ok(config);
        }

        Self::load(path)
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|err| {
                format!(
                    "Failed to create config directory {}: {err}",
                    parent.display()
                )
            })?;
        }

        let toml_body = toml::to_string_pretty(self)
            .map_err(|err| format!("Failed to serialize config to TOML: {err}"))?;

        let header = "# Tarkov Music Controller configuration\n\
            # Default EFT and EFT: Arena paths are auto-detected from Windows registry.\n\
            # Edit custom_logs_paths to add SPT or non-default game folders,\n\
            # then click 'Reload Config' in the system tray menu\n\n";

        fs::write(path, format!("{header}{toml_body}"))
            .map_err(|err| format!("Failed to write config file {}: {err}", path.display()))
    }

    pub fn watched_sources(&self) -> Vec<WatchedSource> {
        let mut sources = Vec::new();
        let mut seen = Vec::new();

        let mut push_unique = |label: String, path: &PathBuf, kind: GameKind| {
            if path.as_os_str().is_empty() {
                return;
            }
            let normalized = normalize_path(path);
            if seen.contains(&normalized) {
                return;
            }
            seen.push(normalized);
            sources.push(WatchedSource {
                label,
                path: path.clone(),
                kind,
            });
        };

        push_unique("EFT".to_string(), &self.eft_logs_path, GameKind::Eft);
        push_unique(
            "EFT: Arena".to_string(),
            &self.arena_logs_path,
            GameKind::Arena,
        );

        for (index, path) in self.custom_logs_paths.iter().enumerate() {
            push_unique(format!("Custom #{}", index + 1), path, GameKind::Auto);
        }

        sources
    }

    pub fn add_custom_path(&mut self, new_path: PathBuf) -> bool {
        let normalized = normalize_path(&new_path);

        let already_tracked = normalized == normalize_path(&self.eft_logs_path)
            || normalized == normalize_path(&self.arena_logs_path)
            || self
                .custom_logs_paths
                .iter()
                .any(|existing| normalize_path(existing) == normalized);

        if already_tracked {
            return false;
        }

        self.custom_logs_paths.push(new_path);
        true
    }

    pub fn remove_custom_path_at(&mut self, index: usize) -> bool {
        if index < self.custom_logs_paths.len() {
            self.custom_logs_paths.remove(index);
            true
        } else {
            false
        }
    }
}

pub(crate) fn normalize_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_save_and_load() {
        let dir = std::env::temp_dir().join("tarkov_music_controller_test_config_roundtrip");
        let _ = fs::remove_dir_all(&dir);
        let file = dir.join("config.toml");

        let mut cfg = AppConfig {
            enabled: false,
            github_repo: "dreadfulgleam/tarkov-music-controller".to_string(),
            ..Default::default()
        };
        cfg.add_custom_path(PathBuf::from(r"D:\SPT\Logs"));
        cfg.save(&file).expect("config should save");

        let loaded = AppConfig::load_or_create(&file).expect("config should load");
        assert_eq!(loaded, cfg);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn partial_toml_fills_missing_fields_with_defaults() {
        let partial = "enabled = false\n";
        let cfg: AppConfig = toml::from_str(partial).expect("partial TOML should deserialize");
        let defaults = AppConfig::default();

        assert!(!cfg.enabled);
        assert!(!cfg.auto_check_updates);
        assert_eq!(cfg.eft_logs_path, defaults.eft_logs_path);
        assert_eq!(cfg.arena_logs_path, defaults.arena_logs_path);
        assert!(cfg.custom_logs_paths.is_empty());
    }

    #[test]
    fn custom_path_deduplication_is_case_insensitive() {
        let mut cfg = AppConfig {
            eft_logs_path: PathBuf::from(r"C:\Games\Escape from Tarkov\Logs"),
            arena_logs_path: PathBuf::from(r"C:\Games\Escape from Tarkov Arena\Logs"),
            ..Default::default()
        };
        assert!(!cfg.add_custom_path(PathBuf::from(r"c:\games\escape from tarkov\logs\")));
        assert!(!cfg.add_custom_path(PathBuf::from("C:/Games/Escape from Tarkov/Logs/")));
        assert!(cfg.add_custom_path(PathBuf::from(r"D:\SPT\Logs")));
        assert!(!cfg.add_custom_path(PathBuf::from(r"d:\spt\logs")));
        assert!(!cfg.add_custom_path(PathBuf::from("D:/SPT/Logs")));
        assert_eq!(cfg.custom_logs_paths.len(), 1);

        assert!(cfg.remove_custom_path_at(0));
        assert!(cfg.custom_logs_paths.is_empty());
    }

    #[test]
    fn watched_sources_deduplicates_paths_with_mixed_separators() {
        let cfg = AppConfig {
            eft_logs_path: PathBuf::from("C:/Games/Escape from Tarkov/Logs"),
            arena_logs_path: PathBuf::new(),
            custom_logs_paths: vec![
                PathBuf::from(r"C:\Games\Escape from Tarkov\Logs\"),
                PathBuf::from(r"D:\SPT\Logs"),
                PathBuf::from("d:/spt/logs"),
            ],
            ..Default::default()
        };

        let sources = cfg.watched_sources();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].label, "EFT");
        assert_eq!(sources[1].label, "Custom #2");
    }

    #[test]
    fn registry_lookup_handles_missing_keys_and_detects_installed_games() {
        assert_eq!(
            read_hklm_string(r"NotEscapeFromTarkov", "InstallLocation"),
            None
        );

        if let Some(eft_logs) = detect_logs_path(EFT_UNINSTALL_KEYS) {
            assert_eq!(eft_logs.file_name().and_then(|n| n.to_str()), Some("Logs"));
            println!("Detected EFT Logs via Registry: {}", eft_logs.display());
        }
        if let Some(arena_logs) = detect_logs_path(ARENA_UNINSTALL_KEYS) {
            assert_eq!(
                arena_logs.file_name().and_then(|n| n.to_str()),
                Some("Logs")
            );
            println!(
                "Detected EFT: Arena Logs via Registry: {}",
                arena_logs.display()
            );
        }
    }
}
