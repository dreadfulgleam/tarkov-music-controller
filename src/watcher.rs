use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use windows::Win32::Foundation::CloseHandle;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

use crate::config::{WatchedSource, normalize_path};
use crate::parser::{GameKind, GameStateMachine, LogEvent, RaidState};

const MAINTENANCE_INTERVAL: Duration = Duration::from_secs(2);

enum WatcherMsg {
    FsChanged,
    UpdateSources(Vec<WatchedSource>),
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum WatcherEvent {
    RaidEntered { source_label: String },
    RaidExited { source_label: String },
}

pub struct LogWatcherHandle {
    msg_tx: Sender<WatcherMsg>,
    join_handle: Option<JoinHandle<()>>,
}

impl LogWatcherHandle {
    pub fn update_sources(&self, sources: Vec<WatchedSource>) {
        let _ = self.msg_tx.send(WatcherMsg::UpdateSources(sources));
    }

    pub fn shutdown(mut self) {
        let _ = self.msg_tx.send(WatcherMsg::Shutdown);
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

    fn attach_latest_file(&mut self, seek_to_end: bool) -> (bool, Option<LogEvent>) {
        let Some(newest) = find_latest_log_file(&self.source.path, self.source.kind) else {
            return (false, None);
        };

        if self.active_file.as_ref() == Some(&newest) {
            return (false, None);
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

        (true, forced_exit)
    }

    fn poll_new_lines(&mut self, rescan_latest: bool) -> Vec<LogEvent> {
        let mut events = Vec::new();
        self.read_active_file(&mut events);

        if rescan_latest || self.active_file.is_none() {
            let (switched, exit_event) = self.attach_latest_file(false);
            if let Some(ev) = exit_event {
                events.push(ev);
            }
            if switched {
                self.read_active_file(&mut events);
            }
        }

        events
    }

    fn read_active_file(&mut self, events: &mut Vec<LogEvent>) {
        let Some(path) = self.active_file.clone() else {
            return;
        };

        let Ok(file) = File::open(&path) else {
            return;
        };

        let file_len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if file_len < self.offset {
            self.offset = 0;
            self.partial_line.clear();
        }
        if file_len == self.offset {
            return;
        }

        let mut reader = BufReader::new(file);
        if reader.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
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

fn reconcile_trackers(
    mut old_trackers: Vec<SourceTracker>,
    new_sources: Vec<WatchedSource>,
) -> (Vec<SourceTracker>, Vec<(String, LogEvent)>) {
    let mut next_trackers = Vec::with_capacity(new_sources.len());

    for source in new_sources {
        let normalized = normalize_path(&source.path);
        if let Some(pos) = old_trackers.iter().position(|t| {
            t.source.kind == source.kind && normalize_path(&t.source.path) == normalized
        }) {
            let mut existing = old_trackers.swap_remove(pos);
            existing.source.label = source.label;
            next_trackers.push(existing);
        } else {
            next_trackers.push(SourceTracker::new(source));
        }
    }

    let mut exit_events = Vec::new();
    for mut removed in old_trackers {
        if let Some(ev) = removed.state_machine.force_exit_raid() {
            exit_events.push((removed.source.label, ev));
        }
    }

    (next_trackers, exit_events)
}

pub fn spawn_log_watcher<F>(
    initial_sources: Vec<WatchedSource>,
    event_tx: Sender<WatcherEvent>,
    wake_ui: F,
) -> LogWatcherHandle
where
    F: Fn() + Send + 'static,
{
    let (msg_tx, msg_rx) = mpsc::channel();
    let loop_tx = msg_tx.clone();

    let join_handle = thread::Builder::new()
        .name("tarkov-log-watcher".to_string())
        .spawn(move || {
            watcher_loop(initial_sources, loop_tx, msg_rx, event_tx, wake_ui);
        })
        .expect("Failed to spawn log watcher thread");

    LogWatcherHandle {
        msg_tx,
        join_handle: Some(join_handle),
    }
}

fn watcher_loop<F>(
    initial_sources: Vec<WatchedSource>,
    msg_tx: Sender<WatcherMsg>,
    msg_rx: Receiver<WatcherMsg>,
    event_tx: Sender<WatcherEvent>,
    wake_ui: F,
) where
    F: Fn() + Send + 'static,
{
    let mut trackers: Vec<SourceTracker> = initial_sources
        .into_iter()
        .map(SourceTracker::new)
        .collect();

    let (mut fs_watcher, mut watched_dirs) = build_fs_watcher(&trackers, msg_tx.clone());
    let mut last_maintenance = Instant::now();

    loop {
        let wait = MAINTENANCE_INTERVAL.saturating_sub(last_maintenance.elapsed());
        let mut should_exit = false;
        let mut pending_sources: Option<Vec<WatchedSource>> = None;

        match msg_rx.recv_timeout(wait) {
            Ok(first_msg) => {
                for msg in std::iter::once(first_msg).chain(msg_rx.try_iter()) {
                    match msg {
                        WatcherMsg::FsChanged => {}
                        WatcherMsg::UpdateSources(new_sources) => {
                            pending_sources = Some(new_sources);
                        }
                        WatcherMsg::Shutdown => {
                            should_exit = true;
                        }
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        if should_exit {
            break;
        }

        if let Some(new_sources) = pending_sources {
            let (next_trackers, exit_events) = reconcile_trackers(trackers, new_sources);
            trackers = next_trackers;
            for (label, ev) in exit_events {
                emit_event(&event_tx, &wake_ui, &label, ev);
            }
            (fs_watcher, watched_dirs) = build_fs_watcher(&trackers, msg_tx.clone());
        }

        let run_maintenance = last_maintenance.elapsed() >= MAINTENANCE_INTERVAL;
        if run_maintenance {
            let needs_rewatch = trackers
                .iter()
                .any(|t| t.source.path.exists() && !watched_dirs.contains(&t.source.path));
            if needs_rewatch {
                (fs_watcher, watched_dirs) = build_fs_watcher(&trackers, msg_tx.clone());
            }
            last_maintenance = Instant::now();
        }

        let _ = &fs_watcher;

        for tracker in &mut trackers {
            for ev in tracker.poll_new_lines(run_maintenance) {
                emit_event(&event_tx, &wake_ui, &tracker.source.label, ev);
            }
            if run_maintenance && let Some(ev) = tracker.check_crash_recovery() {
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

fn build_fs_watcher(
    trackers: &[SourceTracker],
    msg_tx: Sender<WatcherMsg>,
) -> (Option<RecommendedWatcher>, Vec<PathBuf>) {
    let Ok(mut watcher) = notify::recommended_watcher(move |res: notify::Result<Event>| {
        if res.is_ok() {
            let _ = msg_tx.send(WatcherMsg::FsChanged);
        }
    }) else {
        return (None, Vec::new());
    };

    let mut watched_dirs = Vec::new();
    for tracker in trackers {
        if tracker.source.path.exists()
            && watcher
                .watch(&tracker.source.path, RecursiveMode::Recursive)
                .is_ok()
        {
            watched_dirs.push(tracker.source.path.clone());
        }
    }

    (Some(watcher), watched_dirs)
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
        assert!(tracker.poll_new_lines(true).is_empty());

        let mut file = fs::OpenOptions::new().append(true).open(&log_path).unwrap();
        writeln!(
            file,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)"
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(tracker.poll_new_lines(true), vec![LogEvent::RaidEntered]);

        writeln!(
            file,
            "2026-12-10 17:01:09.341|1.3.5.1|Debug|application|GC mode switched to Enabled"
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(tracker.poll_new_lines(true), vec![LogEvent::RaidExited]);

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

    #[test]
    fn buffers_partial_line_across_multiple_writes() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_partial_line");
        let _ = fs::remove_dir_all(&root);
        let session = root.join("log_2026.12.10_16-26-33_1.3.5.1");
        fs::create_dir_all(&session).unwrap();

        let log_path = session.join("test application_000.log");
        fs::write(&log_path, "").unwrap();

        let mut tracker = SourceTracker::new(WatchedSource {
            label: "EFT".to_string(),
            path: root.clone(),
            kind: GameKind::Eft,
        });

        let mut file = fs::OpenOptions::new().append(true).open(&log_path).unwrap();
        write!(
            file,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|Game"
        )
        .unwrap();
        file.flush().unwrap();
        assert!(tracker.poll_new_lines(false).is_empty());

        writeln!(file, "Started:26.76(0)").unwrap();
        file.flush().unwrap();
        assert_eq!(tracker.poll_new_lines(false), vec![LogEvent::RaidEntered]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn resets_offset_when_log_file_is_truncated() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_truncation");
        let _ = fs::remove_dir_all(&root);
        let session = root.join("log_2026.12.10_16-26-33_1.3.5.1");
        fs::create_dir_all(&session).unwrap();

        let log_path = session.join("test application_000.log");
        fs::write(&log_path, "x".repeat(512)).unwrap();

        let mut tracker = SourceTracker::new(WatchedSource {
            label: "EFT".to_string(),
            path: root.clone(),
            kind: GameKind::Eft,
        });
        assert!(tracker.poll_new_lines(false).is_empty());

        fs::write(
            &log_path,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)\r\n",
        )
        .unwrap();
        assert_eq!(tracker.poll_new_lines(false), vec![LogEvent::RaidEntered]);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn forces_raid_exit_when_new_session_directory_appears() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_session_rollover");
        let _ = fs::remove_dir_all(&root);
        let session_one = root.join("log_2026.12.10_16-00-00_1.3.5.1");
        fs::create_dir_all(&session_one).unwrap();

        let log_one = session_one.join("test application_000.log");
        fs::write(&log_one, "").unwrap();

        let mut tracker = SourceTracker::new(WatchedSource {
            label: "EFT".to_string(),
            path: root.clone(),
            kind: GameKind::Eft,
        });

        fs::write(
            &log_one,
            "2026-12-10 16:05:00.000|1.3.5.1|Info|application|GameStarted:10.0(0)\r\n",
        )
        .unwrap();
        assert_eq!(tracker.poll_new_lines(true), vec![LogEvent::RaidEntered]);

        thread::sleep(Duration::from_millis(25));
        let session_two = root.join("log_2026.12.10_16-30-00_1.3.5.1");
        fs::create_dir_all(&session_two).unwrap();
        let log_two = session_two.join("test application_000.log");
        fs::write(
            &log_two,
            "2026-12-10 16:30:01.000|1.3.5.1|Info|application|Application awaken\r\n",
        )
        .unwrap();

        assert_eq!(tracker.poll_new_lines(true), vec![LogEvent::RaidExited]);
        assert_eq!(tracker.state_machine.state(), RaidState::InMenu);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn drains_remaining_lines_before_switching_on_log_rotation() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_log_rotation");
        let _ = fs::remove_dir_all(&root);
        let session = root.join("log_2026.12.10_16-26-33_1.3.5.1");
        fs::create_dir_all(&session).unwrap();

        let log_000 = session.join("test application_000.log");
        fs::write(&log_000, "").unwrap();

        let mut tracker = SourceTracker::new(WatchedSource {
            label: "EFT".to_string(),
            path: root.clone(),
            kind: GameKind::Eft,
        });

        let mut file = fs::OpenOptions::new().append(true).open(&log_000).unwrap();
        writeln!(
            file,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)"
        )
        .unwrap();
        file.flush().unwrap();

        thread::sleep(Duration::from_millis(25));
        let log_001 = session.join("test application_001.log");
        fs::write(
            &log_001,
            "2026-12-10 17:01:09.341|1.3.5.1|Debug|application|GC mode switched to Enabled\r\n",
        )
        .unwrap();

        assert_eq!(
            tracker.poll_new_lines(true),
            vec![LogEvent::RaidEntered, LogEvent::RaidExited]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reconcile_trackers_preserves_in_raid_source_and_exits_removed_source() {
        let root = std::env::temp_dir().join("tarkov_music_controller_test_reconcile");
        let _ = fs::remove_dir_all(&root);
        let eft_dir = root.join("eft");
        let spt_dir = root.join("spt");
        let arena_dir = root.join("arena");
        fs::create_dir_all(&eft_dir).unwrap();
        fs::create_dir_all(&spt_dir).unwrap();
        fs::create_dir_all(&arena_dir).unwrap();

        let eft_log = eft_dir.join("test application_000.log");
        let spt_log = spt_dir.join("test application_000.log");
        fs::write(&eft_log, "").unwrap();
        fs::write(&spt_log, "").unwrap();

        let mut eft_tracker = SourceTracker::new(WatchedSource {
            label: "EFT".to_string(),
            path: eft_dir.clone(),
            kind: GameKind::Eft,
        });
        let mut spt_tracker = SourceTracker::new(WatchedSource {
            label: "Custom #1".to_string(),
            path: spt_dir.clone(),
            kind: GameKind::Auto,
        });

        fs::write(
            &eft_log,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)\r\n",
        )
        .unwrap();
        fs::write(
            &spt_log,
            "2026-12-10 16:52:57.947|1.3.5.1|Info|application|GameStarted:26.76(0)\r\n",
        )
        .unwrap();
        assert_eq!(
            eft_tracker.poll_new_lines(false),
            vec![LogEvent::RaidEntered]
        );
        assert_eq!(
            spt_tracker.poll_new_lines(false),
            vec![LogEvent::RaidEntered]
        );

        let new_sources = vec![
            WatchedSource {
                label: "EFT".to_string(),
                path: eft_dir.clone(),
                kind: GameKind::Eft,
            },
            WatchedSource {
                label: "EFT: Arena".to_string(),
                path: arena_dir.clone(),
                kind: GameKind::Arena,
            },
        ];

        let (mut next_trackers, exit_events) =
            reconcile_trackers(vec![eft_tracker, spt_tracker], new_sources);

        assert_eq!(
            exit_events,
            vec![("Custom #1".to_string(), LogEvent::RaidExited)]
        );
        assert_eq!(next_trackers.len(), 2);
        assert_eq!(next_trackers[0].state_machine.state(), RaidState::InRaid);

        let mut file = fs::OpenOptions::new().append(true).open(&eft_log).unwrap();
        writeln!(
            file,
            "2026-12-10 17:01:09.341|1.3.5.1|Debug|application|GC mode switched to Enabled"
        )
        .unwrap();
        file.flush().unwrap();
        assert_eq!(
            next_trackers[0].poll_new_lines(false),
            vec![LogEvent::RaidExited]
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn shutdown_exits_watcher_promptly() {
        let (tx, _rx) = mpsc::channel();
        let handle = spawn_log_watcher(Vec::new(), tx, || {});
        let start = Instant::now();
        handle.shutdown();
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
