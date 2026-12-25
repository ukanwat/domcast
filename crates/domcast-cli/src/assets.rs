//! Embedded static assets compiled directly into the single `domcast` binary.

/// Compiled zero-dep `@domcast/player` bundle (`player.min.js`).
pub const PLAYER_MIN_JS: &str = include_str!("../assets/player.min.js");

/// Pixel tiles + synced media for the player (`media.min.js`), loaded lazily next to
/// `player.min.js`; registers `globalThis.domcastMedia`.
pub const MEDIA_MIN_JS: &str = include_str!("../assets/media.min.js");

/// Click-through for `<domcast-player steps>` (`steps.min.js`), loaded lazily next to
/// `player.min.js`; registers `globalThis.domcastSteps`. Only a `--wrapper` page can use it.
pub const STEPS_MIN_JS: &str = include_str!("../assets/steps.min.js");

/// Both scripts as one, for pages that inline the player (exports, render, verify).
pub fn player_with_media() -> String {
    format!("{MEDIA_MIN_JS}\n{PLAYER_MIN_JS}")
}

/// `player.min.js` plus live mode (`@domcast/player/standalone-live`), for `play ws://...`.
pub const PLAYER_LIVE_MIN_JS: &str = include_str!("../assets/player-live.min.js");

/// Embedded broad agent skill (`SKILL.md` and `references/*.md`): copies of
/// `skills/domcast`, inside the crate so its published package has them (tests/packaged_files.rs).
pub const SKILL_MD: &str = include_str!("../assets/skill/SKILL.md");

pub const SKILL_REFERENCES: &[(&str, &str)] = &[
    (
        "record.md",
        include_str!("../assets/skill/references/record.md"),
    ),
    (
        "read.md",
        include_str!("../assets/skill/references/read.md"),
    ),
    (
        "change.md",
        include_str!("../assets/skill/references/change.md"),
    ),
    (
        "export-and-play.md",
        include_str!("../assets/skill/references/export-and-play.md"),
    ),
];
