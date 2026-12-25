# Changelog

All notable changes to Tarkov Music Controller are documented in this file.

## [v0.1.2] - 2026-12-26

### Added

- **First-run update check prompt:** Shows a one-time Yes/No message box on first launch (before `config.toml` is created) asking whether to enable automatic update checks on startup. Your choice is saved to `config.toml` and can be changed anytime from the system tray menu.
- **Release ZIP archive:** GitHub Releases now include `tarkov-music-controller-v0.1.2.zip` (bundling the executable, `LICENSE`, and `README.md`) alongside the standalone executable, with SHA-256 verification for both and VirusTotal scanning for the archive.
- **Documentation:** Added **SPT Setup**, **Network Activity & Privacy**, and **Uninstallation** sections to `README.md`.

### Changed

- **Update checks are now opt-in by default:** `auto_check_updates` defaults to `false` so no network requests are made without explicit user consent.

## [v0.1.1] - 2026-12-21

> **Note for v0.1.0 users:** Because this release fixes a bug in the update checker itself, `v0.1.0` will not show an update prompt. Please download `v0.1.1` manually once; future updates will notify you automatically.

### Fixed

- **Update checker stuck on "Checking for Updates..." forever:** The HTTP client (`ureq`) was built with Windows `native-tls` enabled and `rustls` disabled, but `ureq` v3 still defaulted to `rustls`. This caused the background update thread to panic silently before reaching GitHub. The client now explicitly uses `TlsProvider::NativeTls` with Windows system certificates and a 10-second request timeout.
- **Opening `config.toml` could overwrite your settings:** Clicking **Watched Paths -> Open config.toml** always saved the in-memory config before opening the file. If a syntax error caused the app to fall back to defaults on startup, opening `config.toml` to fix the typo wiped out your custom paths. It now only writes a default file if `config.toml` does not exist.
- **Changing settings mid-raid broke auto-resume:** Adding/removing a custom folder or clicking **Reload Config** replaced all active log watchers with fresh ones starting in `Menu (Idle)`, causing the raid-exit log line to be ignored so music never resumed. Unchanged watched folders now keep their active raid state and file position, and removing an in-raid folder cleanly exits raid state.
- **Duplicate watched paths, forward slashes prevented music from resuming:** Paths using `/` instead of `\` were not recognized as duplicates (for example `C:/Battlestate Games/Escape from Tarkov/Logs` and `C:\Battlestate Games\Escape from Tarkov\Logs`). Watching the same folder twice fired raid-start twice, where the second call saw nothing playing and cleared the list of paused media apps. Path normalization now handles `/` vs `\`, watched sources are deduplicated, and paused media IDs are preserved across repeated raid-enter events.
- **Log rotation could miss raid start or exit:** When Tarkov rolled over from `application_000.log` to `application_001.log`, the watcher switched to the new file before reading remaining unread lines at the end of the old file. It now drains the old file completely before switching.

### Changed & Improved

- **"Open GitHub Repository" opens the main repo page:** Previously linked to `/releases/latest`; it now opens the repository homepage.
- **Lower CPU usage during raids:** Directory re-scans (`Logs` folder) and Windows process crash-recovery checks now run at most once every 2 seconds instead of on every individual game log write, while still reading newly appended lines from the active log file immediately.
- **Instant shutdown and config reload:** Merged the watcher's filesystem and command channels into one channel so quitting the app or updating watched folders no longer waits up to 2 seconds for the idle poll timeout.
- **Expanded test suite:** Added 11 unit tests covering log rotation, partial writes, file truncation, session rollover, mid-raid config reconciliation, path deduplication, config preservation, HTTP TLS/timeout configuration, and fast shutdown (29 tests total).

## [v0.1.0] - 2026-12-16

### Added

- Initial release with automatic Windows SMTC media pause/resume for Escape from Tarkov (including SPT) and Escape from Tarkov: Arena.
- Automatic game `Logs` folder detection from the Windows Registry, plus custom folder support from the system tray menu.
- Crash recovery via Windows process monitoring and automatic update checks against GitHub Releases.
