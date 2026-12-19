use crate::error::CliError;
use domcast_format::ColorScheme;
use serde::Deserialize;
use std::path::{Path, PathBuf};

#[derive(Debug, Default, Clone, Deserialize)]
pub struct CliConfig {
    pub viewport: Option<String>,
    pub dpr: Option<f64>,
    pub color_scheme: Option<String>,
    pub format: Option<String>,
    pub webp_quality: Option<u8>,
    pub keyframe_every: Option<String>,
    pub cdp: Option<String>,
    pub trace: Option<bool>,
}

impl CliConfig {
    /// Loads configuration with precedence: explicit `--config` > `./domcast.toml` > `~/.config/domcast/config.toml`.
    pub fn load(explicit: Option<&Path>) -> Result<Self, CliError> {
        if let Some(p) = explicit {
            return read_toml_file(p);
        }
        let local = PathBuf::from("domcast.toml");
        if local.is_file() {
            return read_toml_file(&local);
        }
        if let Some(cfg_dir) = dirs::config_dir() {
            let user_cfg = cfg_dir.join("domcast").join("config.toml");
            if user_cfg.is_file() {
                return read_toml_file(&user_cfg);
            }
        }
        Ok(Self::default())
    }
}

fn read_toml_file(path: &Path) -> Result<CliConfig, CliError> {
    let raw = std::fs::read_to_string(path).map_err(|e| {
        CliError::not_found(
            "CONFIG_NOT_FOUND",
            format!("Failed to read config file '{}': {e}", path.display()),
            "Check the --config path or remove the flag.",
        )
    })?;
    toml::from_str(&raw).map_err(|e| {
        CliError::bad_args(
            "INVALID_CONFIG",
            format!("Failed to parse TOML config '{}': {e}", path.display()),
            "Fix the syntax error in your config file.",
        )
    })
}

pub fn is_json_mode(cli_json: bool, cfg: &CliConfig) -> bool {
    if cli_json {
        return true;
    }
    if let Ok(env_fmt) = std::env::var("DOMCAST_FORMAT")
        && env_fmt.eq_ignore_ascii_case("json")
    {
        return true;
    }
    cfg.format
        .as_deref()
        .map(|f| f.eq_ignore_ascii_case("json"))
        .unwrap_or(false)
}

/// Parses a duration string into milliseconds (`250ms`, `1.5s`, `2m`, `1m30s`, or bare number as seconds).
pub fn parse_duration_ms(input: &str) -> Result<u64, CliError> {
    let s = input.trim().to_ascii_lowercase();
    if s.is_empty() {
        return Err(CliError::bad_args(
            "INVALID_DURATION",
            "Duration cannot be empty",
            "Use formats like '500ms', '2.5s', or '1m30s'.",
        ));
    }
    if let Some(ms_str) = s.strip_suffix("ms") {
        let v: f64 = ms_str.trim().parse().map_err(|_| {
            CliError::bad_args(
                "INVALID_DURATION",
                format!("Invalid millisecond duration '{input}'"),
                "Use formats like '500ms', '2.5s', or '1m30s'.",
            )
        })?;
        if !v.is_finite() || v < 0.0 {
            return Err(CliError::bad_args(
                "INVALID_DURATION",
                format!("Duration must be non-negative: '{input}'"),
                "Use a non-negative duration.",
            ));
        }
        return Ok(v.round() as u64);
    }
    if let Some((m_str, rest)) = s.split_once('m') {
        let mins: f64 = m_str.trim().parse().map_err(|_| {
            CliError::bad_args(
                "INVALID_DURATION",
                format!("Invalid minute duration '{input}'"),
                "Use formats like '1m', '1m30s', or '2.5s'.",
            )
        })?;
        let secs = if rest.trim().is_empty() {
            0.0
        } else {
            let s_clean = rest.trim().strip_suffix('s').unwrap_or(rest.trim());
            s_clean.parse::<f64>().map_err(|_| {
                CliError::bad_args(
                    "INVALID_DURATION",
                    format!("Invalid seconds part in duration '{input}'"),
                    "Use formats like '1m30s'.",
                )
            })?
        };
        if !mins.is_finite() || !secs.is_finite() || mins < 0.0 || secs < 0.0 {
            return Err(CliError::bad_args(
                "INVALID_DURATION",
                format!("Duration must be non-negative: '{input}'"),
                "Use a non-negative duration.",
            ));
        }
        return Ok(((mins * 60.0 + secs) * 1000.0).round() as u64);
    }
    let num_str = s.strip_suffix('s').unwrap_or(&s).trim();
    let secs: f64 = num_str.parse().map_err(|_| {
        CliError::bad_args(
            "INVALID_DURATION",
            format!("Invalid duration '{input}'"),
            "Use formats like '500ms', '2.5s', or '1m30s'.",
        )
    })?;
    if !secs.is_finite() || secs < 0.0 {
        return Err(CliError::bad_args(
            "INVALID_DURATION",
            format!("Duration must be non-negative: '{input}'"),
            "Use a non-negative duration.",
        ));
    }
    Ok((secs * 1000.0).round() as u64)
}

/// Parses a range `start..end` into `(start_ms, end_ms)`.
pub fn parse_range_ms(input: &str) -> Result<(u64, u64), CliError> {
    let Some((a, b)) = input.split_once("..") else {
        return Err(CliError::bad_args(
            "INVALID_RANGE",
            format!("Invalid range '{input}': expected 'start..end'"),
            "Example: '1.5s..4.0s' or '500ms..2000ms'.",
        ));
    };
    let start = parse_duration_ms(a)?;
    let end = parse_duration_ms(b)?;
    if start > end {
        return Err(CliError::bad_args(
            "INVALID_RANGE",
            format!("Invalid range '{input}': start ({start}ms) > end ({end}ms)"),
            "Ensure start <= end.",
        ));
    }
    Ok((start, end))
}

/// A range's part inside the recording: `[start, end] ∩ [0, duration]`. An empty intersection
/// (the range starts at or after the end) is an argument error (exit 2); nothing is ever
/// extended beyond the recording.
pub fn within_recording(range: (u64, u64), duration_ms: u64, what: &str) -> Result<(u64, u64), CliError> {
    let (start, end) = (range.0.min(duration_ms), range.1.min(duration_ms));
    if start >= end {
        return Err(CliError::bad_args(
            "RANGE_OUTSIDE_RECORDING",
            format!(
                "{what} {}..{} ms does not overlap the recording (0..{duration_ms} ms)",
                range.0, range.1
            ),
            "Use a range inside the recording; `domcast inspect <file>` shows its duration.",
        ));
    }
    Ok((start, end))
}

/// A time inside the recording `[0, duration]`, else an argument error (exit 2).
pub fn time_within_recording(t: u64, duration_ms: u64, what: &str) -> Result<u64, CliError> {
    if t > duration_ms {
        return Err(CliError::bad_args(
            "RANGE_OUTSIDE_RECORDING",
            format!("{what} {t} ms is after the end of the recording ({duration_ms} ms)"),
            "Use a time inside the recording; `domcast inspect <file>` shows its duration.",
        ));
    }
    Ok(t)
}

/// Parses a viewport string like `1280x800` into `(width, height)`.
pub fn parse_viewport(input: &str) -> Result<(u32, u32), CliError> {
    let lower = input.trim().to_ascii_lowercase();
    let Some((w_str, h_str)) = lower.split_once('x') else {
        return Err(CliError::bad_args(
            "INVALID_VIEWPORT",
            format!("Invalid viewport '{input}': expected WxH (e.g. 1280x800)"),
            "Pass --viewport 1280x800 or --size 1920x1080.",
        ));
    };
    let w: u32 = w_str.trim().parse().map_err(|_| {
        CliError::bad_args(
            "INVALID_VIEWPORT",
            format!("Invalid viewport width in '{input}'"),
            "Pass positive integers like 1280x800.",
        )
    })?;
    let h: u32 = h_str.trim().parse().map_err(|_| {
        CliError::bad_args(
            "INVALID_VIEWPORT",
            format!("Invalid viewport height in '{input}'"),
            "Pass positive integers like 1280x800.",
        )
    })?;
    if w == 0 || h == 0 {
        return Err(CliError::bad_args(
            "INVALID_VIEWPORT",
            "Viewport width and height must be > 0",
            "Example: --viewport 1280x800.",
        ));
    }
    Ok((w, h))
}

pub fn parse_color_scheme(input: &str) -> Result<ColorScheme, CliError> {
    match input.trim().to_ascii_lowercase().as_str() {
        "light" => Ok(ColorScheme::Light),
        "dark" => Ok(ColorScheme::Dark),
        _ => Err(CliError::bad_args(
            "INVALID_COLOR_SCHEME",
            format!("Invalid color scheme '{input}'"),
            "Expected 'light' or 'dark'.",
        )),
    }
}

/// Parses `--speed` spec: either global `1.5x` / `1.5` or range `8.0s..11.0s=2.5x`.
pub enum SpeedSpec {
    Global(f64),
    Range(u64, u64, f64),
}

pub fn parse_speed_spec(input: &str) -> Result<SpeedSpec, CliError> {
    if let Some((range_str, factor_str)) = input.split_once('=') {
        let (s, e) = parse_range_ms(range_str)?;
        let f = parse_speed_factor(factor_str)?;
        Ok(SpeedSpec::Range(s, e, f))
    } else {
        Ok(SpeedSpec::Global(parse_speed_factor(input)?))
    }
}

fn parse_speed_factor(s: &str) -> Result<f64, CliError> {
    let clean = s.trim().trim_end_matches(['x', 'X']);
    let v: f64 = clean.parse().map_err(|_| {
        CliError::bad_args(
            "INVALID_SPEED",
            format!("Invalid speed multiplier '{s}'"),
            "Examples: '1.5x' or '2.0s..5.0s=2x'.",
        )
    })?;
    if !v.is_finite() || v <= 0.0 {
        return Err(CliError::bad_args(
            "INVALID_SPEED",
            format!("Speed multiplier must be > 0: '{s}'"),
            "Use a positive multiplier like '1.25x' or '0.5x'.",
        ));
    }
    Ok(v)
}

/// Live streaming is experimental and not part of the v1 feature set: it starts only with
/// `--experimental` on the command or `DOMCAST_EXPERIMENTAL=1` in the environment.
pub fn require_experimental(feature: &str, flag: bool) -> Result<(), CliError> {
    if flag || std::env::var_os("DOMCAST_EXPERIMENTAL").is_some_and(|v| v == "1") {
        return Ok(());
    }
    Err(CliError::bad_args(
        "EXPERIMENTAL",
        format!("{feature} is experimental and off by default; add --experimental to the command or set DOMCAST_EXPERIMENTAL=1 to enable it"),
        "",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_durations_and_ranges() {
        assert_eq!(parse_duration_ms("500ms").unwrap(), 500);
        assert_eq!(parse_duration_ms("1.5s").unwrap(), 1500);
        assert_eq!(parse_duration_ms("2").unwrap(), 2000);
        assert_eq!(parse_duration_ms("1m30s").unwrap(), 90_000);
        assert_eq!(parse_range_ms("1.2s..4.5s").unwrap(), (1200, 4500));
        assert!(parse_range_ms("5s..2s").is_err());
    }

    #[test]
    fn parses_viewport() {
        assert_eq!(parse_viewport("1920x1080").unwrap(), (1920, 1080));
        assert!(parse_viewport("bad").is_err());
        assert!(parse_viewport("0x800").is_err());
    }
}
