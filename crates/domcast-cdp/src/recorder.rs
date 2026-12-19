use crate::assets::{
    collect_external_subresource_urls, decode_data_url, infer_mime, rewrite_archive_assets,
};
use crate::chrome::{ChromeLaunchOpts, ChromeProcess, ResolvedCdp, launch_chrome, resolve_cdp_endpoint};
use crate::client::{CdpClient, CdpError};
use base64::Engine;
use chrono::Utc;
use domcast_format::{
    ColorScheme, DcastArchive, DcastDocument, DcastEvent, DcastMeta, DomNode, EventPayload,
    FLAG_HAS_TRACE, FLAG_SANITIZED, FrameSnapshot, KfEvent, MarkEvent, MarkerEntry, NavEvent,
    NavKind, PageEntry, ShadowMode, Viewport,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::{Mutex, broadcast};

/// Embedded compiled `@domcast/capture` browser hook (works without Node/pnpm on fresh clones).
pub const CAPTURE_HOOK_JS: &str = include_str!("../assets/capture-hook.iife.js");

const EMIT_BINDING: &str = "__dcRawEmit";
const ASSET_BINDING: &str = "__dcRawAsset";

#[derive(Debug, Error)]
pub enum RecorderError {
    #[error(transparent)]
    Chrome(#[from] crate::chrome::ChromeError),
    #[error(transparent)]
    Cdp(#[from] CdpError),
    #[error(transparent)]
    Format(#[from] domcast_format::DcastError),
    #[error("recorder error: {0}")]
    Other(String),
}

#[derive(Debug, Clone)]
pub struct RecordOpts {
    pub url: Option<String>,
    pub cdp_endpoint: Option<String>,
    pub viewport_w: u32,
    pub viewport_h: u32,
    pub dpr: f64,
    pub color_scheme: ColorScheme,
    pub trace: bool,
    pub rolling_ms: Option<u64>,
    pub keyframe_interval_ms: u64,
    pub canvas_fps: u32,
    pub headless: bool,
}

impl Default for RecordOpts {
    fn default() -> Self {
        Self {
            url: None,
            cdp_endpoint: None,
            viewport_w: 1280,
            viewport_h: 800,
            dpr: 1.0,
            color_scheme: ColorScheme::Light,
            trace: false,
            rolling_ms: None,
            keyframe_interval_ms: 5000,
            canvas_fps: 5,
            headless: true,
        }
    }
}

#[derive(Debug, Clone)]
struct CapturedAsset {
    mime: String,
    bytes: Vec<u8>,
}

struct RecorderState {
    epoch: u32,
    current_url: String,
    current_title: String,
    top_frame_id: Option<String>,
    events: Vec<DcastEvent>,
    pages: Vec<PageEntry>,
    markers: Vec<MarkerEntry>,
    /// URL -> raw asset bytes captured from CDP Network/Page/JS binding.
    assets_by_url: HashMap<String, CapturedAsset>,
    /// Stylesheet URL -> exact stylesheet text from CSS.getStyleSheetText.
    css_by_url: HashMap<String, String>,
    /// Request ID -> (url, declared mime, resource type).
    pending_requests: HashMap<String, (String, Option<String>, String)>,
    /// Stylesheet ID -> source URL.
    sheet_urls: HashMap<String, String>,
    /// Track whether a full page navigation has happened since start.
    saw_initial_frame: bool,
    /// Boot script identifier returned by Page.addScriptToEvaluateOnNewDocument.
    boot_script_id: Option<String>,
    /// Wall clock timestamp when recording started.
    started_at: Instant,
    /// Last emitted event timestamp (guarantees monotonic ordering).
    last_t_ms: u64,
    /// Latest CDP closed shadow roots mapped by host element id attribute or tag signature.
    closed_shadows: HashMap<String, Vec<DomNode>>,
    /// Counter for synthetic node IDs assigned to pierced closed shadow DOM nodes.
    synthetic_node_id: u32,
}

impl RecorderState {
    fn now_ms(&mut self) -> u64 {
        let t = self.started_at.elapsed().as_millis() as u64;
        let mono = t.max(self.last_t_ms);
        self.last_t_ms = mono;
        mono
    }

    fn push_event(&mut self, t: u64, payload: EventPayload) {
        let mono = t.max(self.last_t_ms);
        self.last_t_ms = mono;
        self.events.push(DcastEvent::new(mono, payload));
    }
}

/// Active multi-page Blink/CDP recorder handle.
pub struct CdpRecorder {
    opts: RecordOpts,
    chrome: Option<ChromeProcess>,
    client: CdpClient,
    session_id: Option<String>,
    state: Arc<Mutex<RecorderState>>,
    listener_task: Option<tokio::task::JoinHandle<()>>,
    created_at: String,
    cdp_ws_url: String,
}

impl CdpRecorder {
    /// Launches Chrome (or connects to `--cdp`) and begins recording immediately.
    pub async fn start(opts: RecordOpts) -> Result<Self, RecorderError> {
        let (chrome, resolved) = if let Some(ref ep) = opts.cdp_endpoint {
            let r = resolve_cdp_endpoint(ep).await?;
            (None, r)
        } else {
            let launch = launch_chrome(&ChromeLaunchOpts {
                headless: opts.headless,
                viewport_w: opts.viewport_w,
                viewport_h: opts.viewport_h,
                initial_url: Some("about:blank".into()),
                ..Default::default()
            })
            .await?;
            let targets = launch.page_targets().await.unwrap_or_default();
            let resolved = if let Some(page) = targets
                .iter()
                .find(|t| t.target_type == "page" && t.web_socket_debugger_url.is_some())
            {
                ResolvedCdp::PageWs {
                    ws_url: page.web_socket_debugger_url.clone().unwrap(),
                    target_id: Some(page.id.clone()),
                    url: Some(page.url.clone()),
                    http_base: Some(launch.http_base_url()),
                }
            } else {
                ResolvedCdp::BrowserWs {
                    ws_url: launch.browser_ws_url.clone(),
                    http_base: Some(launch.http_base_url()),
                }
            };
            (Some(launch), resolved)
        };

        let (client, session_id, cdp_ws_url) = match resolved {
            ResolvedCdp::PageWs { ws_url, .. } => {
                let c = CdpClient::connect(&ws_url).await?;
                (c, None, ws_url)
            }
            ResolvedCdp::BrowserWs { ws_url, .. } => {
                let c = CdpClient::connect(&ws_url).await?;
                let targets_res = c.call("Target.getTargets", json!({})).await?;
                let target_id = targets_res
                    .get("targetInfos")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| {
                        arr.iter()
                            .find(|t| {
                                t.get("type").and_then(|v| v.as_str()) == Some("page")
                                    && t.get("url")
                                        .and_then(|u| u.as_str())
                                        .map(|u| {
                                            u.starts_with("http://")
                                                || u.starts_with("https://")
                                                || u.starts_with("file://")
                                        })
                                        .unwrap_or(false)
                            })
                            .or_else(|| {
                                arr.iter()
                                    .find(|t| t.get("type").and_then(|v| v.as_str()) == Some("page"))
                            })
                    })
                    .and_then(|t| t.get("targetId").and_then(|id| id.as_str()))
                    .map(|s| s.to_string());

                let target_id = match target_id {
                    Some(id) => id,
                    None => {
                        let created = c
                            .call("Target.createTarget", json!({ "url": "about:blank" }))
                            .await?;
                        created
                            .get("targetId")
                            .and_then(|v| v.as_str())
                            .ok_or_else(|| RecorderError::Other("failed to create page target".into()))?
                            .to_string()
                    }
                };
                let attached = c
                    .call(
                        "Target.attachToTarget",
                        json!({ "targetId": target_id, "flatten": true }),
                    )
                    .await?;
                let sid = attached
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                (c, sid, ws_url)
            }
        };

        let sid = session_id.as_deref();

        // Enable Blink engine domains.
        let _ = client.call_session(sid, "Page.enable", json!({})).await?;
        let _ = client.call_session(sid, "Runtime.enable", json!({})).await?;
        let _ = client
            .call_session(
                sid,
                "Network.enable",
                json!({ "maxResourceBufferSize": 50 * 1024 * 1024 }),
            )
            .await?;
        let _ = client.call_session(sid, "DOM.enable", json!({})).await;
        let _ = client.call_session(sid, "CSS.enable", json!({})).await;

        // Configure viewport and color scheme.
        let _ = client
            .call_session(
                sid,
                "Emulation.setDeviceMetricsOverride",
                json!({
                    "width": opts.viewport_w,
                    "height": opts.viewport_h,
                    "deviceScaleFactor": opts.dpr,
                    "mobile": false,
                }),
            )
            .await;

        let scheme_str = match opts.color_scheme {
            ColorScheme::Light => "light",
            ColorScheme::Dark => "dark",
        };
        let _ = client
            .call_session(
                sid,
                "Emulation.setEmulatedMedia",
                json!({
                    "features": [{ "name": "prefers-color-scheme", "value": scheme_str }]
                }),
            )
            .await;

        // Register CDP bindings for capture-hook events & assets.
        let _ = client
            .call_session(sid, "Runtime.addBinding", json!({ "name": EMIT_BINDING }))
            .await?;
        let _ = client
            .call_session(sid, "Runtime.addBinding", json!({ "name": ASSET_BINDING }))
            .await?;

        // Determine top-level frame ID.
        let top_frame_id = client
            .call_session(sid, "Page.getFrameTree", json!({}))
            .await
            .ok()
            .and_then(|v| {
                v.pointer("/frameTree/frame/id")
                    .and_then(|id| id.as_str())
                    .map(|s| s.to_string())
            });

        let boot_src = build_boot_script(&opts, 0);
        let add_script_res = client
            .call_session(
                sid,
                "Page.addScriptToEvaluateOnNewDocument",
                json!({ "source": boot_src }),
            )
            .await?;
        let boot_script_id = add_script_res
            .get("identifier")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        let state = Arc::new(Mutex::new(RecorderState {
            epoch: 0,
            current_url: opts.url.clone().unwrap_or_default(),
            current_title: String::new(),
            top_frame_id,
            events: Vec::new(),
            pages: Vec::new(),
            markers: Vec::new(),
            assets_by_url: HashMap::new(),
            css_by_url: HashMap::new(),
            pending_requests: HashMap::new(),
            sheet_urls: HashMap::new(),
            saw_initial_frame: false,
            boot_script_id,
            started_at: Instant::now(),
            last_t_ms: 0,
            closed_shadows: HashMap::new(),
            synthetic_node_id: 900_000_000,
        }));

        let rx = client.subscribe();
        let listener_client = client.clone();
        let listener_sid = session_id.clone();
        let listener_state = state.clone();
        let listener_opts = opts.clone();
        let listener_task = tokio::spawn(run_event_loop(
            rx,
            listener_client,
            listener_sid,
            listener_state,
            listener_opts,
        ));

        let recorder = Self {
            opts: opts.clone(),
            chrome,
            client,
            session_id,
            state,
            listener_task: Some(listener_task),
            created_at: Utc::now().to_rfc3339(),
            cdp_ws_url,
        };

        // Navigate if URL is provided; otherwise inject directly into the existing loaded page.
        if let Some(ref url) = opts.url {
            let sid = recorder.session_id.as_deref();
            recorder
                .client
                .call_session(sid, "Page.navigate", json!({ "url": url }))
                .await?;
            // Wait for initial load event / first keyframe (bounded).
            recorder.wait_for_initial_keyframe(Duration::from_secs(15)).await;
        } else {
            let sid = recorder.session_id.as_deref();
            let boot_now = build_boot_script(&opts, 0);
            let _ = recorder
                .client
                .eval_json(sid, &boot_now, false, Duration::from_secs(10))
                .await;
            recorder.wait_for_initial_keyframe(Duration::from_secs(5)).await;
        }

        Ok(recorder)
    }

    pub fn cdp_ws_url(&self) -> &str {
        &self.cdp_ws_url
    }

    pub fn debug_port(&self) -> Option<u16> {
        self.chrome.as_ref().map(|c| c.debug_port)
    }

    async fn wait_for_initial_keyframe(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            {
                let st = self.state.lock().await;
                if st.events.iter().any(|e| matches!(e.payload, EventPayload::Kf(_))) {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Injects a named chapter/step marker into the live recording.
    pub async fn mark(
        &self,
        name: &str,
        label: Option<&str>,
        selector: Option<&str>,
        data: Option<Value>,
    ) -> Result<u64, RecorderError> {
        let sid = self.session_id.as_deref();
        let data_js = serde_json::to_string(&data).unwrap_or_else(|_| "undefined".into());
        let name_js = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".into());
        let opts_obj = json!({
            "label": label,
            "sel": selector,
        });
        let opts_js = serde_json::to_string(&opts_obj).unwrap_or_else(|_| "{}".into());

        // Try invoking inside page capture controller first so timestamps & node lookup match.
        let expr = format!(
            "(() => {{ if (window.__domcastActiveCapture) {{ window.__domcastActiveCapture.mark({name_js}, {data_js}, {opts_js}); return true; }} return false; }})()"
        );
        let handled = self
            .client
            .eval_json(sid, &expr, false, Duration::from_secs(5))
            .await
            .ok()
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

        let t_ms = if handled {
            self.state.lock().await.last_t_ms
        } else {
            let mut st = self.state.lock().await;
            let t = st.now_ms();
            st.markers.push(MarkerEntry {
                t,
                name: name.to_string(),
                label: label.map(|s| s.to_string()),
                target_id: None,
                data: data.clone(),
            });
            st.push_event(
                t,
                EventPayload::Mark(MarkEvent {
                    name: name.to_string(),
                    label: label.map(|s| s.to_string()),
                    id: None,
                    sel: selector.map(|s| s.to_string()),
                    data,
                }),
            );
            t
        };
        Ok(t_ms)
    }

    /// Gracefully flushes pending state, captures missed assets & closed Shadow DOM,
    /// rewrites all external URLs to `dcast://a/<hash>`, sanitizes, and returns `DcastArchive`.
    pub async fn stop(mut self) -> Result<DcastArchive, RecorderError> {
        let sid = self.session_id.as_deref();

        // 1. Flush any pending rAF-coalesced mutations in the page hook.
        let _ = self
            .client
            .eval_json(
                sid,
                "(() => { if (window.__domcastActiveCapture) { window.__domcastActiveCapture.flush(); window.__domcastActiveCapture.stop(); } })()",
                false,
                Duration::from_secs(5),
            )
            .await;

        // 2. Capture page URL/title + pierce closed Shadow DOM via Blink DOM domain.
        let page_meta = self
            .client
            .eval_json(
                sid,
                "({ url: location.href, title: document.title })",
                false,
                Duration::from_secs(3),
            )
            .await
            .ok();

        if let Ok(dom_doc) = self
            .client
            .call_with_timeout(
                sid,
                "DOM.getDocument",
                json!({ "depth": -1, "pierce": true }),
                Duration::from_secs(8),
            )
            .await
        {
            let mut st = self.state.lock().await;
            if let Some(root) = dom_doc.get("root") {
                collect_closed_shadows_from_cdp(root, &mut st);
            }
        }

        // 3. Gather any remaining resources via Page.getResourceTree / Page.getResourceContent.
        self.collect_resource_tree_assets().await;

        // 4. Grab cookies & user-agent before shutting down Chrome for reqwest fallback.
        let cookies = self.collect_cookie_header().await;
        let user_agent = self
            .client
            .eval_json(sid, "navigator.userAgent", false, Duration::from_secs(3))
            .await
            .ok()
            .and_then(|v| v.as_str().map(|s| s.to_string()));

        // Allow in-flight binding events to drain.
        tokio::time::sleep(Duration::from_millis(120)).await;

        // 5. Stop event listener task.
        if let Some(task) = self.listener_task.take() {
            task.abort();
        }

        // 6. Snapshot recorded state & finalize document.
        let (mut events, mut pages, markers, mut assets_by_url, css_by_url, closed_shadows, current_url, current_title, duration_ms) = {
            let mut st = self.state.lock().await;
            let dur = st.now_ms();
            (
                std::mem::take(&mut st.events),
                std::mem::take(&mut st.pages),
                std::mem::take(&mut st.markers),
                std::mem::take(&mut st.assets_by_url),
                std::mem::take(&mut st.css_by_url),
                std::mem::take(&mut st.closed_shadows),
                st.current_url.clone(),
                st.current_title.clone(),
                dur,
            )
        };

        // Ensure events are sorted monotonically by timestamp.
        events.sort_by_key(|e| e.t);

        let url = page_meta
            .as_ref()
            .and_then(|m| m.get("url"))
            .and_then(|u| u.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| {
                if !current_url.is_empty() {
                    current_url
                } else {
                    self.opts.url.clone().unwrap_or_default()
                }
            });

        let title = page_meta
            .as_ref()
            .and_then(|m| m.get("title"))
            .and_then(|t| t.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or(current_title);

        if pages.is_empty() {
            pages.push(PageEntry {
                t: 0,
                url: url.clone(),
                title: title.clone(),
                epoch: 0,
            });
        }

        // Guarantee at least one keyframe exists even if the page was empty or fast-exited.
        if !events.iter().any(|e| matches!(e.payload, EventPayload::Kf(_))) {
            let fallback_frame = FrameSnapshot {
                url: url.clone(),
                title: title.clone(),
                vp: Viewport {
                    w: self.opts.viewport_w,
                    h: self.opts.viewport_h,
                    dpr: self.opts.dpr,
                },
                color_scheme: Some(self.opts.color_scheme),
                scroll: [0.0, 0.0],
                sheets: Vec::new(),
                adopted_sheets: Vec::new(),
                tree: DomNode::Element {
                    id: 0,
                    tag: "#doc".into(),
                    attrs: BTreeMap::new(),
                    children: vec![DomNode::Element {
                        id: 1,
                        tag: "html".into(),
                        attrs: BTreeMap::new(),
                        children: vec![DomNode::Element {
                            id: 2,
                            tag: "body".into(),
                            attrs: BTreeMap::new(),
                            children: Vec::new(),
                            ns: None,
                        }],
                        ns: None,
                    }],
                    ns: None,
                },
                inputs: Vec::new(),
                top_layer: Vec::new(),
            };
            events.insert(
                0,
                DcastEvent::new(
                    0,
                    EventPayload::Kf(KfEvent {
                        epoch: 0,
                        frame: fallback_frame,
                    }),
                ),
            );
        }

        // Attach pierced closed Shadow DOM subtrees if any were detected.
        if !closed_shadows.is_empty() {
            for ev in &mut events {
                if let EventPayload::Kf(kf) = &mut ev.payload {
                    attach_closed_shadows(&mut kf.frame.tree, &closed_shadows);
                }
            }
        }

        let computed_dur = events.last().map(|e| e.t).unwrap_or(duration_ms);
        let mut archive = DcastArchive::new(DcastDocument {
            v: 1,
            meta: DcastMeta {
                created_at: self.created_at.clone(),
                generator: format!("domcast/{}", env!("CARGO_PKG_VERSION")),
                title,
                url: url.clone(),
                viewport: Viewport {
                    w: self.opts.viewport_w,
                    h: self.opts.viewport_h,
                    dpr: self.opts.dpr,
                },
                color_scheme: self.opts.color_scheme,
                duration_ms: computed_dur,
                pages,
                markers,
            },
            assets: BTreeMap::new(),
            audio: Vec::new(),
            events,
        });

        // 7. Fetch any missed external subresources via reqwest fallback.
        let needed_urls = collect_external_subresource_urls(&archive);
        let missing_urls: Vec<String> = needed_urls
            .into_iter()
            .filter(|u| !assets_by_url.contains_key(u))
            .collect();
        if !missing_urls.is_empty() {
            let fetched = fetch_missing_assets(&missing_urls, cookies.as_deref(), user_agent.as_deref()).await;
            for (u, asset) in fetched {
                assets_by_url.insert(u, asset);
            }
        }

        // 8. Pack captured binary assets into DcastArchive and build URL -> SHA-256 hash map.
        let mut url_to_hash: HashMap<String, String> = HashMap::new();
        for (asset_url, asset) in assets_by_url {
            if asset.bytes.is_empty() {
                continue;
            }
            let orig = if asset_url.starts_with("http://") || asset_url.starts_with("https://") {
                Some(asset_url.clone())
            } else {
                None
            };
            let hash = archive.add_asset(asset.bytes, asset.mime, orig);
            url_to_hash.insert(asset_url, hash);
        }

        // 9. Rewrite ALL external URLs & canvas refs to `dcast://a/<hash>` (0 unresolved http(s) URLs).
        rewrite_archive_assets(&mut archive, &url_to_hash, &css_by_url);

        // 10. Sanitize archive & set required header flags.
        archive.sanitize();
        if self.opts.trace || archive.doc.has_trace() {
            archive.flags |= FLAG_HAS_TRACE;
        }
        archive.flags |= FLAG_SANITIZED;
        archive.rebuild_asset_offsets()?;

        // 11. Shutdown owned Chrome (never kill an external --cdp Chrome!).
        self.client.close();
        if let Some(chrome) = self.chrome.take() {
            chrome.shutdown().await;
        }

        Ok(archive)
    }

    async fn collect_resource_tree_assets(&self) {
        let sid = self.session_id.as_deref();
        let Ok(tree_val) = self
            .client
            .call_with_timeout(sid, "Page.getResourceTree", json!({}), Duration::from_secs(5))
            .await
        else {
            return;
        };

        let mut resources: Vec<(String, String, String, String)> = Vec::new();
        collect_frame_resources(&tree_val["frameTree"], &mut resources);

        for (frame_id, url, res_type, mime) in resources {
            if !url.starts_with("http://") && !url.starts_with("https://") {
                continue;
            }
            if matches!(res_type.as_str(), "Document" | "Script" | "XHR" | "Fetch") {
                continue;
            }
            {
                let st = self.state.lock().await;
                if st.assets_by_url.contains_key(&url) && res_type != "Stylesheet" {
                    continue;
                }
            }
            if let Ok(content) = self
                .client
                .call_with_timeout(
                    sid,
                    "Page.getResourceContent",
                    json!({ "frameId": frame_id, "url": url }),
                    Duration::from_secs(4),
                )
                .await
            {
                let Some(text) = content.get("content").and_then(|c| c.as_str()) else {
                    continue;
                };
                let b64 = content
                    .get("base64Encoded")
                    .and_then(|b| b.as_bool())
                    .unwrap_or(false);
                let bytes = if b64 {
                    match base64::engine::general_purpose::STANDARD.decode(text) {
                        Ok(b) => b,
                        Err(_) => continue,
                    }
                } else {
                    text.as_bytes().to_vec()
                };
                if bytes.is_empty() {
                    continue;
                }
                let inferred = infer_mime(&url, if mime.is_empty() { None } else { Some(&mime) }, &bytes);
                let mut st = self.state.lock().await;
                if res_type == "Stylesheet" && !b64 {
                    st.css_by_url.entry(url.clone()).or_insert_with(|| text.to_string());
                }
                st.assets_by_url
                    .entry(url)
                    .or_insert(CapturedAsset { mime: inferred, bytes });
            }
        }
    }

    async fn collect_cookie_header(&self) -> Option<String> {
        let sid = self.session_id.as_deref();
        let res = self
            .client
            .call_with_timeout(sid, "Network.getCookies", json!({}), Duration::from_secs(3))
            .await
            .ok()?;
        let arr = res.get("cookies")?.as_array()?;
        if arr.is_empty() {
            return None;
        }
        let pairs: Vec<String> = arr
            .iter()
            .filter_map(|c| {
                let n = c.get("name")?.as_str()?;
                let v = c.get("value")?.as_str()?;
                Some(format!("{n}={v}"))
            })
            .collect();
        if pairs.is_empty() {
            None
        } else {
            Some(pairs.join("; "))
        }
    }
}

fn collect_frame_resources(frame_tree: &Value, out: &mut Vec<(String, String, String, String)>) {
    let frame_id = frame_tree
        .pointer("/frame/id")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if let Some(resources) = frame_tree.get("resources").and_then(|v| v.as_array()) {
        for r in resources {
            let url = r.get("url").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let rtype = r.get("type").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let mime = r
                .get("mimeType")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if !url.is_empty() {
                out.push((frame_id.clone(), url, rtype, mime));
            }
        }
    }
    if let Some(children) = frame_tree.get("childFrames").and_then(|v| v.as_array()) {
        for c in children {
            collect_frame_resources(c, out);
        }
    }
}

fn build_boot_script(opts: &RecordOpts, epoch: u32) -> String {
    let cfg = json!({
        "epoch": epoch,
        "trace": opts.trace,
        "rollingMs": opts.rolling_ms,
        "keyframeIntervalMs": opts.keyframe_interval_ms,
        "canvasFps": opts.canvas_fps,
        "bridge": false,
    });
    let cfg_json = serde_json::to_string(&cfg).unwrap_or_else(|_| "{}".into());

    format!(
        r#"{CAPTURE_HOOK_JS}
;(() => {{
  if (window.__domcastBooted) return;
  window.__domcastBooted = true;
  const _emit = typeof window.{EMIT_BINDING} === 'function' ? window.{EMIT_BINDING} : null;
  const _asset = typeof window.{ASSET_BINDING} === 'function' ? window.{ASSET_BINDING} : null;
  function u8ToB64(u8) {{
    let bin = '';
    const chunk = 0x8000;
    for (let i = 0; i < u8.length; i += chunk) {{
      bin += String.fromCharCode.apply(null, u8.subarray(i, i + chunk));
    }}
    return btoa(bin);
  }}
  const cfg = {cfg_json};
  cfg.onEvent = (ev) => {{
    if (_emit) {{
      try {{ _emit(JSON.stringify(ev)); }} catch (_) {{}}
    }}
  }};
  cfg.onAsset = (hint) => {{
    if (!_asset || !hint) return;
    try {{
      const payload = {{ url: hint.url, kind: hint.kind, mime: hint.mime }};
      if (hint.dataUrl) {{
        payload.dataUrl = hint.dataUrl;
      }} else if (hint.bytes && hint.bytes.length) {{
        payload.bytesBase64 = u8ToB64(hint.bytes);
      }} else {{
        return;
      }}
      _asset(JSON.stringify(payload));
    }} catch (_) {{}}
  }};
  function startNow() {{
    if (window.__domcastActiveCapture) return;
    try {{
      const cap = __domcastCapture.createCapture(cfg);
      window.__domcastActiveCapture = cap;
      cap.start();
    }} catch (_) {{}}
  }}
  if (document.documentElement && document.body) {{
    startNow();
  }} else {{
    document.addEventListener('DOMContentLoaded', startNow, {{ once: true }});
    window.addEventListener('load', startNow, {{ once: true }});
  }}
}})();"#
    )
}

async fn run_event_loop(
    mut rx: broadcast::Receiver<crate::client::CdpEvent>,
    client: CdpClient,
    session_id: Option<String>,
    state: Arc<Mutex<RecorderState>>,
    opts: RecordOpts,
) {
    let sid = session_id.as_deref();
    loop {
        let ev = match rx.recv().await {
            Ok(e) => e,
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => break,
        };
        if let Some(ref expected) = session_id
            && ev.session_id.as_deref() != Some(expected.as_str())
        {
            continue;
        }

        match ev.method.as_str() {
            "Runtime.bindingCalled" => {
                let name = ev.params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let payload_str = ev
                    .params
                    .get("payload")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if name == EMIT_BINDING {
                    handle_emit_binding(&state, payload_str).await;
                } else if name == ASSET_BINDING {
                    handle_asset_binding(&state, payload_str).await;
                }
            }
            "Network.responseReceived" => {
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let res_type = ev
                    .params
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let url = ev
                    .params
                    .pointer("/response/url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mime = ev
                    .params
                    .pointer("/response/mimeType")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                if !req_id.is_empty() && (url.starts_with("http://") || url.starts_with("https://"))
                {
                    let mut st = state.lock().await;
                    st.pending_requests.insert(req_id, (url, mime, res_type));
                }
            }
            "Network.loadingFinished" => {
                let req_id = ev
                    .params
                    .get("requestId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let entry = {
                    let mut st = state.lock().await;
                    st.pending_requests.remove(&req_id)
                };
                if let Some((url, mime, res_type)) = entry
                    && !matches!(res_type.as_str(), "Document" | "Script" | "XHR" | "Fetch" | "WebSocket")
                {
                    let client_clone = client.clone();
                    let sid_clone = session_id.clone();
                    let state_clone = state.clone();
                    tokio::spawn(async move {
                        let Ok(body_val) = client_clone
                            .call_with_timeout(
                                sid_clone.as_deref(),
                                "Network.getResponseBody",
                                json!({ "requestId": req_id }),
                                Duration::from_secs(5),
                            )
                            .await
                        else {
                            return;
                        };
                        let Some(body_str) = body_val.get("body").and_then(|b| b.as_str()) else {
                            return;
                        };
                        let is_b64 = body_val
                            .get("base64Encoded")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(false);
                        let bytes = if is_b64 {
                            match base64::engine::general_purpose::STANDARD.decode(body_str) {
                                Ok(b) => b,
                                Err(_) => return,
                            }
                        } else {
                            body_str.as_bytes().to_vec()
                        };
                        if bytes.is_empty() {
                            return;
                        }
                        let final_mime = infer_mime(&url, mime.as_deref(), &bytes);
                        let mut st = state_clone.lock().await;
                        if res_type == "Stylesheet" && !is_b64 {
                            st.css_by_url
                                .entry(url.clone())
                                .or_insert_with(|| body_str.to_string());
                        }
                        st.assets_by_url.insert(
                            url,
                            CapturedAsset {
                                mime: final_mime,
                                bytes,
                            },
                        );
                    });
                }
            }
            "CSS.styleSheetAdded" => {
                let sheet_id = ev
                    .params
                    .pointer("/header/styleSheetId")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let source_url = ev
                    .params
                    .pointer("/header/sourceURL")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if !sheet_id.is_empty() && !source_url.is_empty() {
                    let mut st = state.lock().await;
                    st.sheet_urls.insert(sheet_id.clone(), source_url.clone());
                    drop(st);
                    let client_clone = client.clone();
                    let sid_clone = session_id.clone();
                    let state_clone = state.clone();
                    tokio::spawn(async move {
                        if let Ok(res) = client_clone
                            .call_with_timeout(
                                sid_clone.as_deref(),
                                "CSS.getStyleSheetText",
                                json!({ "styleSheetId": sheet_id }),
                                Duration::from_secs(4),
                            )
                            .await
                            && let Some(text) = res.get("text").and_then(|t| t.as_str())
                            && !text.is_empty()
                        {
                            let mut st = state_clone.lock().await;
                            st.css_by_url.insert(source_url, text.to_string());
                        }
                    });
                }
            }
            "Page.frameNavigated" => {
                let parent_id = ev.params.pointer("/frame/parentId").and_then(|v| v.as_str());
                if parent_id.is_some() {
                    continue;
                }
                let frame_id = ev
                    .params
                    .pointer("/frame/id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let url = ev
                    .params
                    .pointer("/frame/url")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if url.is_empty() || url == "about:blank" {
                    continue;
                }

                let (should_bump, new_epoch, old_script_id) = {
                    let mut st = state.lock().await;
                    if let Some(ref top) = st.top_frame_id
                        && !frame_id.is_empty()
                        && top != frame_id
                    {
                        continue;
                    }
                    if st.top_frame_id.is_none() && !frame_id.is_empty() {
                        st.top_frame_id = Some(frame_id.to_string());
                    }
                    if !st.saw_initial_frame {
                        st.saw_initial_frame = true;
                        st.current_url = url.to_string();
                        (false, st.epoch, None)
                    } else {
                        st.epoch += 1;
                        st.current_url = url.to_string();
                        let ep = st.epoch;
                        let t = st.now_ms();
                        st.pages.push(PageEntry {
                            t,
                            url: url.to_string(),
                            title: String::new(),
                            epoch: ep,
                        });
                        st.push_event(
                            t,
                            EventPayload::Nav(NavEvent {
                                epoch: ep,
                                url: url.to_string(),
                                title: String::new(),
                                kind: NavKind::Load,
                            }),
                        );
                        (true, ep, st.boot_script_id.clone())
                    }
                };

                if should_bump {
                    // Update boot script with the incremented epoch for subsequent navigations.
                    if let Some(old_id) = old_script_id {
                        let _ = client
                            .call_session(
                                sid,
                                "Page.removeScriptToEvaluateOnNewDocument",
                                json!({ "identifier": old_id }),
                            )
                            .await;
                    }
                    let new_boot = build_boot_script(&opts, new_epoch);
                    if let Ok(added) = client
                        .call_session(
                            sid,
                            "Page.addScriptToEvaluateOnNewDocument",
                            json!({ "source": new_boot }),
                        )
                        .await
                        && let Some(new_id) = added.get("identifier").and_then(|v| v.as_str())
                    {
                        state.lock().await.boot_script_id = Some(new_id.to_string());
                    }
                }
            }
            _ => {}
        }
    }
}

async fn handle_emit_binding(state: &Arc<Mutex<RecorderState>>, payload_str: &str) {
    let Ok(mut ev) = serde_json::from_str::<DcastEvent>(payload_str) else {
        return;
    };
    let mut st = state.lock().await;
    // Remap event timestamp to monotonic session wall-clock time across multi-page reloads.
    let session_t = st.now_ms();
    let epoch = st.epoch;
    ev.t = session_t;
    if let Some(ep) = ev.payload.epoch_mut() {
        *ep = epoch;
    }

    match &ev.payload {
        EventPayload::Nav(nav) => {
            if !nav.url.is_empty() {
                st.current_url = nav.url.clone();
            }
            if !nav.title.is_empty() {
                st.current_title = nav.title.clone();
            }
            // Avoid duplicating a `load` nav that Page.frameNavigated just emitted.
            let is_dup_load = nav.kind == NavKind::Load
                && st.pages.last().map(|p| p.epoch == epoch && p.url == nav.url).unwrap_or(false);
            if is_dup_load {
                if let Some(last_p) = st.pages.last_mut()
                    && !nav.title.is_empty()
                {
                    last_p.title = nav.title.clone();
                }
                return;
            }
            st.pages.push(PageEntry {
                t: session_t,
                url: nav.url.clone(),
                title: nav.title.clone(),
                epoch,
            });
        }
        EventPayload::Kf(kf) => {
            if !kf.frame.title.is_empty() {
                st.current_title = kf.frame.title.clone();
            }
            if !kf.frame.url.is_empty() {
                st.current_url = kf.frame.url.clone();
            }
        }
        EventPayload::Mark(m) => {
            st.markers.push(MarkerEntry {
                t: session_t,
                name: m.name.clone(),
                label: m.label.clone(),
                target_id: m.id,
                data: m.data.clone(),
            });
        }
        _ => {}
    }

    st.events.push(ev);
}

async fn handle_asset_binding(state: &Arc<Mutex<RecorderState>>, payload_str: &str) {
    let Ok(val) = serde_json::from_str::<Value>(payload_str) else {
        return;
    };
    let Some(url) = val.get("url").and_then(|v| v.as_str()) else {
        return;
    };
    let declared_mime = val.get("mime").and_then(|v| v.as_str());

    let parsed = if let Some(data_url) = val.get("dataUrl").and_then(|v| v.as_str()) {
        decode_data_url(data_url)
    } else if let Some(b64) = val.get("bytesBase64").and_then(|v| v.as_str()) {
        base64::engine::general_purpose::STANDARD
            .decode(b64)
            .ok()
            .map(|bytes| (infer_mime(url, declared_mime, &bytes), bytes))
    } else {
        None
    };

    if let Some((mime, bytes)) = parsed
        && !bytes.is_empty()
    {
        let mut st = state.lock().await;
        st.assets_by_url
            .insert(url.to_string(), CapturedAsset { mime, bytes });
    }
}

async fn fetch_missing_assets(
    urls: &[String],
    cookies: Option<&str>,
    user_agent: Option<&str>,
) -> HashMap<String, CapturedAsset> {
    let mut out = HashMap::new();
    let Ok(client) = reqwest::Client::builder()
        .timeout(Duration::from_secs(6))
        .build()
    else {
        return out;
    };

    let mut seen = HashSet::new();
    for url in urls {
        if !seen.insert(url.clone()) {
            continue;
        }
        let mut req = client.get(url);
        if let Some(c) = cookies {
            req = req.header("Cookie", c);
        }
        if let Some(ua) = user_agent {
            req = req.header("User-Agent", ua);
        }
        let Ok(resp) = req.send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let mime_hdr = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        if bytes.is_empty() {
            continue;
        }
        let mime = infer_mime(url, mime_hdr.as_deref(), &bytes);
        out.insert(
            url.clone(),
            CapturedAsset {
                mime,
                bytes: bytes.to_vec(),
            },
        );
    }
    out
}

fn collect_closed_shadows_from_cdp(node: &Value, st: &mut RecorderState) {
    let local_name = node
        .get("localName")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let host_id_attr = cdp_attr(node, "id");

    if let Some(shadow_roots) = node.get("shadowRoots").and_then(|v| v.as_array()) {
        for sr in shadow_roots {
            let sr_type = sr
                .get("shadowRootType")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if sr_type == "closed"
                && let Some(host_id) = host_id_attr.clone()
                && !host_id.is_empty()
                && !local_name.is_empty()
            {
                let mut children = Vec::new();
                if let Some(sr_children) = sr.get("children").and_then(|v| v.as_array()) {
                    for ch in sr_children {
                        if let Some(dn) = cdp_node_to_dom_node(ch, &mut st.synthetic_node_id) {
                            children.push(dn);
                        }
                    }
                }
                let shadow_id = next_synth_id(&mut st.synthetic_node_id);
                let shadow_node = DomNode::ShadowRoot {
                    id: shadow_id,
                    mode: ShadowMode::Closed,
                    sheets: Vec::new(),
                    children,
                };
                st.closed_shadows
                    .entry(host_id)
                    .or_default()
                    .push(shadow_node);
            }
            collect_closed_shadows_from_cdp(sr, st);
        }
    }

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for ch in children {
            collect_closed_shadows_from_cdp(ch, st);
        }
    }
}

fn next_synth_id(counter: &mut u32) -> u32 {
    let id = *counter;
    *counter = counter.saturating_add(1);
    id
}

fn cdp_attr(node: &Value, name: &str) -> Option<String> {
    let arr = node.get("attributes")?.as_array()?;
    let mut i = 0;
    while i + 1 < arr.len() {
        if arr[i].as_str() == Some(name) {
            return arr[i + 1].as_str().map(|s| s.to_string());
        }
        i += 2;
    }
    None
}

fn cdp_node_to_dom_node(node: &Value, counter: &mut u32) -> Option<DomNode> {
    let node_type = node.get("nodeType").and_then(|v| v.as_u64()).unwrap_or(0);
    match node_type {
        3 => {
            let text = node
                .get("nodeValue")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some(DomNode::Text {
                id: next_synth_id(counter),
                text,
            })
        }
        1 => {
            let tag = node
                .get("localName")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| node.get("nodeName").and_then(|v| v.as_str()))
                .unwrap_or("div")
                .to_ascii_lowercase();
            let mut attrs = BTreeMap::new();
            if let Some(arr) = node.get("attributes").and_then(|v| v.as_array()) {
                let mut i = 0;
                while i + 1 < arr.len() {
                    if let (Some(k), Some(v)) = (arr[i].as_str(), arr[i + 1].as_str()) {
                        attrs.insert(k.to_string(), v.to_string());
                    }
                    i += 2;
                }
            }
            let mut children = Vec::new();
            if let Some(ch_arr) = node.get("children").and_then(|v| v.as_array()) {
                for ch in ch_arr {
                    if let Some(dn) = cdp_node_to_dom_node(ch, counter) {
                        children.push(dn);
                    }
                }
            }
            Some(DomNode::Element {
                id: next_synth_id(counter),
                tag,
                attrs,
                children,
                ns: None,
            })
        }
        _ => None,
    }
}

fn attach_closed_shadows(node: &mut DomNode, closed: &HashMap<String, Vec<DomNode>>) {
    match node {
        DomNode::Element {
            attrs, children, ..
        } => {
            if let Some(id_attr) = attrs.get("id")
                && let Some(shadow_nodes) = closed.get(id_attr)
            {
                let already_has_closed = children.iter().any(|c| {
                    matches!(
                        c,
                        DomNode::ShadowRoot {
                            mode: ShadowMode::Closed,
                            ..
                        }
                    )
                });
                if !already_has_closed {
                    for s in shadow_nodes {
                        children.push(s.clone());
                    }
                }
            }
            for c in children.iter_mut() {
                attach_closed_shadows(c, closed);
            }
        }
        DomNode::ShadowRoot { children, .. } => {
            for c in children.iter_mut() {
                attach_closed_shadows(c, closed);
            }
        }
        DomNode::Frame { frame, .. } => attach_closed_shadows(&mut frame.tree, closed),
        _ => {}
    }
}
