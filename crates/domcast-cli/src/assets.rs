//! Embedded static assets compiled directly into the single `domcast` binary.

/// Compiled zero-dep `@domcast/player` bundle (`player.min.js`).
pub const PLAYER_MIN_JS: &str = include_str!("../assets/player.min.js");

/// `player.min.js` plus live mode (`@domcast/player/standalone-live`), for `play ws://...`.
pub const PLAYER_LIVE_MIN_JS: &str = include_str!("../assets/player-live.min.js");

/// Embedded broad agent skill (`skills/domcast/SKILL.md` and `references/*.md`).
pub const SKILL_MD: &str = include_str!("../../../skills/domcast/SKILL.md");

pub const SKILL_REFERENCES: &[(&str, &str)] = &[
    (
        "interactive-demos.md",
        include_str!("../../../skills/domcast/references/interactive-demos.md"),
    ),
    (
        "animated-videos.md",
        include_str!("../../../skills/domcast/references/animated-videos.md"),
    ),
    (
        "docs-and-guides.md",
        include_str!("../../../skills/domcast/references/docs-and-guides.md"),
    ),
    (
        "agent-debugging.md",
        include_str!("../../../skills/domcast/references/agent-debugging.md"),
    ),
];
