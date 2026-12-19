//! Takeover: `INPUT` frames from the viewer holding control, replayed on the recorded page with
//! CDP `Input.*` (a viewer's native scroll without a wheel as its offset, see [`scroll_to`]).
//! Only the shapes of [`Input`] are accepted; nothing else reaches CDP.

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
    /// The page's `backendNodeId` of a recorded node id (`.dcast` ids are the engine's own).
    fn page_backend(&self, id: u32) -> Option<u64>;
    /// The top frame's isolated world, where page JS never runs.
    fn isolated_context(&self) -> BoxFuture<'_, Option<i64>> {
        Box::pin(async { None })
    }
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

    fn page_backend(&self, id: u32) -> Option<u64> {
        RecordingSession::page_backend(self, id)
    }

    fn isolated_context(&self) -> BoxFuture<'_, Option<i64>> {
        Box::pin(RecordingSession::isolated_context(self))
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
        /// Presses and releases: the node the viewer saw under the pointer, and where in its
        /// border box (`fx`, `fy` in 0..1). Lets the server aim at it when the page's layout
        /// differs from the replica's (see `aim`).
        #[serde(default)]
        id: Option<u32>,
        #[serde(default)]
        fx: Option<f64>,
        #[serde(default)]
        fy: Option<f64>,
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
    /// Text no key typed (input method, emoji picker, paste, drop, autofill): `Input.insertText`.
    /// With `id` and `sel` it goes to that field, in place of its characters `sel.0..sel.1` (UTF-16;
    /// see [`place`]); empty text deletes them.
    Text {
        text: String,
        #[serde(default)]
        id: Option<u32>,
        #[serde(default)]
        sel: Option<(u32, u32)>,
    },
    /// The viewer chose option `i` (value `v`, label `label`) of `<select>` `id` in its own
    /// native picker: the browser draws the picker, so it is never in the page's DOM (see
    /// [`choose`]).
    Choice {
        id: u32,
        i: u32,
        #[serde(default)]
        v: String,
        #[serde(default)]
        label: String,
    },
    /// The viewer scrolled scroller `id` (0: the document) to `x`, `y` natively without a wheel
    /// (a scrollbar drag, autoscroll): the user's action as state (see [`scroll_to`]).
    Scroll { id: u32, x: f64, y: f64 },
    /// The viewer set `<input>` `id` (date, time, month, week, datetime-local, color) to `v` in
    /// its own native picker: the browser draws those pickers, never the page (see [`set_value`]).
    Value { id: u32, v: String },
    /// The viewer answered the page's JS dialog (alert/confirm/prompt/beforeunload).
    Dialog {
        accept: bool,
        #[serde(default)]
        text: Option<String>,
    },
}

impl Input {
    /// The CDP command replaying this input.
    pub fn to_cdp(&self) -> Result<(&'static str, Value), String> {
        let finite = |v: f64| if v.is_finite() { Ok(v) } else { Err("non-finite coordinate".to_string()) };
        Ok(match self {
            Input::Mouse { t, x, y, button, buttons, clicks, mods, .. } => {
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
            Input::Text { text, .. } if text.is_empty() => (
                "Input.dispatchKeyEvent",
                json!({ "type": "rawKeyDown", "key": "Backspace", "code": "Backspace", "windowsVirtualKeyCode": 8, "nativeVirtualKeyCode": 8 }),
            ),
            Input::Text { text, .. } => ("Input.insertText", json!({ "text": text })),
            Input::Dialog { accept, text } => {
                let mut p = json!({ "accept": accept });
                if let Some(t) = text {
                    p["promptText"] = json!(t);
                }
                ("Page.handleJavaScriptDialog", p)
            }
            Input::Choice { .. } => return Err("a choice is a key sequence (see choose)".into()),
            Input::Scroll { .. } => return Err("a scroll is state (see scroll_to)".into()),
            Input::Value { .. } => return Err("a value is a key sequence (see set_value)".into()),
        })
    }
}

/// Enabled options between the selected one and option `i` of a single-choice `<select>`
/// (negative: above it), or null when the page's option `i` is not the one the viewer chose
/// (the lists differ) or cannot be chosen. Disabled options and options of disabled groups
/// are skipped, as the picker's keys skip them.
const CHOICE_STEPS: &str = "function(i,v,l){if(this.localName!=='select'||this.multiple||this.size>1||this.disabled)return null;\
const on=(o)=>!o.disabled&&!(o.parentElement&&o.parentElement.localName==='optgroup'&&o.parentElement.disabled);\
const o=this.options[i];if(!o||o.value!==v||o.text!==l||!on(o))return null;\
let n=0,c=this.selectedIndex;if(i>c){for(let k=c+1;k<=i;k++)n+=on(this.options[k]);}else{for(let k=i;k<c;k++)n-=on(this.options[k]);}return n;}";

/// Chooses option `i` of `<select>` `id` as a user does in the browser's own picker: focus,
/// open the picker (Alt+Down), move to the option (arrows skip what cannot be chosen), Enter.
/// The page gets one trusted `input` and `change`, as from a click in the picker. Nothing is
/// sent when the page's list no longer has the chosen option at `i` (the viewer's prediction
/// then rolls back at the ack).
pub async fn choose(ctl: &dyn PageControl, id: u32, i: u32, v: &str, label: &str) -> bool {
    let Some(id) = ctl.page_backend(id) else { return false };
    let Some(obj) = ctl.cdp("DOM.resolveNode", json!({ "backendNodeId": id, "objectGroup": "domcast" })).await.ok().and_then(|r| r.pointer("/object/objectId").and_then(|o| o.as_str()).map(String::from)) else {
        return false;
    };
    let steps = ctl
        .cdp("Runtime.callFunctionOn", json!({ "objectId": obj, "functionDeclaration": CHOICE_STEPS, "arguments": [{ "value": i }, { "value": v }, { "value": label }], "returnByValue": true }))
        .await
        .ok()
        .and_then(|r| r.pointer("/result/value").and_then(|n| n.as_i64()));
    let Some(steps) = steps else { return false };
    if steps == 0 {
        return true;
    }
    let _ = ctl.cdp("DOM.focus", json!({ "backendNodeId": id })).await;
    let key = |k: &'static str, vk: u32, mods: u32| {
        [("rawKeyDown", json!({ "type": "rawKeyDown", "key": k, "code": k, "windowsVirtualKeyCode": vk, "modifiers": mods })), ("keyUp", json!({ "type": "keyUp", "key": k, "code": k, "windowsVirtualKeyCode": vk, "modifiers": mods }))]
    };
    let (arrow, vk) = if steps > 0 { ("ArrowDown", 40) } else { ("ArrowUp", 38) };
    let mut seq: Vec<Value> = key("ArrowDown", 40, 1).into_iter().map(|(_, p)| p).collect();
    for _ in 0..steps.unsigned_abs() {
        seq.extend(key(arrow, vk, 0).into_iter().map(|(_, p)| p));
    }
    seq.push(json!({ "type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13, "text": "\r" }));
    seq.push(json!({ "type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13 }));
    for p in seq {
        let _ = ctl.cdp("Input.dispatchKeyEvent", p).await;
    }
    true
}

const SCROLL_TO: &str = "function(x,y){(this.nodeType===9?this.scrollingElement:this).scrollTo(x,y)}";

/// Scrolls scroller `id` (an engine node id; 0: the top document) to `x`, `y`, as the viewer's
/// own scroll left it. Run in the isolated world, so page JS cannot intercept it; the page sees
/// the scroll as from a scrollbar. A node of another frame runs in that frame's main world.
pub async fn scroll_to(ctl: &dyn PageControl, id: u32, x: f64, y: f64) -> bool {
    if !x.is_finite() || !y.is_finite() {
        return false;
    }
    // Engine ids are not the page's: the node's backend id comes from the engine's allocator.
    let backend = match id {
        0 => None,
        id => match ctl.page_backend(id) {
            Some(b) => Some(b),
            None => return false,
        },
    };
    let ctx = ctl.isolated_context().await;
    let args = json!([{ "value": x }, { "value": y }]);
    let call = if id == 0 {
        let Some(ctx) = ctx else { return false };
        json!({ "executionContextId": ctx, "functionDeclaration": "function(x,y){document.scrollingElement.scrollTo(x,y)}", "arguments": args })
    } else {
        let Some(obj) = isolated_object(ctl, ctx, backend).await else { return false };
        json!({ "objectId": obj, "functionDeclaration": SCROLL_TO, "arguments": args })
    };
    ctl.cdp("Runtime.callFunctionOn", call).await.is_ok()
}

/// A node as an object of the isolated world `ctx` (one of another frame: of that frame's main
/// world).
async fn isolated_object(ctl: &dyn PageControl, ctx: Option<i64>, backend: Option<u64>) -> Option<String> {
    let resolve = |ctx: Option<i64>| {
        let mut p = json!({ "backendNodeId": backend, "objectGroup": "domcast" });
        if let Some(c) = ctx {
            p["executionContextId"] = json!(c);
        }
        ctl.cdp("DOM.resolveNode", p)
    };
    let obj = match resolve(ctx).await {
        Ok(r) => r,
        Err(_) => resolve(None).await.ok()?,
    };
    obj.pointer("/object/objectId").and_then(|o| o.as_str()).map(String::from)
}

/// (`select()` also works where a selection cannot be set: an email field.)
const SELECT: &str = "function(a,b){if(a===0&&b>=this.value.length)this.select();else this.setSelectionRange(a,b)}";

/// Focuses text field `id` (an engine node id) and selects its characters `a..b`: where the text
/// that follows goes, as the viewer's browser put it there. False if there is no such field now.
pub async fn place(ctl: &dyn PageControl, id: u32, (a, b): (u32, u32)) -> bool {
    let Some(backend) = ctl.page_backend(id) else { return false };
    if ctl.cdp("DOM.focus", json!({ "backendNodeId": backend })).await.is_err() {
        return false;
    }
    let ctx = ctl.isolated_context().await;
    let Some(obj) = isolated_object(ctl, ctx, Some(backend)).await else { return false };
    let call = json!({ "objectId": obj, "functionDeclaration": SELECT, "arguments": [{ "value": a }, { "value": b }] });
    ctl.cdp("Runtime.callFunctionOn", call).await.is_ok_and(|r| r.get("exceptionDetails").is_none())
}

/// What to type in each field of a date/time `<input>` (fields in the order the browser lays
/// them out, e.g. `month day year`) for the value `v` (the input's `value` format); `""` for a
/// field to clear. The hour is 12-hour when the browser shows an AM/PM field.
pub fn field_keys(v: &str, fields: &[String]) -> Vec<String> {
    let (date, time) = v.split_once('T').unwrap_or(if v.contains(':') { ("", v) } else { (v, "") });
    let d: Vec<&str> = date.split('-').collect();
    let t: Vec<&str> = time.split([':', '.']).collect();
    let h: Option<u32> = t.first().and_then(|h| h.parse().ok());
    let twelve = fields.iter().any(|f| f == "ampm");
    let part = |f: &str| -> Option<String> {
        Some(match f {
            "year" => d.first()?.to_string(),
            "month" => d.get(1)?.to_string(),
            "day" => d.get(2)?.to_string(),
            "week" => d.get(1)?.trim_start_matches('W').to_string(),
            "hour" if twelve => format!("{:02}", (h? + 11) % 12 + 1),
            "hour" => format!("{:02}", h?),
            "ampm" => (if h? >= 12 { "P" } else { "A" }).to_string(),
            "minute" => t.get(1)?.to_string(),
            "second" => t.get(2)?.to_string(),
            "millisecond" => t.get(3)?.to_string(),
            _ => return None,
        })
    };
    fields.iter().map(|f| if v.is_empty() { String::new() } else { part(f).unwrap_or_default() }).collect()
}

/// Sets `<input>` `id` to `v` as a user does: each field of a date/time input is focused and
/// typed (trusted keys: the page gets trusted `input`/`change` events), in the browser's own
/// field order (its UA shadow tree, the engine's truth). A colour has no keyboard entry: its
/// value is set and `input`/`change` are dispatched (not trusted; the only way in).
pub async fn set_value(ctl: &dyn PageControl, id: u32, v: &str) -> bool {
    let Some(id) = ctl.page_backend(id) else { return false };
    let Ok(node) = ctl.cdp("DOM.describeNode", json!({ "backendNodeId": id, "depth": -1, "pierce": true })).await else { return false };
    let attr = |n: &Value, name: &str| -> Option<String> {
        let a = n.get("attributes")?.as_array()?;
        a.chunks(2).find(|c| c[0] == name).and_then(|c| c[1].as_str()).map(|s| s.to_ascii_lowercase())
    };
    let node = &node["node"];
    if node["localName"] != "input" {
        return false;
    }
    let ty = attr(node, "type").unwrap_or_default();
    if ty == "color" {
        const SET: &str = "function(v){this.value=v;this.dispatchEvent(new Event('input',{bubbles:true}));this.dispatchEvent(new Event('change',{bubbles:true}));}";
        let Some(obj) = ctl.cdp("DOM.resolveNode", json!({ "backendNodeId": id, "objectGroup": "domcast" })).await.ok().and_then(|r| r.pointer("/object/objectId").and_then(|o| o.as_str()).map(String::from)) else {
            return false;
        };
        return ctl.cdp("Runtime.callFunctionOn", json!({ "objectId": obj, "functionDeclaration": SET, "arguments": [{ "value": v }] })).await.is_ok();
    }
    let mut fields: Vec<(String, u64)> = Vec::new();
    fn walk(n: &Value, out: &mut Vec<(String, u64)>) {
        if let Some(a) = n.get("attributes").and_then(|a| a.as_array()) {
            for c in a.chunks(2) {
                if c[0] == "pseudo"
                    && let Some(f) = c[1].as_str().and_then(|p| p.strip_prefix("-webkit-datetime-edit-")).and_then(|p| p.strip_suffix("-field"))
                    && f != "fields-wrapper"
                    && let Some(b) = n.get("backendNodeId").and_then(|b| b.as_u64())
                {
                    out.push((f.to_string(), b));
                }
            }
        }
        for k in ["shadowRoots", "children"] {
            for c in n.get(k).and_then(|c| c.as_array()).into_iter().flatten() {
                walk(c, out);
            }
        }
    }
    walk(node, &mut fields);
    if fields.is_empty() {
        return false;
    }
    let names: Vec<String> = fields.iter().map(|f| f.0.clone()).collect();
    for ((_, b), text) in fields.iter().zip(field_keys(v, &names)) {
        let _ = ctl.cdp("DOM.focus", json!({ "backendNodeId": b })).await;
        if text.is_empty() {
            for t in ["rawKeyDown", "keyUp"] {
                let _ = ctl.cdp("Input.dispatchKeyEvent", json!({ "type": t, "key": "Backspace", "code": "Backspace", "windowsVirtualKeyCode": 8 })).await;
            }
        }
        for ch in text.chars() {
            let k = ch.to_string();
            let _ = ctl.cdp("Input.dispatchKeyEvent", json!({ "type": "keyDown", "key": k, "text": k, "unmodifiedText": k })).await;
            let _ = ctl.cdp("Input.dispatchKeyEvent", json!({ "type": "keyUp", "key": k })).await;
        }
    }
    true
}

/// A press on a `<select>`, colour or date input opens the browser's own picker on the page,
/// which a viewer never sees (it draws its own): close it, so the element keeps the focus and
/// the keyboard as in a browser whose picker the user dismissed. Escape goes to the open picker,
/// not the page, and is sent only while one is open (`:open`).
pub async fn close_picker(ctl: &dyn PageControl) {
    const OPEN: &str = "(()=>{let a=document.activeElement;while(a&&a.shadowRoot&&a.shadowRoot.activeElement)a=a.shadowRoot.activeElement;try{return !!a&&a.matches(':open')}catch(e){return false}})()";
    let open = ctl.cdp("Runtime.evaluate", json!({ "expression": OPEN, "returnByValue": true })).await.ok().and_then(|r| r.pointer("/result/value").and_then(|v| v.as_bool()));
    if open == Some(true) {
        for t in ["rawKeyDown", "keyUp"] {
            let _ = ctl.cdp("Input.dispatchKeyEvent", json!({ "type": t, "key": "Escape", "code": "Escape", "windowsVirtualKeyCode": 27 })).await;
        }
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

/// A navigation that started: a label for the recording, whether a new document follows, and
/// where it goes (when known).
#[derive(Debug, Clone, PartialEq)]
pub struct NavStarted {
    pub label: String,
    pub new_doc: bool,
    pub url: Option<String>,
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
        let started = |label: String, new_doc: bool, url: Option<String>| Ok(NavStarted { label, new_doc, url });
        match self.op.as_str() {
            "navigate" => {
                let url = normalize_url(self.url.as_deref().unwrap_or(""))?;
                let r = ctl.cdp("Page.navigate", json!({ "url": url })).await?;
                if let Some(e) = r["errorText"].as_str().filter(|e| !e.is_empty()) {
                    return Err(format!("{e} ({url})"));
                }
                // No loaderId: a same-document navigation (fragment); no new keyframe follows.
                started(format!("navigate {url}"), r["loaderId"].as_str().is_some_and(|l| !l.is_empty()), Some(url))
            }
            "reload" => {
                ctl.cdp("Page.reload", json!({})).await?;
                started("reload".into(), true, None)
            }
            "stop" => {
                ctl.cdp("Page.stopLoading", json!({})).await?;
                started("stop".into(), false, None)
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
                // A history entry of the same document (an SPA route) commits as a `nav` event to
                // its URL, not a new document.
                let url = entry["url"].as_str().unwrap_or("").to_string();
                started(format!("{} {url}", self.op), true, Some(url))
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
        let i: Input = serde_json::from_str(r#"{"k":"text","text":"","id":7,"sel":[1,3]}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap().1["key"], json!("Backspace"), "no text: what it replaces is deleted");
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

/// A press or release is aimed at what the viewer saw: the node under its pointer. The raw
/// point is hit-tested on the page: on that node (or inside it), it is used as is. Otherwise
/// (the page's layout differs from the replica's while it loads, or something now covers
/// the point) the press goes to the same relative place in the node's current border box, if
/// that point hit-tests to the node; else the raw point stays. Moves, hovers and wheel stay
/// raw. Returns the point to use and the drift when moved.
pub async fn aim(ctl: &dyn PageControl, input: &Input) -> Option<((f64, f64), (f64, f64))> {
    let Input::Mouse { t, x, y, id: Some(id), fx, fy, .. } = input else { return None };
    if t == "mouseMoved" {
        return None;
    }
    let id = &ctl.page_backend(*id)?;
    // Input and box models are in viewport coordinates; the hit test takes document ones.
    let page = ctl.cdp("Page.getLayoutMetrics", json!({})).await.ok();
    let at = |k: &str| page.as_ref().and_then(|m| m.pointer(&format!("/cssLayoutViewport/{k}"))).and_then(|v| v.as_f64()).unwrap_or(0.0);
    let (sx, sy) = (at("pageX"), at("pageY"));
    let lands_on = |px: f64, py: f64| async move {
        let hit = ctl
            .cdp("DOM.getNodeForLocation", json!({ "x": (px + sx).round() as i64, "y": (py + sy).round() as i64, "includeUserAgentShadowDOM": false, "ignorePointerEventsNone": true }))
            .await
            .ok()?
            .get("backendNodeId")?
            .as_u64()?;
        if hit == *id {
            return Some(true);
        }
        let obj = |b: u64| async move {
            ctl.cdp("DOM.resolveNode", json!({ "backendNodeId": b, "objectGroup": "domcast" })).await.ok()?.pointer("/object/objectId")?.as_str().map(String::from)
        };
        let (target, hit) = (obj(*id).await?, obj(hit).await?);
        let r = ctl
            .cdp(
                "Runtime.callFunctionOn",
                json!({ "objectId": target, "functionDeclaration": "function(h){for(let n=h;n;n=n.parentNode||n.host)if(n===this)return true;return false}",
                    "arguments": [{ "objectId": hit }], "returnByValue": true }),
            )
            .await
            .ok()?;
        r.pointer("/result/value")?.as_bool()
    };
    if lands_on(*x, *y).await != Some(false) {
        return None; // on the node (or nothing to tell): the raw point
    }
    let model = ctl.cdp("DOM.getBoxModel", json!({ "backendNodeId": id })).await.ok()?;
    let q: Vec<f64> = model.pointer("/model/border")?.as_array()?.iter().filter_map(|v| v.as_f64()).collect();
    if q.len() < 8 {
        return None;
    }
    let (x0, x1) = (q[0].min(q[2]).min(q[4]).min(q[6]), q[0].max(q[2]).max(q[4]).max(q[6]));
    let (y0, y1) = (q[1].min(q[3]).min(q[5]).min(q[7]), q[1].max(q[3]).max(q[5]).max(q[7]));
    if x1 - x0 < 1.0 || y1 - y0 < 1.0 {
        return None;
    }
    let nx = (x0 + fx.unwrap_or(0.5).clamp(0.0, 1.0) * (x1 - x0)).clamp(x0 + 0.5, x1 - 0.5);
    let ny = (y0 + fy.unwrap_or(0.5).clamp(0.0, 1.0) * (y1 - y0)).clamp(y0 + 0.5, y1 - 0.5);
    if lands_on(nx, ny).await != Some(true) {
        return None; // covered there too, or off screen: the raw point
    }
    Some(((nx, ny), (nx - x, ny - y)))
}

#[cfg(test)]
mod aim_tests {
    use super::*;

    /// A page: node 7 (a button) whose box is `button`; node 9 covers `cover` (a sticky
    /// header); node 8 is the button's label inside it. Hit-testing answers by those boxes.
    struct Page {
        button: (f64, f64, f64, f64),
        cover: Option<(f64, f64, f64, f64)>,
        /// How far the page is scrolled: the hit test takes document coordinates.
        scroll_y: f64,
    }

    fn inside(b: (f64, f64, f64, f64), x: f64, y: f64) -> bool {
        x >= b.0 && x <= b.0 + b.2 && y >= b.1 && y <= b.1 + b.3
    }

    impl PageControl for Page {
        fn cdp(&self, method: &'static str, p: Value) -> BoxFuture<'_, Result<Value, String>> {
            Box::pin(async move {
                Ok(match method {
                    "Page.getLayoutMetrics" => json!({ "cssLayoutViewport": { "pageX": 0, "pageY": self.scroll_y } }),
                    "DOM.getNodeForLocation" => {
                        let (x, y) = (p["x"].as_f64().unwrap(), p["y"].as_f64().unwrap() - self.scroll_y);
                        let hit = if self.cover.is_some_and(|c| inside(c, x, y)) {
                            9
                        } else if inside(self.button, x, y) {
                            8 // the label inside the button
                        } else {
                            1 // the body
                        };
                        json!({ "backendNodeId": hit })
                    }
                    "DOM.resolveNode" => json!({ "object": { "objectId": p["backendNodeId"].to_string() } }),
                    // Is the hit (argument) the target (this) or inside it? 8 is inside 7.
                    "Runtime.callFunctionOn" => {
                        let (this, hit) = (p["objectId"].as_str().unwrap().to_string(), p["arguments"][0]["objectId"].as_str().unwrap().to_string());
                        json!({ "result": { "value": this == hit || (this == "7" && hit == "8") } })
                    }
                    "DOM.getBoxModel" => {
                        let (x, y, w, h) = self.button;
                        json!({ "model": { "border": [x, y, x + w, y, x + w, y + h, x, y + h] } })
                    }
                    _ => Value::Null,
                })
            })
        }
        fn set_viewport(&self, _: u32, _: u32) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn mark(&self, _: String, _: Option<String>, _: Option<Value>) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn pause_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn resume_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn settle(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn reads_started(&self) -> BoxFuture<'_, u64> {
            Box::pin(async { 0 })
        }
        fn engine_state(&self) -> BoxFuture<'_, Value> {
            Box::pin(async { Value::Null })
        }
        /// The viewer's node 1 is the page's backend node 7 (the engine owns the id space).
        fn page_backend(&self, id: u32) -> Option<u64> {
            Some(u64::from(id) + 6)
        }
    }

    fn press(x: f64, y: f64) -> Input {
        Input::Mouse { t: "mousePressed".into(), x, y, button: Some("left".into()), buttons: Some(1), clicks: Some(1), mods: None, id: Some(1), fx: Some(0.25), fy: Some(0.5) }
    }

    #[tokio::test]
    async fn a_press_aimed_at_what_the_viewer_saw() {
        // The replica showed the button at (100, 100); the page's layout put it 40 px lower
        // (a font or image landed there first): the press goes to the button.
        let page = Page { button: (100.0, 140.0, 80.0, 20.0), cover: None, scroll_y: 0.0 };
        let ((x, y), (dx, dy)) = aim(&page, &press(120.0, 110.0)).await.expect("aimed");
        assert_eq!((x, y), (120.0, 150.0));
        assert_eq!((dx, dy), (0.0, 40.0));
        // The raw point is on the button (its label): raw.
        let same = Page { button: (100.0, 100.0, 80.0, 20.0), cover: None, scroll_y: 0.0 };
        assert!(aim(&same, &press(120.0, 110.0)).await.is_none());
        // Inside the button's box but covered (a sticky header moved in), and the button's
        // other spots covered too: no point hits it, so the raw point stays.
        let covered = Page { button: (100.0, 100.0, 80.0, 20.0), cover: Some((0.0, 0.0, 1000.0, 130.0)), scroll_y: 0.0 };
        assert!(aim(&covered, &press(120.0, 110.0)).await.is_none());
        // On a page scrolled by 2,000 px the raw point on the button is still on it (the hit
        // test is asked at the document point), and the displaced one is still aimed.
        let scrolled = Page { button: (100.0, 100.0, 80.0, 20.0), cover: None, scroll_y: 2000.0 };
        assert!(aim(&scrolled, &press(120.0, 110.0)).await.is_none(), "on the button: raw");
        let scrolled = Page { button: (100.0, 140.0, 80.0, 20.0), cover: None, scroll_y: 2000.0 };
        assert_eq!(aim(&scrolled, &press(120.0, 110.0)).await.expect("aimed").0, (120.0, 150.0));
        // Moves stay raw.
        let mv = Input::Mouse { t: "mouseMoved".into(), x: 120.0, y: 110.0, button: None, buttons: None, clicks: None, mods: None, id: Some(7), fx: Some(0.5), fy: Some(0.5) };
        assert!(aim(&page, &mv).await.is_none());
    }
}

#[cfg(test)]
mod choice_tests {
    use super::*;
    use std::sync::Mutex;

    /// A page whose select answers `steps` (null: the chosen option is not the page's) and
    /// that records what it is sent.
    struct Page {
        steps: Value,
        sent: Mutex<Vec<(String, Value)>>,
    }

    impl PageControl for Page {
        fn cdp(&self, method: &'static str, p: Value) -> BoxFuture<'_, Result<Value, String>> {
            self.sent.lock().unwrap().push((method.to_string(), p.clone()));
            Box::pin(async move {
                Ok(match method {
                    "DOM.resolveNode" => json!({ "object": { "objectId": "sel" } }),
                    "Runtime.callFunctionOn" => json!({ "result": { "value": self.steps } }),
                    _ => json!({}),
                })
            })
        }
        fn set_viewport(&self, _: u32, _: u32) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn mark(&self, _: String, _: Option<String>, _: Option<Value>) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn pause_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn resume_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn settle(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn reads_started(&self) -> BoxFuture<'_, u64> {
            Box::pin(async { 0 })
        }
        fn engine_state(&self) -> BoxFuture<'_, Value> {
            Box::pin(async { Value::Null })
        }
        /// The viewer's select 7 is the page's backend node 107.
        fn page_backend(&self, id: u32) -> Option<u64> {
            Some(u64::from(id) + 100)
        }
    }

    async fn keys(steps: Value) -> (bool, Vec<String>) {
        let page = Page { steps, sent: Mutex::new(Vec::new()) };
        let ok = choose(&page, 7, 3, "c", "C").await;
        let sent = page.sent.into_inner().unwrap();
        let check = sent.iter().find(|(m, _)| m == "Runtime.callFunctionOn").expect("asks the page");
        assert_eq!(check.1["arguments"], json!([{ "value": 3 }, { "value": "c" }, { "value": "C" }]), "the option is checked by index, value and label");
        for (m, p) in sent.iter().filter(|(m, _)| m.starts_with("DOM.")) {
            assert_eq!(p["backendNodeId"], json!(107), "{m} addresses the page's node, not the recorded id");
        }
        let keys = sent
            .iter()
            .filter(|(m, _)| m == "Input.dispatchKeyEvent")
            .map(|(_, p)| format!("{}{}{}", p["type"].as_str().unwrap(), if p["modifiers"] == json!(1) { "+Alt " } else { " " }, p["key"].as_str().unwrap()))
            .collect();
        (ok, keys)
    }

    #[tokio::test]
    async fn a_choice_is_the_pickers_keys_and_one_enter() {
        // Two choosable options below the selected one: open the picker, two downs, Enter.
        let (ok, k) = keys(json!(2)).await;
        assert!(ok);
        assert_eq!(k, ["rawKeyDown+Alt ArrowDown", "keyUp+Alt ArrowDown", "rawKeyDown ArrowDown", "keyUp ArrowDown", "rawKeyDown ArrowDown", "keyUp ArrowDown", "keyDown Enter", "keyUp Enter"]);
        // Above it: ups.
        let (_, k) = keys(json!(-1)).await;
        assert_eq!(&k[2..4], ["rawKeyDown ArrowUp", "keyUp ArrowUp"]);
        // Already chosen: nothing to send.
        assert_eq!(keys(json!(0)).await, (true, vec![]));
        // The page's option at that index is another one (its list changed): nothing is sent,
        // and the viewer's prediction rolls back at the ack.
        assert_eq!(keys(Value::Null).await, (false, vec![]));
    }

    struct Iso(Page);
    impl PageControl for Iso {
        fn cdp(&self, method: &'static str, p: Value) -> BoxFuture<'_, Result<Value, String>> {
            self.0.cdp(method, p)
        }
        fn set_viewport(&self, _: u32, _: u32) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn mark(&self, _: String, _: Option<String>, _: Option<Value>) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn pause_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn resume_reads(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn settle(&self) -> BoxFuture<'_, ()> {
            Box::pin(async {})
        }
        fn reads_started(&self) -> BoxFuture<'_, u64> {
            Box::pin(async { 0 })
        }
        fn engine_state(&self) -> BoxFuture<'_, Value> {
            Box::pin(async { Value::Null })
        }
        fn page_backend(&self, id: u32) -> Option<u64> {
            self.0.page_backend(id)
        }
        fn isolated_context(&self) -> BoxFuture<'_, Option<i64>> {
            Box::pin(async { Some(42) })
        }
    }

    #[tokio::test]
    async fn text_is_placed_in_its_field() {
        let i: Input = serde_json::from_str(r#"{"k":"text","text":"é","id":7,"sel":[3,4]}"#).unwrap();
        assert_eq!(i, Input::Text { text: "é".into(), id: Some(7), sel: Some((3, 4)) });
        assert_eq!(i.to_cdp().unwrap(), ("Input.insertText", json!({ "text": "é" })));
        let page = Iso(Page { steps: Value::Null, sent: Mutex::new(Vec::new()) });
        assert!(place(&page, 7, (3, 4)).await);
        let sent = page.0.sent.into_inner().unwrap();
        assert_eq!(sent[0], ("DOM.focus".to_string(), json!({ "backendNodeId": 107 })));
        assert_eq!(sent[1].1, json!({ "backendNodeId": 107, "objectGroup": "domcast", "executionContextId": 42 }));
        assert_eq!(sent[2].0, "Runtime.callFunctionOn");
        assert_eq!(sent[2].1["arguments"], json!([{ "value": 3 }, { "value": 4 }]));
    }

    #[tokio::test]
    async fn a_scroll_is_set_in_the_isolated_world() {
        let i: Input = serde_json::from_str(r#"{"k":"scroll","id":7,"x":0,"y":300}"#).unwrap();
        assert_eq!(i, Input::Scroll { id: 7, x: 0.0, y: 300.0 });
        assert!(i.to_cdp().is_err(), "state, not an Input.* event");
        // An element: engine id 7 is the page's node 107, resolved in the isolated world and scrolled there.
        let page = Iso(Page { steps: Value::Null, sent: Mutex::new(Vec::new()) });
        assert!(scroll_to(&page, 7, 0.0, 300.0).await);
        let sent = page.0.sent.into_inner().unwrap();
        assert_eq!(sent[0], ("DOM.resolveNode".to_string(), json!({ "backendNodeId": 107, "objectGroup": "domcast", "executionContextId": 42 })));
        assert_eq!(sent[1].0, "Runtime.callFunctionOn");
        assert_eq!(sent[1].1["objectId"], "sel");
        assert_eq!(sent[1].1["arguments"], json!([{ "value": 0.0 }, { "value": 300.0 }]));
        // The document: its scrolling element, in the isolated world.
        let page = Iso(Page { steps: Value::Null, sent: Mutex::new(Vec::new()) });
        assert!(scroll_to(&page, 0, 0.0, 120.0).await);
        let sent = page.0.sent.into_inner().unwrap();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].1["executionContextId"], 42);
        // Without an isolated world the document is not scrolled from the page's own; bad numbers never reach CDP.
        let page = Page { steps: Value::Null, sent: Mutex::new(Vec::new()) };
        assert!(!scroll_to(&page, 0, 0.0, 120.0).await);
        assert!(!scroll_to(&page, 7, f64::NAN, 1.0).await);
        assert!(page.sent.into_inner().unwrap().is_empty());
    }

    #[test]
    fn a_date_value_is_typed_field_by_field_in_the_browsers_order() {
        let f = |v: &str, fs: &str| field_keys(v, &fs.split(' ').map(String::from).collect::<Vec<_>>());
        assert_eq!(f("2026-03-07", "month day year"), ["03", "07", "2026"]);
        assert_eq!(f("2026-03-07", "day month year"), ["07", "03", "2026"]);
        assert_eq!(f("21:30", "hour minute ampm"), ["09", "30", "P"]);
        assert_eq!(f("00:05", "hour minute ampm"), ["12", "05", "A"]);
        assert_eq!(f("21:30", "hour minute"), ["21", "30"]);
        assert_eq!(f("2026-W05", "week year"), ["05", "2026"]);
        assert_eq!(f("2026-03", "month year"), ["03", "2026"]);
        assert_eq!(f("2026-11-07T09:30", "month day year hour minute ampm"), ["11", "07", "2026", "09", "30", "A"]);
        assert_eq!(f("", "month day year"), ["", "", ""], "a cleared value clears every field");
    }

    #[test]
    fn a_dialog_answer_is_handle_javascript_dialog() {
        let i: Input = serde_json::from_str(r#"{"k":"dialog","accept":true,"text":"hi"}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap(), ("Page.handleJavaScriptDialog", json!({ "accept": true, "promptText": "hi" })));
        let i: Input = serde_json::from_str(r#"{"k":"dialog","accept":false}"#).unwrap();
        assert_eq!(i.to_cdp().unwrap(), ("Page.handleJavaScriptDialog", json!({ "accept": false })));
    }
}
