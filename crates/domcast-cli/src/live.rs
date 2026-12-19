//! `domcast live <url>`: a headless browser you drive from a normal tab. It records with
//! `--stream` and a random control token, and serves a viewer page (URL bar, back/forward/
//! reload, the live player in control mode, latency readout) on the next port.

use crate::assets::{MEDIA_MIN_JS, PLAYER_LIVE_MIN_JS};
use crate::error::CliError;
use crate::stream;
use axum::Router;
use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use domcast_cdp::{CdpRecorder, ReadPacing, RecordOpts};
use std::time::{Duration, Instant};

const LIVE_HTML: &str = include_str!("../assets/live.html");

pub struct LiveArgs {
    pub url: Option<String>,
    pub host: String,
    pub port: u16,
    pub idle_exit: Duration,
    pub deadline: Duration,
    pub headed: bool,
    pub platform_fonts: bool,
    pub allow_origins: Vec<String>,
}

/// A token from the OS CSPRNG; `live` refuses to start without one (a guessable token would
/// hand a real browser to anyone).
fn random_token() -> Result<String, CliError> {
    domcast_stream::random_token()
        .map_err(|e| CliError::bad_args("NO_RANDOMNESS", e.to_string(), "domcast live needs the OS random number generator."))
}

pub async fn run(args: LiveArgs) -> Result<(), CliError> {
    // Two scopes, two tokens: the viewer page gets the control token (whoever opens it drives
    // the browser); the viewer token is unused here but keeps watch-only access distinct.
    let (token, control_token) = (random_token()?, random_token()?);
    let (live, tap) = stream::start(stream::Args {
        addr: &format!("{}:{}", args.host, args.port),
        token: Some(token),
        control_token: Some(control_token.clone()),
        allow_origins: args.allow_origins.clone(),
        redact: None,
    })
    .await?;
    // The page's sound: the browser plays into a sink of its own, captured below.
    #[cfg(feature = "audio")]
    let sink = crate::audio::AudioSink::create()
        .inspect_err(|e| eprintln!("domcast live: no sound ({e}); needs a PulseAudio server with pactl and parec"))
        .ok();
    #[cfg(feature = "audio")]
    let audio_sink = sink.as_ref().map(|s| s.name.clone());
    #[cfg(not(feature = "audio"))]
    let audio_sink = None;
    let recorder = CdpRecorder::start_with_tap(
        RecordOpts {
            // The browser starts on its empty page; the page is opened once it is up (below).
            url: Some("about:blank".into()),
            headless: !args.headed,
            // Someone drives the page and watches the result: read changes as soon as possible.
            read_pacing: ReadPacing::INTERACTIVE,
            // The viewer predicts each wheel input's final offset; the page lands there at once.
            smooth_scroll: false,
            // Video and canvas pixels are real-time tracks at the rate the viewers' links allow.
            tile_budget: Some(live.media_budget()),
            audio_sink,
            platform_fonts: args.platform_fonts,
            ..Default::default()
        },
        Some(Box::new(tap)),
    )
    .await
    .map_err(crate::session::recorder_start_error)?;
    live.set_control(recorder.session());
    #[cfg(feature = "audio")]
    let _capture = sink.as_ref().and_then(|s| s.capture(recorder.session(), live.media_budget()).inspect_err(|e| eprintln!("domcast live: no sound ({e})")).ok());
    // Like a browser: a page that fails to load (DNS, TLS, an HTTP error) is a page, Chrome's
    // error page, streamed with its URL so the viewer can reload; it never ends the session.
    // Only the infrastructure failing (Chrome, a port) ends `live`.
    let url = args.url.clone().unwrap_or_else(|| "https://example.com".into());
    {
        use domcast_stream::PageControl;
        match recorder.session().cdp("Page.navigate", serde_json::json!({ "url": url })).await {
            Ok(r) if r.get("errorText").and_then(|e| e.as_str()).is_some_and(|e| !e.is_empty()) => {
                eprintln!("domcast live: {url} did not load ({}); the viewer shows the browser's error page", r["errorText"].as_str().unwrap_or(""));
            }
            Ok(_) => {}
            Err(e) => eprintln!("domcast live: opening {url}: {e}"),
        }
    }

    let html = LIVE_HTML.replace("__STREAM_PORT__", &live.local_addr().port().to_string());
    let app = Router::new()
        .route("/", get(move || async move { Html(html) }))
        .route(
            "/player-live.min.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], PLAYER_LIVE_MIN_JS) }),
        )
        // Loaded next to the player when the page has canvas, video tiles or media.
        .route(
            "/media.min.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], MEDIA_MIN_JS) }),
        );
    // `--port 0`: the OS picks both ports (nothing can collide); otherwise port + 1.
    let view_addr = format!("{}:{}", args.host, if args.port == 0 { 0 } else { args.port + 1 });
    let listener = tokio::net::TcpListener::bind(&view_addr).await.map_err(|e| {
        CliError::bad_args("BIND_FAILED", format!("viewer port {view_addr}: {e}"), "Pick another --port.")
    })?;
    let shown_host = if args.host == "0.0.0.0" { "127.0.0.1" } else { args.host.as_str() };
    let view_port = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    eprintln!("domcast live: stream ws://{shown_host}:{} (control token required)", live.local_addr().port());
    println!("open: http://{shown_host}:{view_port}/#t={control_token}");
    eprintln!(
        "exits after {} min with no viewer, or at the {} min deadline, or on Ctrl+C",
        args.idle_exit.as_secs() / 60,
        args.deadline.as_secs() / 60
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // Self-kill: no viewer for `idle_exit`, the hard deadline, or a signal.
    let started = Instant::now();
    let mut last_viewer = Instant::now();
    // SIGTERM as SIGINT: shut down cleanly, so the browser goes with us.
    #[cfg(unix)]
    let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let terminated = async {
        #[cfg(unix)]
        if let Some(t) = term.as_mut() {
            t.recv().await;
            return;
        }
        std::future::pending::<()>().await
    };
    tokio::pin!(terminated);
    let reason = loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = tokio::signal::ctrl_c() => break "signal".to_string(),
            _ = &mut terminated => break "terminated".to_string(),
        }
        if live.stats().clients > 0 {
            last_viewer = Instant::now();
        }
        if last_viewer.elapsed() >= args.idle_exit {
            break format!("no viewer for {} s", args.idle_exit.as_secs());
        }
        if started.elapsed() >= args.deadline {
            break format!("hard deadline {} s", args.deadline.as_secs());
        }
    };
    eprintln!("domcast live: stopping ({reason})");
    server.abort();
    let _ = tokio::time::timeout(Duration::from_secs(20), recorder.stop()).await;
    Ok(())
}
