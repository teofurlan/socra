//! Port of the constants of `server/src/socra_server/domain/decks.py` that `socra_tools` uses.

/// New cards a review session adds to the due ones, by default.
pub const DEFAULT_NEW_LIMIT: i64 = 20;
/// New cards a review session adds to the due ones, at most.
pub const MAX_NEW_LIMIT: i64 = 200;
