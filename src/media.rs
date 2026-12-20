use windows::Media::Control::{
    GlobalSystemMediaTransportControlsSessionManager,
    GlobalSystemMediaTransportControlsSessionPlaybackStatus,
};

pub trait MediaBackend {
    fn pause_active_sessions(&mut self) -> Result<Vec<String>, String>;
    fn resume_sessions_if_paused(&mut self, app_ids: &[String]) -> Result<bool, String>;
}

#[derive(Debug, Default)]
pub struct WindowsMediaBackend;

impl WindowsMediaBackend {
    pub fn new() -> Self {
        Self
    }

    fn request_manager() -> Result<GlobalSystemMediaTransportControlsSessionManager, String> {
        GlobalSystemMediaTransportControlsSessionManager::RequestAsync()
            .map_err(|err| format!("SMTC RequestAsync failed: {err}"))?
            .join()
            .map_err(|err| format!("SMTC manager await failed: {err}"))
    }
}

impl MediaBackend for WindowsMediaBackend {
    fn pause_active_sessions(&mut self) -> Result<Vec<String>, String> {
        let manager = Self::request_manager()?;
        let sessions = manager
            .GetSessions()
            .map_err(|err| format!("SMTC GetSessions failed: {err}"))?;

        let mut paused_app_ids = Vec::new();

        for session in sessions {
            let Ok(info) = session.GetPlaybackInfo() else {
                continue;
            };
            let Ok(status) = info.PlaybackStatus() else {
                continue;
            };

            if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing {
                let app_id = session
                    .SourceAppUserModelId()
                    .map(|s| s.to_string_lossy())
                    .unwrap_or_default();

                if let Ok(op) = session.TryPauseAsync()
                    && let Ok(true) = op.join()
                {
                    paused_app_ids.push(app_id);
                }
            }
        }

        Ok(paused_app_ids)
    }

    fn resume_sessions_if_paused(&mut self, app_ids: &[String]) -> Result<bool, String> {
        if app_ids.is_empty() {
            return Ok(false);
        }

        let manager = Self::request_manager()?;
        let sessions = manager
            .GetSessions()
            .map_err(|err| format!("SMTC GetSessions failed: {err}"))?;

        let mut resumed_any = false;

        for session in sessions {
            let app_id = session
                .SourceAppUserModelId()
                .map(|s| s.to_string_lossy())
                .unwrap_or_default();

            if !app_ids.iter().any(|id| id == &app_id) {
                continue;
            }

            let Ok(info) = session.GetPlaybackInfo() else {
                continue;
            };
            let Ok(status) = info.PlaybackStatus() else {
                continue;
            };

            if status == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Paused
                && let Ok(op) = session.TryPlayAsync()
                && let Ok(true) = op.join()
            {
                resumed_any = true;
            }
        }

        Ok(resumed_any)
    }
}

#[derive(Debug)]
pub struct SmartMediaController<B: MediaBackend> {
    backend: B,
    paused_by_us: Vec<String>,
    enabled: bool,
}

impl<B: MediaBackend> SmartMediaController<B> {
    pub fn new(backend: B, enabled: bool) -> Self {
        Self {
            backend,
            paused_by_us: Vec::new(),
            enabled,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.paused_by_us.clear();
        }
    }

    pub fn on_raid_entered(&mut self) -> Result<bool, String> {
        if !self.enabled {
            return Ok(false);
        }

        let paused = self.backend.pause_active_sessions()?;
        let did_pause = !paused.is_empty();
        for id in paused {
            if !self.paused_by_us.contains(&id) {
                self.paused_by_us.push(id);
            }
        }
        Ok(did_pause)
    }

    pub fn on_raid_exited(&mut self) -> Result<bool, String> {
        let sessions_to_resume = std::mem::take(&mut self.paused_by_us);

        if !self.enabled || sessions_to_resume.is_empty() {
            return Ok(false);
        }

        self.backend.resume_sessions_if_paused(&sessions_to_resume)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeStatus {
        Playing,
        Paused,
    }

    #[derive(Default)]
    struct FakeMediaBackend {
        sessions: HashMap<String, FakeStatus>,
        pause_calls: usize,
        resume_calls: usize,
    }

    impl FakeMediaBackend {
        fn with_sessions(entries: &[(&str, FakeStatus)]) -> Self {
            let sessions = entries
                .iter()
                .map(|(id, status)| ((*id).to_string(), *status))
                .collect();
            Self {
                sessions,
                pause_calls: 0,
                resume_calls: 0,
            }
        }
    }

    impl MediaBackend for FakeMediaBackend {
        fn pause_active_sessions(&mut self) -> Result<Vec<String>, String> {
            self.pause_calls += 1;
            let mut paused = Vec::new();
            for (id, status) in &mut self.sessions {
                if *status == FakeStatus::Playing {
                    *status = FakeStatus::Paused;
                    paused.push(id.clone());
                }
            }
            Ok(paused)
        }

        fn resume_sessions_if_paused(&mut self, app_ids: &[String]) -> Result<bool, String> {
            self.resume_calls += 1;
            let mut resumed = false;
            for id in app_ids {
                if let Some(status) = self.sessions.get_mut(id)
                    && *status == FakeStatus::Paused
                {
                    *status = FakeStatus::Playing;
                    resumed = true;
                }
            }
            Ok(resumed)
        }
    }

    #[test]
    fn pauses_playing_music_on_enter_and_resumes_on_exit() {
        let backend = FakeMediaBackend::with_sessions(&[
            ("Spotify.exe", FakeStatus::Playing),
            ("chrome.exe", FakeStatus::Paused),
        ]);
        let mut ctrl = SmartMediaController::new(backend, true);

        assert_eq!(ctrl.on_raid_entered(), Ok(true));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Paused);
        assert_eq!(ctrl.backend.sessions["chrome.exe"], FakeStatus::Paused);

        assert_eq!(ctrl.on_raid_exited(), Ok(true));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Playing);
        assert_eq!(ctrl.backend.sessions["chrome.exe"], FakeStatus::Paused);
    }

    #[test]
    fn does_not_unpause_music_that_was_already_paused_before_raid() {
        let backend = FakeMediaBackend::with_sessions(&[("Spotify.exe", FakeStatus::Paused)]);
        let mut ctrl = SmartMediaController::new(backend, true);

        assert_eq!(ctrl.on_raid_entered(), Ok(false));
        assert_eq!(ctrl.on_raid_exited(), Ok(false));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Paused);
        assert_eq!(ctrl.backend.resume_calls, 0);
    }

    #[test]
    fn does_not_toggle_music_if_user_manually_resumed_mid_raid() {
        let backend = FakeMediaBackend::with_sessions(&[("Spotify.exe", FakeStatus::Playing)]);
        let mut ctrl = SmartMediaController::new(backend, true);

        assert_eq!(ctrl.on_raid_entered(), Ok(true));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Paused);

        ctrl.backend
            .sessions
            .insert("Spotify.exe".to_string(), FakeStatus::Playing);

        assert_eq!(ctrl.on_raid_exited(), Ok(false));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Playing);
    }

    #[test]
    fn disabled_controller_does_nothing() {
        let backend = FakeMediaBackend::with_sessions(&[("Spotify.exe", FakeStatus::Playing)]);
        let mut ctrl = SmartMediaController::new(backend, false);

        assert_eq!(ctrl.on_raid_entered(), Ok(false));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Playing);
        assert_eq!(ctrl.backend.pause_calls, 0);

        assert_eq!(ctrl.on_raid_exited(), Ok(false));
        assert_eq!(ctrl.backend.resume_calls, 0);
    }

    #[test]
    fn disabling_mid_raid_forgets_paused_sessions() {
        let backend = FakeMediaBackend::with_sessions(&[("Spotify.exe", FakeStatus::Playing)]);
        let mut ctrl = SmartMediaController::new(backend, true);

        assert_eq!(ctrl.on_raid_entered(), Ok(true));
        ctrl.set_enabled(false);
        ctrl.set_enabled(true);

        assert_eq!(ctrl.on_raid_exited(), Ok(false));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Paused);
    }

    #[test]
    fn duplicate_raid_entered_preserves_previously_paused_sessions() {
        let backend = FakeMediaBackend::with_sessions(&[("Spotify.exe", FakeStatus::Playing)]);
        let mut ctrl = SmartMediaController::new(backend, true);

        assert_eq!(ctrl.on_raid_entered(), Ok(true));
        assert_eq!(ctrl.on_raid_entered(), Ok(false));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Paused);

        assert_eq!(ctrl.on_raid_exited(), Ok(true));
        assert_eq!(ctrl.backend.sessions["Spotify.exe"], FakeStatus::Playing);
    }
}
