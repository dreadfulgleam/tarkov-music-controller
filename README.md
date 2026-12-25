# Tarkov Music Controller
[![Latest Release](https://img.shields.io/github/v/release/dreadfulgleam/tarkov-music-controller)](https://github.com/dreadfulgleam/tarkov-music-controller/releases/latest)
[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](https://www.gnu.org/licenses/gpl-3.0)
[![GitHub Stars](https://img.shields.io/github/stars/dreadfulgleam/tarkov-music-controller?style=social)](https://github.com/dreadfulgleam/tarkov-music-controller)

A lightweight system tray utility to automatically pause/unpause media playback in Escape from Tarkov (including SPT) and Escape from Tarkov: Arena.

https://github.com/user-attachments/assets/22198e13-3e4c-48c2-b402-ad0852c6999e

## Features

- **Smart Media Control (Windows SMTC)**: Works with Spotify, YouTube/browsers, Apple Music, and any player that supports Windows media controls.
  - Only pauses apps that are actively playing when a raid starts.
  - Only resumes apps that it paused. If your music was already paused before the raid, it stays paused; if you manually resume mid-raid, it won't toggle it back off on exit.
- **EFT, EFT: Arena, and SPT Support**:
  - Automatically detects Escape from Tarkov and EFT: Arena `Logs` folders from the Windows Registry.
  - Add or remove custom `Logs` folders directly from the system tray menu.
- **System Tray Utility**: Runs quietly in the background with no console window using ~0.1% CPU and ~2.5MB ram.
- **Safe against BattlEye**: Only reads local game log files and queries standard Windows APIs. It never injects into, hooks, or modifies game memory or files.

## Installation

1. Download `tarkov-music-controller.exe` from the [Latest Release](https://github.com/dreadfulgleam/tarkov-music-controller/releases/latest).
2. Run `tarkov-music-controller.exe`. A tray icon will appear in your Windows notification area.
3. *(Optional)* To launch automatically with Windows, press `Win + R`, run `shell:startup`, and place a shortcut to `tarkov-music-controller.exe` in the folder that opens.

### SPT Setup
1. Download and extract `tarkov-music-controller-<version>.zip` to any folder (it does not need to be inside your SPT directory).
2. Run `tarkov-music-controller.exe`. A tray icon will appear in your Windows notification area.
3. Right-click the tray icon -> **Watched Paths** -> **Add Custom Logs Folder (SPT / Custom)...** and select your `<SPT>\Logs` folder.

## Usage

Right-click the system tray icon to access the menu:

- **Status**: Displays the current state (Menu (Idle), In Raid (EFT), In Raid (EFT: Arena), or Disabled).
- **Enabled (Auto Pause/Resume)**: Quickly toggle automatic media control on or off.
- **Watched Paths**:
  - View detected and custom `Logs` folders along with [OK] / [Missing] status.
  - **Add Custom Logs Folder (SPT / Custom)...**: Pick an additional `Logs` directory via folder dialog.
  - **Remove Custom Path**: Remove previously added custom folders.
  - **Open config.toml** / **Reload Config**: Edit and hot-reload configuration without restarting.
- **Auto-Check Updates on Startup** / **Check for Updates**: Check GitHub Releases for newer versions.
- **Quit**: Exit the application.

## Configuration

On first launch, a configuration file is created automatically at:

```
%APPDATA%\tarkov-music-controller\config.toml
```

Example `config.toml`:

```toml
enabled = true
auto_check_updates = true
github_repo = "dreadfulgleam/tarkov-music-controller"
eft_logs_path = "C:\\Battlestate Games\\Escape from Tarkov\\Logs"
arena_logs_path = "C:\\Battlestate Games\\Escape from Tarkov Arena\\Logs"
custom_logs_paths = [
    "D:\\SPT\\Logs",
]
```

After editing the file manually, click Watched Paths -> Reload Config in the tray menu to apply changes.

## Network Activity & Privacy

- **Destination:** `https://api.github.com/repos/dreadfulgleam/tarkov-music-controller/releases/latest`
- **Purpose:** Optional update check to see if a newer GitHub release is available.
- **Data transmitted:** Only a standard HTTPS GET request with header `User-Agent: tarkov-music-controller/<version>`. No telemetry, analytics, personal data, or game data is collected or sent.
- **Opt-in / Opt-out:** On first run, a message box asks whether to enable automatic update checks on startup (`auto_check_updates` defaults to `false` if declined). You can toggle **Auto-Check Updates on Startup** anytime in the tray menu or edit `auto_check_updates` in `%APPDATA%\tarkov-music-controller\config.toml`.

## Uninstallation

1. Right-click the tray icon and click **Quit**.
2. If you added a startup shortcut, press `Win + R`, run `shell:startup`, and delete the shortcut.
3. Delete `tarkov-music-controller.exe` (or the folder you extracted the archive into)
4. Delete the config folder at `%APPDATA%\tarkov-music-controller\`.

## Building from Source

Requires Windows and a Rust toolchain supporting Edition 2024.

```
# Run tests
cargo test

# Build optimized release binary (outputs target\release\tarkov-music-controller.exe)
cargo build --release
```

---
> Found this project useful? Consider giving it a ⭐ to help other players find it :)

## License
Licensed under the [GNU General Public License v3.0 or later](https://www.gnu.org/licenses/gpl-3.0.en.html) (`GPL-3.0-or-later`).
