//! Port of `Command`, `Outcome` and `StepCursor` in
//! `server/src/socra_server/domain/walkthrough.py`. `parse_command` lives in `domain-rs` and
//! `parse_walkthrough` stays in Python.

use std::fmt;
use std::str::FromStr;

/// A user command during a walkthrough (button, voice or typed).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    Pause,
    Resume,
    Repeat,
    Back,
    Next,
    Stop,
}

impl Command {
    /// The Python string (`Command` literal) of this command.
    pub fn as_str(self) -> &'static str {
        match self {
            Command::Pause => "pause",
            Command::Resume => "resume",
            Command::Repeat => "repeat",
            Command::Back => "back",
            Command::Next => "next",
            Command::Stop => "stop",
        }
    }
}

impl fmt::Display for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The text is not one of the six command names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCommand(pub String);

impl fmt::Display for UnknownCommand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown walkthrough command: {:?}", self.0)
    }
}

impl std::error::Error for UnknownCommand {}

impl FromStr for Command {
    type Err = UnknownCommand;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text {
            "pause" => Ok(Command::Pause),
            "resume" => Ok(Command::Resume),
            "repeat" => Ok(Command::Repeat),
            "back" => Ok(Command::Back),
            "next" => Ok(Command::Next),
            "stop" => Ok(Command::Stop),
            other => Err(UnknownCommand(other.to_owned())),
        }
    }
}

/// What the cursor does after a command: play the (new) current step, or end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Play,
    Finished,
    Stopped,
}

impl Outcome {
    /// The Python string (`Outcome` literal) of this outcome.
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Play => "play",
            Outcome::Finished => "finished",
            Outcome::Stopped => "stopped",
        }
    }
}

/// Which step is current; moves on commands, never past the ends. `index` is 0-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepCursor {
    pub total: usize,
    pub index: usize,
}

impl StepCursor {
    pub fn new(total: usize) -> Self {
        Self { total, index: 0 }
    }

    pub fn with_index(total: usize, index: usize) -> Self {
        Self { total, index }
    }

    /// The current step finished playing on its own.
    pub fn advance(&mut self) -> Outcome {
        self.apply(Command::Next)
    }

    pub fn apply(&mut self, command: Command) -> Outcome {
        match command {
            Command::Stop => return Outcome::Stopped,
            Command::Next => {
                if self.index + 1 >= self.total {
                    return Outcome::Finished;
                }
                self.index += 1;
            }
            Command::Back => self.index = self.index.saturating_sub(1),
            Command::Pause | Command::Resume | Command::Repeat => {}
        }
        Outcome::Play
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_moves_between_steps_and_clamps_at_the_start() {
        let mut cursor = StepCursor::new(3);
        assert_eq!(cursor.index, 0);
        assert_eq!(cursor.apply(Command::Back), Outcome::Play);
        assert_eq!(cursor.index, 0);
        assert_eq!(cursor.apply(Command::Next), Outcome::Play);
        assert_eq!(cursor.index, 1);
        assert_eq!(cursor.apply(Command::Repeat), Outcome::Play);
        assert_eq!(cursor.index, 1);
        assert_eq!(cursor.apply(Command::Resume), Outcome::Play);
        assert_eq!(cursor.index, 1);
        assert_eq!(cursor.apply(Command::Back), Outcome::Play);
        assert_eq!(cursor.index, 0);
    }

    #[test]
    fn cursor_finishes_after_the_last_step_and_on_stop() {
        let mut cursor = StepCursor::new(2);
        cursor.apply(Command::Next);
        assert_eq!(cursor.apply(Command::Next), Outcome::Finished);
        assert_eq!(StepCursor::new(2).apply(Command::Stop), Outcome::Stopped);
        assert_eq!(cursor.advance(), Outcome::Finished);
        let mut fresh = StepCursor::new(2);
        assert_eq!(fresh.advance(), Outcome::Play);
        assert_eq!(fresh.index, 1);
    }

    #[test]
    fn commands_round_trip_through_their_python_strings() {
        for command in [
            Command::Pause,
            Command::Resume,
            Command::Repeat,
            Command::Back,
            Command::Next,
            Command::Stop,
        ] {
            assert_eq!(command.as_str().parse::<Command>(), Ok(command));
        }
        assert_eq!(
            "jump".parse::<Command>(),
            Err(UnknownCommand("jump".into()))
        );
        assert_eq!(Outcome::Finished.as_str(), "finished");
    }

    #[test]
    fn pause_leaves_the_cursor_where_it_is() {
        let mut cursor = StepCursor::with_index(3, 1);
        assert_eq!(cursor.apply(Command::Pause), Outcome::Play);
        assert_eq!(cursor.index, 1);
    }
}
