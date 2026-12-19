//! Takeover: `INPUT` frames from the viewer holding control, replayed on the recorded page with
//! CDP `Input.*`. Only these four shapes are accepted; nothing else reaches CDP.

use domcast_cdp::engine::{CdpTransport, EventSink, RecordingSession};
use futures_util::future::BoxFuture;
use serde::Deserialize;
use serde_json::{Value, json};

/// What the stream needs from the recorder for takeover.
pub trait PageControl: Send + Sync + 'static {
    /// Sends a CDP command to the recorded page.
    fn cdp(&self, method: &'static str, params: Value) -> BoxFuture<'_, Result<(), String>>;
    /// Adds a marker to the recording (controller changes are part of the timeline).
    fn mark(&self, name: String, label: Option<String>, data: Option<Value>) -> BoxFuture<'_, ()>;
}

impl<T, S> PageControl for RecordingSession<T, S>
where
    T: CdpTransport + 'static,
    S: EventSink + 'static,
{
    fn cdp(&self, method: &'static str, params: Value) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move { self.transport().send(method, params).await.map(|_| ()).map_err(|e| e.to_string()) })
    }

    fn mark(&self, name: String, label: Option<String>, data: Option<Value>) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            RecordingSession::mark(self, &name, label.as_deref(), None, data).await;
        })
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
            Input::Key { t, key, code, text, vk, mods } => {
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
                }
                ("Input.dispatchKeyEvent", p)
            }
            Input::Text { text } => ("Input.insertText", json!({ "text": text })),
        })
    }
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
    }
}
