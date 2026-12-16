#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameKind {
    Eft,
    Arena,
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaidState {
    InMenu,
    InRaid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogEvent {
    RaidEntered,
    RaidExited,
}

pub fn parse_log_line(line: &str, kind: GameKind) -> Option<LogEvent> {
    match kind {
        GameKind::Eft => parse_eft_line(line),
        GameKind::Arena => parse_arena_line(line),
        GameKind::Auto => parse_eft_line(line).or_else(|| parse_arena_line(line)),
    }
}

fn parse_eft_line(line: &str) -> Option<LogEvent> {
    if line.contains("|application|GameStarted:") {
        return Some(LogEvent::RaidEntered);
    }

    if line.contains("|application|GC mode switched to Enabled")
        || line.contains("|application|PrepareSelectedProfileLocally")
        || line.contains("|application|CompleteSelectedProfile")
        || line.contains("|application|Application awaken")
    {
        return Some(LogEvent::RaidExited);
    }

    None
}

fn parse_arena_line(line: &str) -> Option<LogEvent> {
    if line.contains("|lifecycle|ApplicationState: Gameplay") {
        return Some(LogEvent::RaidEntered);
    }

    if line.contains("|lifecycle|GameplayState: MatchEnd")
        || line.contains("|lifecycle|ApplicationState: Idle")
        || line.contains("|lifecycle|ApplicationState: Matching")
        || line.contains("|lifecycle|GameplayState: None")
    {
        return Some(LogEvent::RaidExited);
    }

    None
}

#[derive(Debug, Clone)]
pub struct GameStateMachine {
    state: RaidState,
}

impl Default for GameStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl GameStateMachine {
    pub fn new() -> Self {
        Self {
            state: RaidState::InMenu,
        }
    }

    pub fn state(&self) -> RaidState {
        self.state
    }

    pub fn process_line(&mut self, line: &str, kind: GameKind) -> Option<LogEvent> {
        let signal = parse_log_line(line, kind)?;

        match (self.state, signal) {
            (RaidState::InMenu, LogEvent::RaidEntered) => {
                self.state = RaidState::InRaid;
                Some(LogEvent::RaidEntered)
            }

            (RaidState::InRaid, LogEvent::RaidExited) => {
                self.state = RaidState::InMenu;
                Some(LogEvent::RaidExited)
            }

            _ => None,
        }
    }

    pub fn force_exit_raid(&mut self) -> Option<LogEvent> {
        if self.state == RaidState::InRaid {
            self.state = RaidState::InMenu;
            Some(LogEvent::RaidExited)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eft_hideout_and_raid_transitions() {
        let mut sm = GameStateMachine::new();

        assert_eq!(
            sm.process_line(
                "2026-12-10 17:10:31.490|1.3.5.1.48982|Debug|application|GC mode switched to Disabled",
                GameKind::Eft
            ),
            None
        );
        assert_eq!(
            sm.process_line(
                "2026-12-10 17:13:12.767|1.3.5.1.48982|Debug|application|GC mode switched to Enabled",
                GameKind::Eft
            ),
            None
        );
        assert_eq!(sm.state(), RaidState::InMenu);

        assert_eq!(
            sm.process_line(
                "2026-12-10 16:28:39.332|1.3.5.1.48982|Info|application|GameStarted:27.93(0) real:38.13(0) diff:10.2",
                GameKind::Eft
            ),
            Some(LogEvent::RaidEntered)
        );
        assert_eq!(sm.state(), RaidState::InRaid);

        assert_eq!(
            sm.process_line(
                "2026-12-10 16:43:37.220|1.3.5.1.48982|Debug|application|GC mode switched to Enabled",
                GameKind::Eft
            ),
            Some(LogEvent::RaidExited)
        );
        assert_eq!(sm.state(), RaidState::InMenu);

        assert_eq!(
            sm.process_line(
                "2026-12-10 16:43:39.008|1.3.5.1.48982|Info|application|PrepareSelectedProfileLocally ProfileId:abc123 AccountId:123",
                GameKind::Eft
            ),
            None
        );
    }

    #[test]
    fn arena_normal_match_and_early_leave() {
        let mut sm = GameStateMachine::new();
        assert_eq!(
            sm.process_line(
                "2026-12-09 23:01:37.414|0.6.2.6.49102|Info|lifecycle|ApplicationState: Gameplay",
                GameKind::Arena
            ),
            Some(LogEvent::RaidEntered)
        );

        assert_eq!(
            sm.process_line(
                "2026-12-09 23:02:03.120|0.6.2.6.49102|Info|lifecycle|GameplayState: Dead",
                GameKind::Arena
            ),
            None
        );
        assert_eq!(
            sm.process_line(
                "2026-12-09 23:11:46.443|0.6.2.6.49102|Info|lifecycle|GameplayState: MatchEnd",
                GameKind::Arena
            ),
            Some(LogEvent::RaidExited)
        );

        assert_eq!(
            sm.process_line(
                "2026-12-09 23:12:12.628|0.6.2.6.49102|Info|lifecycle|ApplicationState: Idle",
                GameKind::Arena
            ),
            None
        );

        // Early leave
        assert_eq!(
            sm.process_line(
                "2026-12-09 22:49:30.819|0.6.2.6.49102|Info|lifecycle|ApplicationState: Gameplay",
                GameKind::Arena
            ),
            Some(LogEvent::RaidEntered)
        );
        assert_eq!(
            sm.process_line(
                "2026-12-09 22:53:54.840|0.6.2.6.49102|Info|lifecycle|ApplicationState: Idle",
                GameKind::Arena
            ),
            Some(LogEvent::RaidExited)
        );
    }

    #[test]
    fn force_exit_handles_eft_raid_crash() {
        let mut sm = GameStateMachine::new();
        assert_eq!(sm.force_exit_raid(), None);

        sm.process_line(
            "2026-12-10 17:44:58.542|1.3.5.1.48982|Info|application|GameStarted:60.43(0)",
            GameKind::Auto,
        );

        assert_eq!(sm.state(), RaidState::InRaid);
        assert_eq!(sm.force_exit_raid(), Some(LogEvent::RaidExited));
        assert_eq!(sm.state(), RaidState::InMenu);
    }

    #[test]
    fn force_exit_handles_arena_match_crash() {
        let mut sm = GameStateMachine::new();
        assert_eq!(sm.force_exit_raid(), None);

        sm.process_line(
            "2026-12-09 23:01:37.414|0.6.2.6.49102|Info|lifecycle|ApplicationState: Gameplay",
            GameKind::Arena,
        );

        assert_eq!(sm.state(), RaidState::InRaid);
        assert_eq!(sm.force_exit_raid(), Some(LogEvent::RaidExited));
        assert_eq!(sm.state(), RaidState::InMenu);
    }
}
