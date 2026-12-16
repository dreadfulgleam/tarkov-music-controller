use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::config::WatchedSource;
use crate::parser::{GameKind, GameStateMachine, LogEvent, RaidState};

#[derive(Debug)]
pub enum WatcherCommand {
    UpdateSources(Vec<WatchedSource>),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum WatcherEvent {
    RaidEntered { source_label: String },
    RaidExited { source_label: String },
}

pub struct LogWatcherHandle {
    cmd_tx: Sender<WatcherCommand>,
    join_handle: Option<JoinHandle<()>>,
}

impl LogWatcherHandle {
    pub fn update_sources(&self, sources: Vec<WatchedSource>) {
        let _ = self.cmd_tx.send(WatcherCommand::UpdateSources(sources));
    }

    pub fn shutdown(mut self) {
        let _ = self.cmd_tx.send(WatcherCommand::Shutdown);
        if let Some(handle) = self.join_handle.take() {
            let _ = handle.join();
        }
    }
}

struct SourceTracker {
    source: WatchedSource,
    active_file: Option<PathBuf>,
    offset: u64,
    partial_line: String,
    state_machine: GameStateMachine,
    game_running_on_enter: bool,
}

impl SourceTracker {
    fn new(source: WatchedSource) -> Self {
        let mut tracker = Self {
            source,
            active_file: None,
            offset: 0,
            partial_line: String::new(),
            state_machine: GameStateMachine::new(),
            game_running_on_enter: false,
        };

        tracker.attach_latest_file(true);
        tracker
    }

    fn attach_latest_file(&mut self, seek_to_end: bool) -> Option<LogEvent> {
        let newest = find_latest_log_file(&self.source.path, self.source.kind)?;

        if self.active_file.as_ref() == Some(&newest) {
            return None;
        }

        let switched_session_dir = self
            .active_file
            .as_ref()
            .and_then(|p| p.parent())
            .is_some_and(|old_parent| Some(old_parent) != newest.parent());

        let forced_exit = if switched_session_dir {
            self.game_running_on_enter = false;
            self.state_machine.force_exit_raid()
        } else {
            None
        };

        let initial_offset = if seek_to_end {
            fs::metadata(&newest).map(|m| m.len()).unwrap_or(0)
        } else {
            0
        };

        self.active_file = Some(newest);
        self.offset = initial_offset;
        self.partial_line.clear();

        forced_exit
    }

    fn poll_new_lines(&mut self) -> Vec<LogEvent> {
        let mut events = Vec::new();

        if let Some(exit_event) = self.attach_latest_file(false) {
            events.push(exit_event);
        }

        let Some(path) = self.active_file.clone() else {
            return events;
        };

        let Ok(file) = File::open(&path) else {
            return events;
        };

        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if file_len < self.offset {
            self.offset = 0;
            self.partial_line.clear();
        }
        if file_len == self.offset {
            return events;
        }

        let mut reader = BufReader::new(file);
        if reader.seek(SeekFrom::Start(self.offset)).is_err() {
            return events;
        }

        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) => break,
                Ok(bytes_read) => {
                    self.offset += bytes_read as u64;
                    let chunk = String::from_utf8_lossy(&buf);

                    if chunk.ends_with('\n') {
                        self.partial_line.push_str(&chunk);
                        let full_line = self.partial_line.trim_end_matches(['\r', '\n']);

                        if let Some(ev) =
                            self.state_machine.process_line(full_line, self.source.kind)
                        {
                            match ev {
                                LogEvent::RaidEntered => {
                                    self.game_running_on_enter = is_tarkov_process_running();
                                }
                                LogEvent::RaidExited => {
                                    self.game_running_on_enter = false;
                                }
                            }
                            events.push(ev);
                        }
                        self.partial_line.clear();
                    } else {
                        self.partial_line.push_str(&chunk);
                    }
                }
                Err(_) => break,
            }
        }

        events
    }

    fn check_crash_recovery(&mut self) -> Option<LogEvent> {
        if self.state_machine.state() == RaidState::InRaid
            && self.game_running_on_enter
            && !is_tarkov_process_running()
        {
            self.game_running_on_enter = false;
            return self.state_machine.force_exit_raid();
        }
        None
    }
}

pub fn spawn_log_watcher<F>(
    initial_sources: Vec<WatchedSource>,
    event_tx: Sender<WatcherEvent>,
    wake_ui: F,
) -> LogWatcherHandle
where
    F: Fn() + Send + 'static,
{
    let (cmd_tx, cmd_rx) = mpsc::channel();

    let join_handle = thread::Builder::new()
        .name("tarkov-log-watcher".to_string())
        .spawn(move || {
            watcher_loop(initial_sources, cmd_rx, event_tx, wake_ui);
        })
        .expect("Failed to spawn log watcher thread");

    LogWatcherHandle {
        cmd_tx,
        join_handle: Some(join_handle),
    }
}

fn watcher_loop<F>(
    initial_sources: Vec<WatchedSource>,
    cmd_rx: Receiver<WatcherCommand>,
    event_tx: Sender<WatcherEvent>,
    wake_ui: F,
) where
    F: Fn() + Send + 'static,
{
    let (fs_tx, fs_rx) = mpsc::channel::<()>();

    let mut trackers: Vec<SourceTracker> = initial_sources
        .into_iter()
        .map(SourceTracker::new)
        .collect();

    let mut fs_watcher = build_fs_watcher(&trackers, fs_tx.clone());
    let mut watched_dirs: Vec<PathBuf> = trackers
        .iter()
        .filter(|t| t.source.path.exists())
        .map(|t| t.source.path.clone())
        .collect();

    loop {
        match fs_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(()) => while fs_rx.try_recv().is_ok() {},
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        let mut should_exit = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WatcherCommand::UpdateSources(new_sources) => {
                    trackers = new_sources.into_iter().map(SourceTracker::new).collect();
                    fs_watcher = build_fs_watcher(&trackers, fs_tx.clone());
                    watched_dirs = trackers
                        .iter()
                        .filter(|t| t.source.path.exists())
                        .map(|t| t.source.path.clone())
                        .collect();
                }
                WatcherCommand::Shutdown => {
                    should_exit = true;
                }
            }
        }
        if should_exit {
            break;
        }

        let needs_rewatch = trackers
            .iter()
            .any(|t| t.source.path.exists() && !watched_dirs.contains(&t.source.path));
        if needs_rewatch {
            fs_watcher = build_fs_watcher(&trackers, fs_tx.clone());
            watched_dirs = trackers
                .iter()
                .filter(|t| t.source.path.exists())
                .map(|t| t.source.path.clone())
                .collect();
        }

        let _ = &fs_watcher;

        for tracker in &mut trackers {
            for ev in tracker.poll_new_lines() {
                emit_event(&event_tx, &wake_ui, &tracker.source.label, ev);
            }
            if let Some(ev) = tracker.check_crash_recovery() {
                emit_event(&event_tx, &wake_ui, &tracker.source.label, ev);
            }
        }
    }
}

fn emit_event<F: Fn()>(event_tx: &Sender<WatcherEvent>, wake_ui: &F, label: &str, ev: LogEvent) {
    let msg = match ev {
        LogEvent::RaidEntered => WatcherEvent::RaidEntered {
            source_label: label.to_string(),
        },
        LogEvent::RaidExited => WatcherEvent::RaidExited {
            source_label: label.to_string(),
        },
    };
    if event_tx.send(msg).is_ok() {
        wake_ui();
    }
}

fn build_fs_watcher(trackers: &[SourceTracker], fs_tx: Sender<()>) -> Option<RecommendedWatcher> {
    let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if res.is_ok() {
            let _ = fs_tx.send(());
        }
    })
    .ok()?;

    for tracker in trackers {
        if tracker.source.path.exists() {
            let _ = watcher.watch(&tracker.source.path, RecursiveMode::Recursive);
        }
    }

    Some(watcher)
}

pub fn find_latest_log_file(root: &Path, kind: GameKind) -> Option<PathBuf> {
    if !root.is_dir() {
        return None;
    }

    let mut newest_session_dir: Option<(SystemTime, PathBuf)> = None;

    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            let is_log_dir =
                path.is_dir() && entry.file_name().to_string_lossy().starts_with("log_");

            if is_log_dir {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);

                if newest_session_dir
                    .as_ref()
                    .is_none_or(|(best, _)| mtime > *best)
                {
                    newest_session_dir = Some((mtime, path));
                }
            }
        }
    }

    let search_dir = newest_session_dir
        .map(|(_, dir)| dir)
        .unwrap_or_else(|| root.to_path_buf());

    match kind {
        GameKind::Arena => find_newest_matching_file(&search_dir, "lifecycle"),
        GameKind::Eft => find_newest_matching_file(&search_dir, "application"),
        GameKind::Auto => find_newest_matching_file(&search_dir, "lifecycle")
            .or_else(|| find_newest_matching_file(&search_dir, "application")),
    }
}

fn find_newest_matching_file(dir: &Path, keyword: &str) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }

        let name = entry.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".log") && name.contains(keyword) {
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(SystemTime::UNIX_EPOCH);

            if best
                .as_ref()
                .is_none_or(|(best_time, _)| mtime >= *best_time)
            {
                best = Some((mtime, path));
            }
        }
    }

    best.map(|(_, path)| path)
}

fn is_tarkov_process_running() -> bool {
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return true;
        };

        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut found = false;
        if Process32FirstW(snapshot, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..len]).to_lowercase();

                if exe_name == "escapefromtarkov.exe" || exe_name == "escapefromtarkovarena.exe" {
                    found = true;
                    break;
                }

                if Process32NextW(snapshot, &mut entry).is_err() {
                    break;
                }
            }
        }

        let _ = CloseHandle(snapshot);
        found
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn tails_newly_appended_lines_without_replaying_old_history() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_watcher_tail");
        let _ = fs::remove_dir_all(&root);
        let session = root.join("log_2026.12.10_16-26-33_1.3.5.1.48982");
        fs::create_dir_all(&session).unwrap();

        let log_path = session.join("2026.12.10_16-26-33_1.3.5.1.48982 application_000.log");
        fs::write(
            &log_path,
            "2026-12-10 16:28:39.332|1.3.5.1|Info|application|GameStarted:27.93(0)\r\n",
        )
        .unwrap();

        let source = WatchedSource {
            label: "Test EFT".to_string(),
            path: root.clone(),
            kind: GameKind::Eft,
        };

        let mut tracker = SourceTracker::new(source);
        assert!(tracker.poll_new_lines().is_empty());

        let mut file = fs::OpenOptions::new().append(true).open(&log_path).unwrap();
        writeln!(
            file,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)"
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(tracker.poll_new_lines(), vec![LogEvent::RaidEntered]);

        writeln!(
            file,
            "2026-12-10 17:01:09.341|1.3.5.1|Debug|application|GC mode switched to Enabled"
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(tracker.poll_new_lines(), vec![LogEvent::RaidExited]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn auto_mode_prefers_lifecycle_for_arena_and_application_for_eft() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_auto_detect");
        let _ = fs::remove_dir_all(&root);
        let session = root.join("log_2026.12.09_22-54-48_0.6.2.6");
        fs::create_dir_all(&session).unwrap();

        let app_log = session.join("test application_000.log");
        fs::write(&app_log, "app").unwrap();
        assert_eq!(
            find_latest_log_file(&root, GameKind::Auto),
            Some(app_log.clone())
        );

        let lifecycle_log = session.join("test lifecycle_000.log");
        fs::write(&lifecycle_log, "lifecycle").unwrap();
        assert_eq!(
            find_latest_log_file(&root, GameKind::Auto),
            Some(lifecycle_log)
        );

        let _ = fs::remove_dir_all(&root);
    }
}
