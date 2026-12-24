//! `rec --stream`: starts the live stream server (crate `domcast-stream`) and returns the tap
//! the recorder publishes through.

use crate::error::CliError;
use domcast_opt::PatchSpec;
#[cfg(feature = "stream")]
use domcast_stream::{LiveStream, StreamOpts, StreamTap};
use std::net::SocketAddr;
use std::path::Path;

pub const DEFAULT_PORT: u16 = 4174;

pub struct Args<'a> {
    pub addr: &'a str,
    /// The viewer token; a random one when not given (a stream always needs a token).
    pub token: Option<String>,
    pub control_token: Option<String>,
    /// Browser origins besides the stream's own host that may connect (`--allow-origin`).
    pub allow_origins: Vec<String>,
    pub redact: Option<&'a Path>,
}

/// `""` → default; `PORT` → loopback (or all interfaces with a token); `HOST:PORT` as given.
pub fn parse_addr(addr: &str, has_token: bool) -> Result<SocketAddr, CliError> {
    let host = if has_token { "0.0.0.0" } else { "127.0.0.1" };
    let full = match addr.trim() {
        "" => format!("{host}:{DEFAULT_PORT}"),
        a if a.parse::<u16>().is_ok() => format!("{host}:{a}"),
        a => a.replace("localhost", "127.0.0.1"),
    };
    full.parse().map_err(|_| {
        CliError::bad_args(
            "BAD_STREAM_ADDR",
            format!("invalid --stream address '{addr}'"),
            "Use a port (4174) or host:port (127.0.0.1:4174).",
        )
    })
}

pub fn read_rules(path: &Path) -> Result<PatchSpec, CliError> {
    let text = std::fs::read_to_string(path).map_err(|e| {
        CliError::not_found("REDACT_NOT_FOUND", format!("cannot read '{}': {e}", path.display()), "Check the --redact path.")
    })?;
    let bad = |e: String| {
        CliError::bad_args("BAD_REDACT_RULES", format!("invalid rules in '{}': {e}", path.display()), "Use the patches.json format of `domcast patch --spec`.")
    };
    let spec = serde_json::from_str(&text).map_err(|e| bad(e.to_string()))?;
    domcast_opt::LivePatch::new(&spec).map_err(|e| bad(e.to_string()))?;
    Ok(spec)
}

#[cfg(feature = "stream")]
pub async fn start(args: Args<'_>) -> Result<(LiveStream, StreamTap), CliError> {
    let addr = parse_addr(args.addr, args.token.is_some())?;
    let token = match args.token {
        Some(t) => t,
        None => domcast_stream::random_token()
            .map_err(|e| CliError::bad_args("NO_RANDOMNESS", e.to_string(), "Pass --token <T> (a long random string)."))?,
    };
    let mut opts = StreamOpts::new(addr, token);
    opts.server.control_token = args.control_token;
    opts.server.allow_origins = args.allow_origins;
    opts.publish.redact = args.redact.map(read_rules).transpose()?;
    LiveStream::new(opts)
        .await
        .map_err(|e| CliError::bad_args("STREAM_START_FAILED", e.to_string(), "Pick another --stream port."))
}

/// Built without the `stream` feature: `--stream` reports that instead of streaming.
#[cfg(not(feature = "stream"))]
pub async fn start(args: Args<'_>) -> Result<(NoStream, NoStream), CliError> {
    parse_addr(args.addr, args.token.is_some())?;
    let _ = (args.control_token, args.allow_origins, args.redact);
    Err(CliError::bad_args(
        "STREAM_UNAVAILABLE",
        "this domcast was built without the `stream` feature",
        "Rebuild with `--features stream` (on by default).",
    ))
}

/// Stands in for the stream types when the feature is off; it has no values.
#[cfg(not(feature = "stream"))]
pub enum NoStream {}

#[cfg(not(feature = "stream"))]
impl NoStream {
    pub fn set_control<T>(&self, _: T) {
        match *self {}
    }
    pub fn viewer_url(&self) -> String {
        match *self {}
    }
    pub async fn drain(&self, _: std::time::Duration) {
        match *self {}
    }
    pub fn stats(&self) -> serde_json::Value {
        match *self {}
    }
}

#[cfg(not(feature = "stream"))]
impl domcast_cdp::engine::Tap for NoStream {
    fn on_event(&mut self, _: &domcast_format::DcastEvent) {
        match *self {}
    }
    fn on_asset(&mut self, _: &str, _: &str, _: &[u8]) {
        match *self {}
    }
    fn on_end(&mut self, _: &domcast_format::DcastMeta, _: Option<&(u32, domcast_format::FrameSnapshot)>) {
        match *self {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_addresses() {
        assert_eq!(parse_addr("", false).unwrap().to_string(), "127.0.0.1:4174");
        assert_eq!(parse_addr("", true).unwrap().to_string(), "0.0.0.0:4174");
        assert_eq!(parse_addr("9000", false).unwrap().to_string(), "127.0.0.1:9000");
        assert_eq!(parse_addr("localhost:9001", false).unwrap().to_string(), "127.0.0.1:9001");
        assert!(parse_addr("nope", false).is_err());
    }
}
