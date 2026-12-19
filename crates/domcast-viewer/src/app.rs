//! Event loop and windows: one webview window per open recording.

use crate::protocol::{self, Current, PageConfig};
use crate::{
    RecordingInfo, Result, ViewerError, ViewerOptions, check_file, is_dcast_path, read_info,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::{Window, WindowBuilder, WindowId};
use wry::{DragDropEvent, NewWindowResponse, WebView, WebViewBuilder};

pub(crate) enum UserEvent {
    /// JSON message from the page (`window.ipc.postMessage`).
    Ipc(WindowId, String),
    /// A `.dcast` was dropped onto a window.
    Dropped(WindowId, PathBuf),
    #[cfg(target_os = "macos")]
    Menu(muda::MenuId),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    SnapshotDone(std::result::Result<(), String>),
}

#[derive(serde::Deserialize)]
struct IpcMsg {
    t: String,
    #[serde(default)]
    msg: String,
    #[serde(default)]
    empty: bool,
}

struct ViewerWindow {
    window: Window,
    webview: WebView,
    current: Arc<Mutex<Current>>,
}

/// How long to wait for a macOS open-file Apple Event before showing an empty window.
const OPEN_EVENT_GRACE: Duration = Duration::from_millis(700);
const SNAPSHOT_TIMEOUT: Duration = Duration::from_secs(30);
/// Height of the player's control bar (`.bar`: 28px buttons + padding + border).
const CONTROL_BAR_H: f64 = 41.0;
const MAX_W: f64 = 1440.0;
const MAX_H: f64 = 960.0;
const DEFAULT_SIZE: (f64, f64) = (1280.0, 800.0);

pub(crate) fn run(paths: Vec<PathBuf>, opts: ViewerOptions) -> Result<()> {
    let mut event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let mut app = App {
        opts,
        proxy,
        windows: HashMap::new(),
        focused: None,
        error: None,
        waiting_for_open: paths.is_empty(),
        snapshot_window: None,
        #[cfg(target_os = "macos")]
        menu: None,
    };
    let mut pending = paths;
    let snapshot_deadline = app
        .opts
        .snapshot
        .as_ref()
        .map(|_| Instant::now() + SNAPSHOT_TIMEOUT);
    let mut open_grace_until: Option<Instant> = None;

    event_loop.run_return(|event, target, control_flow| {
        match event {
            Event::NewEvents(StartCause::Init) => {
                #[cfg(target_os = "macos")]
                {
                    match crate::menu::install(app.proxy.clone()) {
                        Ok(m) => app.menu = Some(m),
                        Err(e) => eprintln!("domcast-viewer: menu: {e}"),
                    }
                }
                for p in pending.drain(..) {
                    app.open_window(target, Some(p));
                }
                if app.waiting_for_open {
                    open_grace_until = Some(Instant::now() + OPEN_EVENT_GRACE);
                }
            }
            Event::NewEvents(StartCause::ResumeTimeReached { .. }) => {
                if app.waiting_for_open && open_grace_until.is_some_and(|at| Instant::now() >= at) {
                    app.waiting_for_open = false;
                    if app.windows.is_empty() {
                        app.open_window(target, None);
                    }
                }
                if snapshot_deadline.is_some_and(|at| Instant::now() >= at) {
                    app.fail(ViewerError::Snapshot(
                        "timed out waiting for the player".into(),
                    ));
                }
            }
            Event::Opened { urls } => {
                app.waiting_for_open = false;
                for url in urls {
                    match url.to_file_path() {
                        Ok(p) => app.open_path(target, p),
                        Err(()) => eprintln!("domcast-viewer: ignoring non-file URL {url}"),
                    }
                }
            }
            Event::WindowEvent {
                window_id, event, ..
            } => match event {
                WindowEvent::CloseRequested | WindowEvent::Destroyed => {
                    app.windows.remove(&window_id);
                }
                WindowEvent::Focused(true) => app.focused = Some(window_id),
                _ => {}
            },
            Event::UserEvent(ev) => app.on_user_event(target, ev),
            _ => {}
        }
        let idle = app.windows.is_empty() && !app.waiting_for_open;
        let grace = open_grace_until.filter(|_| app.waiting_for_open);
        *control_flow = if app.error.is_some() || idle {
            ControlFlow::Exit
        } else {
            match [snapshot_deadline, grace].into_iter().flatten().min() {
                Some(at) => ControlFlow::WaitUntil(at),
                None => ControlFlow::Wait,
            }
        };
    });

    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

struct App {
    opts: ViewerOptions,
    proxy: EventLoopProxy<UserEvent>,
    windows: HashMap<WindowId, ViewerWindow>,
    focused: Option<WindowId>,
    error: Option<ViewerError>,
    waiting_for_open: bool,
    snapshot_window: Option<WindowId>,
    #[cfg(target_os = "macos")]
    menu: Option<crate::menu::AppMenu>,
}

impl App {
    fn fail(&mut self, e: ViewerError) {
        if self.error.is_none() {
            self.error = Some(e);
        }
    }

    /// Open a file from the OS (Apple Event) or the menu: reuse an empty window,
    /// otherwise open a new one.
    fn open_path(&mut self, target: &EventLoopWindowTarget<UserEvent>, path: PathBuf) {
        let empty = self
            .windows
            .iter()
            .find(|(_, w)| w.current.lock().unwrap().path.is_none())
            .map(|(id, _)| *id);
        match empty {
            Some(id) => self.load_into(id, path),
            None => self.open_window(target, Some(path)),
        }
    }

    fn open_window(&mut self, target: &EventLoopWindowTarget<UserEvent>, path: Option<PathBuf>) {
        match self.build_window(target, path) {
            Ok(w) => {
                let id = w.window.id();
                if self.opts.snapshot.is_some() && self.snapshot_window.is_none() {
                    self.snapshot_window = Some(id);
                }
                self.focused = Some(id);
                self.windows.insert(id, w);
            }
            Err(e) if self.windows.is_empty() => self.fail(e),
            Err(e) => eprintln!("domcast-viewer: {e}"),
        }
    }

    fn build_window(
        &self,
        target: &EventLoopWindowTarget<UserEvent>,
        path: Option<PathBuf>,
    ) -> Result<ViewerWindow> {
        let info = match &path {
            Some(p) => {
                check_file(p)?;
                Some(read_info(p)?)
            }
            None => None,
        };
        let (w, h) = match self.opts.size {
            Some((w, h)) => (f64::from(w), f64::from(h)),
            None => default_size(info.as_ref().and_then(|i| i.viewport)),
        };
        let window = WindowBuilder::new()
            .with_title(window_title(&self.opts, path.as_deref(), info.as_ref()))
            .with_inner_size(LogicalSize::new(w, h))
            .with_min_inner_size(LogicalSize::new(360.0, 240.0))
            .build(target)
            .map_err(|e| ViewerError::Window(e.to_string()))?;
        let id = window.id();

        let current = Arc::new(Mutex::new(Current {
            path,
            generation: 1,
        }));
        let config = PageConfig {
            start_ms: self.opts.start_ms,
            autoplay: self.opts.autoplay,
            loop_playback: self.opts.loop_playback,
            copy_mode: self.opts.copy_mode,
            snapshot: self.opts.snapshot.is_some(),
            native_menu: cfg!(target_os = "macos"),
        };
        let served = current.clone();
        let ipc_proxy = self.proxy.clone();
        let drop_proxy = self.proxy.clone();

        let builder = WebViewBuilder::new()
            .with_custom_protocol(protocol::SCHEME.into(), move |_id, req| {
                protocol::handle(&req, &served, &config)
            })
            .with_url(format!("{}/", protocol::ORIGIN))
            .with_navigation_handler(|url| protocol::allow_navigation(&url))
            .with_new_window_req_handler(|_, _| NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::Ipc(id, req.into_body()));
            })
            .with_drag_drop_handler(move |ev| {
                if let Some(p) = dropped_recording(ev) {
                    let _ = drop_proxy.send_event(UserEvent::Dropped(id, p));
                }
                // Always swallow: the webview must never navigate to a dropped file.
                true
            })
            .with_background_color((11, 13, 18, 255))
            .with_clipboard(true)
            .with_accept_first_mouse(true)
            .with_devtools(cfg!(debug_assertions));

        #[cfg(any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
        ))]
        let webview = {
            use tao::platform::unix::WindowExtUnix;
            use wry::WebViewBuilderExtUnix;
            let vbox = window
                .default_vbox()
                .ok_or_else(|| ViewerError::Window("no GTK container".into()))?;
            builder.build_gtk(vbox)?
        };
        #[cfg(not(any(
            target_os = "linux",
            target_os = "dragonfly",
            target_os = "freebsd",
            target_os = "netbsd",
            target_os = "openbsd",
        )))]
        let webview = builder.build(&window)?;

        Ok(ViewerWindow {
            window,
            webview,
            current,
        })
    }

    /// Swap the recording shown in window `id` (drop, Cmd/Ctrl+O, Apple Event).
    fn load_into(&mut self, id: WindowId, path: PathBuf) {
        let Some(w) = self.windows.get(&id) else {
            return;
        };
        let info = check_file(&path).and_then(|()| read_info(&path));
        let script = match info {
            Ok(info) => {
                w.window
                    .set_title(&window_title(&self.opts, Some(&path), Some(&info)));
                let src = {
                    let mut cur = w.current.lock().unwrap();
                    cur.path = Some(path);
                    cur.generation += 1;
                    cur.src()
                };
                format!(
                    "window.dcastLoad({})",
                    js_string(src.as_deref().unwrap_or(""))
                )
            }
            Err(e) => format!("window.dcastFail({})", js_string(&e.to_string())),
        };
        if let Err(e) = w.webview.evaluate_script(&script) {
            eprintln!("domcast-viewer: {e}");
        }
        w.window.set_focus();
    }

    fn pick_and_load(&mut self, target: &EventLoopWindowTarget<UserEvent>, id: Option<WindowId>) {
        let mut dialog = rfd::FileDialog::new()
            .set_title("Open recording")
            .add_filter("domcast recording", &["dcast"]);
        if let Some(w) = id.and_then(|id| self.windows.get(&id)) {
            dialog = dialog.set_parent(&w.window);
        }
        let Some(path) = dialog.pick_file() else {
            return;
        };
        match id.filter(|id| self.windows.contains_key(id)) {
            Some(id) => self.load_into(id, path),
            None => self.open_path(target, path),
        }
    }

    fn on_user_event(&mut self, target: &EventLoopWindowTarget<UserEvent>, ev: UserEvent) {
        match ev {
            UserEvent::Dropped(id, path) => self.load_into(id, path),
            UserEvent::Ipc(id, body) => {
                let Ok(msg) = serde_json::from_str::<IpcMsg>(&body) else {
                    return;
                };
                let snapshotting = self.snapshot_window == Some(id);
                match msg.t.as_str() {
                    "open" => self.pick_and_load(target, Some(id)),
                    "error" if snapshotting => self.fail(ViewerError::Player(msg.msg)),
                    "error" => eprintln!("domcast-viewer: {}", msg.msg),
                    "ready" if snapshotting && msg.empty => {
                        self.fail(ViewerError::Snapshot("no recording to snapshot".into()))
                    }
                    "ready" if snapshotting => match self.opts.drop_after_load.take() {
                        // Same event the drag-and-drop handler sends.
                        Some(p) => {
                            let _ = self.proxy.send_event(UserEvent::Dropped(id, p));
                        }
                        None => self.take_snapshot(id),
                    },
                    _ => {}
                }
            }
            #[cfg(target_os = "macos")]
            UserEvent::Menu(menu_id) => {
                if self.menu.as_ref().is_some_and(|m| m.open == menu_id) {
                    let focused = self.focused.filter(|id| self.windows.contains_key(id));
                    self.pick_and_load(target, focused);
                }
            }
            UserEvent::SnapshotDone(res) => match res {
                Ok(()) => {
                    for w in self.windows.values() {
                        println!("snapshot window title: {}", w.window.title());
                    }
                    self.windows.clear();
                }
                Err(e) => self.fail(ViewerError::Snapshot(e)),
            },
        }
    }

    #[cfg(target_os = "macos")]
    fn take_snapshot(&mut self, id: WindowId) {
        if let (Some(w), Some(out)) = (self.windows.get(&id), self.opts.snapshot.clone()) {
            crate::snapshot::take(&w.webview, out, self.proxy.clone());
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn take_snapshot(&mut self, _id: WindowId) {
        self.fail(ViewerError::Snapshot(
            "--snapshot is only implemented on macOS".into(),
        ));
    }
}

/// The `.dcast` to open from a drag-and-drop event (only on drop; first match wins).
fn dropped_recording(ev: DragDropEvent) -> Option<PathBuf> {
    match ev {
        DragDropEvent::Drop { paths, .. } => paths.into_iter().find(|p| is_dcast_path(p)),
        _ => None,
    }
}

fn window_title(opts: &ViewerOptions, path: Option<&Path>, info: Option<&RecordingInfo>) -> String {
    if let Some(t) = &opts.title {
        return t.clone();
    }
    info.and_then(|i| i.title.clone())
        .or_else(|| {
            path.and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "domcast".into())
}

/// Recording viewport scaled down to fit `MAX_W` x `MAX_H` (stage plus control bar).
fn default_size(viewport: Option<(f64, f64)>) -> (f64, f64) {
    let Some((vw, vh)) = viewport.filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
        return DEFAULT_SIZE;
    };
    let scale = (MAX_W / vw).min((MAX_H - CONTROL_BAR_H) / vh).min(1.0);
    let w = (vw * scale).round().max(480.0);
    let h = (vh * scale + CONTROL_BAR_H).round().max(320.0);
    (w, h)
}

fn js_string(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_size_fits_viewport_plus_bar() {
        assert_eq!(default_size(Some((1000.0, 500.0))), (1000.0, 541.0));
        let (w, h) = default_size(Some((2880.0, 1800.0)));
        assert!(w <= MAX_W && h <= MAX_H);
        assert_eq!(default_size(Some((200.0, 100.0))), (480.0, 320.0));
        assert_eq!(default_size(None), DEFAULT_SIZE);
    }

    #[test]
    fn drop_picks_first_dcast_and_ignores_hover() {
        let drop = |paths: &[&str]| {
            dropped_recording(DragDropEvent::Drop {
                paths: paths.iter().map(PathBuf::from).collect(),
                position: (0, 0),
            })
        };
        assert_eq!(
            drop(&["/a/notes.txt", "/a/demo.DCAST", "/a/b.dcast"]),
            Some(PathBuf::from("/a/demo.DCAST"))
        );
        assert_eq!(drop(&["/a/x.png"]), None);
        let enter = DragDropEvent::Enter {
            paths: vec![PathBuf::from("/a/b.dcast")],
            position: (0, 0),
        };
        assert_eq!(dropped_recording(enter), None);
    }

    #[test]
    fn title_prefers_option_then_meta_then_file_name() {
        let info = RecordingInfo {
            title: Some("Checkout flow".into()),
            viewport: None,
        };
        let p = Path::new("/tmp/x.dcast");
        let mut opts = ViewerOptions::default();
        assert_eq!(window_title(&opts, Some(p), Some(&info)), "Checkout flow");
        assert_eq!(window_title(&opts, Some(p), None), "x.dcast");
        assert_eq!(window_title(&opts, None, None), "domcast");
        opts.title = Some("T".into());
        assert_eq!(window_title(&opts, Some(p), Some(&info)), "T");
    }
}
