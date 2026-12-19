//! Takeover: `INPUT` frames from the viewer holding control, replayed on the recorded page with
//! CDP `Input.*`. Only these four shapes are accepted; nothing else reaches CDP.

use domcast_cdp::engine::{CdpTransport, EventSink, RecordingSession};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

/// What the stream needs from the recorder for takeover.
pub trait PageControl: Send + Sync + 'static {
    /// Sends a CDP command to the recorded page; resolves to its result.
    fn cdp(&self, method: &'static str, params: Value) -> BoxFuture<'_, Result<Value, String>>;
    /// Resizes the page's viewport; the recording follows (`vp` event).
    fn set_viewport(&self, w: u32, h: u32) -> BoxFuture<'_, ()>;
    /// Adds a marker to the recording (controller changes are part of the timeline).
    fn mark(&self, name: String, label: Option<String>, data: Option<Value>) -> BoxFuture<'_, ()>;
    /// Pauses state reads (none starts; changes are read on resume) and waits until none is
    /// in flight, so what happens next is wholly between two reads.
    fn pause_reads(&self) -> BoxFuture<'_, ()>;
    /// Resumes state reads; the next one starts as soon as the pacing allows.
    fn resume_reads(&self) -> BoxFuture<'_, ()>;
    /// Waits for the page to react to input: its next frame, the tasks it queued (frameworks
    /// schedule re-renders as tasks), then the frame that paints them.
    fn settle(&self) -> BoxFuture<'_, ()>;
    /// State reads begun so far; the next read's index is one more.
    fn reads_started(&self) -> BoxFuture<'_, u64>;
    /// The engine's read state, for the trace log.
    fn engine_state(&self) -> BoxFuture<'_, Value>;
}

/// Longest an input waits for the read in flight before it is dispatched anyway.
const PAUSE_BOUND_MS: u64 = 300;

/// The page's next frame, then the tasks it queued in reaction (frameworks schedule their
/// re-render as a task), then the frame that paints them.
const NEXT_FRAME: &str =
    "new Promise((r) => requestAnimationFrame(() => setTimeout(() => requestAnimationFrame(() => r(0)), 0)))";

impl<T, S> PageControl for RecordingSession<T, S>
where
    T: CdpTransport + 'static,
    S: EventSink + 'static,
{
    fn cdp(&self, method: &'static str, params: Value) -> BoxFuture<'_, Result<Value, String>> {
        Box::pin(async move { self.transport().send(None, method, params).await.map_err(|e| e.to_string()) })
    }

    fn set_viewport(&self, w: u32, h: u32) -> BoxFuture<'_, ()> {
        Box::pin(RecordingSession::set_viewport(self, w, h))
    }

    fn mark(&self, name: String, label: Option<String>, data: Option<Value>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            RecordingSession::mark(self, &name, label.as_deref(), None, data).await;
        })
    }

    fn pause_reads(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.set_reads_paused(true).await;
            // A read takes milliseconds; never wait on one unboundedly (input must flow even if
            // a read is stuck). Past the bound, the input goes ahead and the stuck read is traced.
            let start = std::time::Instant::now();
            while self.read_in_flight().await {
                if start.elapsed() > std::time::Duration::from_millis(PAUSE_BOUND_MS) {
                    if crate::trace_on() {
                        crate::trace(json!({ "ev": "pause_timeout", "t": crate::hub::wall_ms(), "engineNow": self.now_ms(), "engine": self.read_debug().await }));
                    }
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        })
    }

    fn resume_reads(&self) -> BoxFuture<'_, ()> {
        Box::pin(self.set_reads_paused(false))
    }

    fn settle(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let p = json!({ "expression": NEXT_FRAME, "awaitPromise": true, "returnByValue": true });
            let _ = self.transport().send(None, "Runtime.evaluate", p).await;
        })
    }

    fn reads_started(&self) -> BoxFuture<'_, u64> {
        Box::pin(async move { self.read_stats().await.started })
    }

    fn engine_state(&self) -> BoxFuture<'_, Value> {
        Box::pin(self.read_debug())
    }
}

/// One viewer input, in the recorded page's CSS pixels.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "k", rename_all = "lowercase")]
pub enum Input {
    /// `t`: `mousePressed` | `mouseReleased` | `mouseMoved`.
    Mouse {
        t: String,
        x: f64,
        y: f64,
        #[serde(default)]
        button: Option<String>,
        #[serde(default)]
        buttons: Option<u32>,
        #[serde(default)]
        clicks: Option<u32>,
        #[serde(default)]
        mods: Option<u32>,
    },
    Wheel {
        x: f64,
        y: f64,
        dx: f64,
        dy: f64,
        #[serde(default)]
        mods: Option<u32>,
    },
    /// `t`: `keyDown` | `keyUp` | `rawKeyDown` | `char`.
    Key {
        t: String,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        code: Option<String>,
        #[serde(default)]
        text: Option<String>,
        #[serde(default)]
        vk: Option<u32>,
        #[serde(default)]
        mods: Option<u32>,
        /// Editing commands for shortcuts (`selectAll`, `copy`, `cut`, `paste`, `undo`, `redo`),
        /// which headless Chrome does not derive from modifiers.
        #[serde(default)]
        commands: Option<Vec<String>>,
        /// Numpad/side location (`Input.dispatchKeyEvent.location`).
        #[serde(default)]
        location: Option<u32>,
    },
    /// Committed text (IME/paste): `Input.insertText`.
    Text { text: String },
}

impl Input {
    /// The CDP command replaying this input.
    pub fn to_cdp(&self) -> Result<(&'static str, Value), String> {
        let finite = |v: f64| if v.is_finite() { Ok(v) } else { Err("non-finite coordinate".to_string()) };
        Ok(match self {
            Input::Mouse { t, x, y, button, buttons, clicks, mods } => {
                if !matches!(t.as_str(), "mousePressed" | "mouseReleased" | "mouseMoved") {
                    return Err(format!("bad mouse event type '{t}'"));
                }
                let button = button.as_deref().unwrap_or("none");
                if !matches!(button, "none" | "left" | "middle" | "right" | "back" | "forward") {
                    return Err(format!("bad mouse button '{button}'"));
                }
                let mut p = json!({ "type": t, "x": finite(*x)?, "y": finite(*y)?, "button": button,
                    "modifiers": mods.unwrap_or(0) });
                if let Some(b) = buttons {
                    p["buttons"] = json!(b);
                }
                if let Some(c) = clicks {
                    p["clickCount"] = json!(c);
                }
                ("Input.dispatchMouseEvent", p)
            }
            Input::Wheel { x, y, dx, dy, mods } => (
                "Input.dispatchMouseEvent",
                json!({ "type": "mouseWheel", "x": finite(*x)?, "y": finite(*y)?, "deltaX": finite(*dx)?,
                    "deltaY": finite(*dy)?, "modifiers": mods.unwrap_or(0) }),
            ),
            Input::Key { t, key, code, text, vk, mods, commands, location } => {
                if !matches!(t.as_str(), "keyDown" | "keyUp" | "rawKeyDown" | "char") {
                    return Err(format!("bad key event type '{t}'"));
                }
                let mut p = json!({ "type": t, "modifiers": mods.unwrap_or(0) });
                if let Some(k) = key {
                    p["key"] = json!(k);
                }
                if let Some(c) = code {
                    p["code"] = json!(c);
                }
                if let Some(tx) = text {
                    p["text"] = json!(tx);
                    p["unmodifiedText"] = json!(tx);
                }
                if let Some(v) = vk {
                    p["windowsVirtualKeyCode"] = json!(v);
                    p["nativeVirtualKeyCode"] = json!(v);
                }
                if let Some(l) = location {
                    p["location"] = json!(l);
                }
                if let Some(cmds) = commands {
                    const OK: [&str; 6] = ["selectAll", "copy", "cut", "paste", "undo", "redo"];
                    if let Some(bad) = cmds.iter().find(|c| !OK.contains(&c.as_str())) {
                        return Err(format!("bad editing command '{bad}'"));
                    }
                    p["commands"] = json!(cmds);
                }
                ("Input.dispatchKeyEvent", p)
            }
            Input::Text { text } => ("Input.insertText", json!({ "text": text })),
        })
    }
}

/// Navigation by the controller: `{op, url?, s?}` (`s`: the viewer's seq for it).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Nav {
    pub op: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub s: Option<u64>,
}

/// A navigation that started: a label for the recording, and whether a new document follows.
#[derive(Debug, Clone, PartialEq)]
pub struct NavStarted {
    pub label: String,
    pub new_doc: bool,
}

/// `example.com` -> `https://example.com/`; only http(s) and `about:blank` are allowed.
pub fn normalize_url(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw == "about:blank" {
        return Ok(raw.into());
    }
    // `name:` not followed by a port number is a scheme (`javascript:`, `file:`, `data:`).
    let has_scheme = raw.split_once(':').is_some_and(|(s, rest)| {
        !s.is_empty()
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c))
            && !rest.starts_with(|c: char| c.is_ascii_digit())
    });
    let with_scheme = if has_scheme { raw.to_string() } else { format!("https://{raw}") };
    let lower = with_scheme.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) || with_scheme.len() < 10 {
        return Err(format!("refusing to navigate to '{raw}'"));
    }
    Ok(with_scheme)
}

impl Nav {
    /// Runs the navigation on the page. Returns a label for the recording's marker.
    pub async fn run(&self, ctl: &dyn PageControl) -> Result<NavStarted, String> {
        let started = |label: String, new_doc: bool| Ok(NavStarted { label, new_doc });
        match self.op.as_str() {
            "navigate" => {
                let url = normalize_url(self.url.as_deref().unwrap_or(""))?;
                let r = ctl.cdp("Page.navigate", json!({ "url": url })).await?;
                if let Some(e) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
                    return Err(format!("{e} ({url})"));
                }
                // No loaderId: a same-document navigation (fragment); no new keyframe follows.
                started(format!("navigate {url}"), r["loaderId"].as_str().is_some_and(|l| !l.is_empty()))
            }
            "reload" => {
                ctl.cdp("Page.reload", json!({})).await?;
                started("reload".into(), true)
            }
            "stop" => {
                ctl.cdp("Page.stopLoading", json!({})).await?;
                started("stop".into(), false)
            }
            "back" | "forward" => {
                let h = ctl.cdp("Page.getNavigationHistory", json!({})).await?;
                let cur = h["currentIndex"].as_i64().unwrap_or(0);
                let to = if self.op == "back" { cur - 1 } else { cur + 1 };
                let entry = h["entries"]
                    .as_array()
                    .and_then(|e| e.get(usize::try_from(to).ok()?))
                    .ok_or_else(|| format!("no history entry for {}", self.op))?;
                ctl.cdp("Page.navigateToHistoryEntry", json!({ "entryId": entry["id"] })).await?;
                started(format!("{} {}", self.op, entry["url"].as_str().unwrap_or("")), true)
            }
            other => Err(format!("bad nav op '{other}'")),
        }
    }
}

/// The page's viewport for a viewer of `w` x `h` CSS pixels (clamped to sane sizes).
pub fn viewport_size(w: f64, h: f64) -> (u32, u32) {
    let clamp = |v: f64, lo: f64, hi: f64| if v.is_finite() { v.round().clamp(lo, hi) as u32 } else { lo as u32 };
    (clamp(w, 200.0, 3840.0), clamp(h, 150.0, 2400.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_inputs_to_cdp_and_rejects_others() {
        let i: Input = serde_json::from_str(r#"{"k":"mouse","t":"mousePressed","x":10,"y":20,"button":"left","clicks":1}"#).unwrap();
        let (m, p) = i.to_cdp().unwrap();
        assert_eq!(m, "Input.dispatchMouseEvent");
        assert_eq!(p, json!({"type":"mousePressed","x":10.0,"y":20.0,"button":"left","modifiers":0,"clickCount":1}));
        let i: Input = serde_json::from_str(r#"{"k":"key","t":"keyDown","key":"a","code":"KeyA","text":"a","vk":65}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap().1["windowsVirtualKeyCode"], 65);
        let i: Input = serde_json::from_str(r#"{"k":"text","text":"héllo"}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap(), ("Input.insertText", json!({"text":"héllo"})));
        let i: Input = serde_json::from_str(r#"{"k":"wheel","x":1,"y":2,"dx":0,"dy":120}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap().1["type"], "mouseWheel");
        let bad: Input = serde_json::from_str(r#"{"k":"mouse","t":"Runtime.evaluate","x":0,"y":0}"#).unwrap();
        assert!(bad.to_cdp().is_err());
        assert!(serde_json::from_str::<Input>(r#"{"k":"eval","expression":"1"}"#).is_err());
        let i: Input = serde_json::from_str(r#"{"k":"key","t":"rawKeyDown","key":"a","mods":4,"commands":["selectAll"]}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap().1["commands"], json!(["selectAll"]));
        let bad: Input = serde_json::from_str(r#"{"k":"key","t":"rawKeyDown","commands":["deleteEverything"]}"#).unwrap();
        assert!(bad.to_cdp().is_err());
    }

    #[test]
    fn nav_urls_and_viewport() {
        assert_eq!(normalize_url("example.com").unwrap(), "https://example.com");
        assert_eq!(normalize_url("http://localhost:8000/x").unwrap(), "http://localhost:8000/x");
        assert!(normalize_url("javascript:alert(1)").is_err());
        assert!(normalize_url("file:///etc/passwd").is_err());
        assert_eq!(normalize_url("localhost:8000/a").unwrap(), "https://localhost:8000/a");
        assert_eq!(viewport_size(10.0, 99999.0), (200, 2400));
        assert_eq!(viewport_size(f64::NAN, 700.4), (200, 700));
    }
}
