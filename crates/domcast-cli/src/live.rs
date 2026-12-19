//! `domcast live <url>`: a headless browser you drive from a normal tab. It records with
//! `--stream` and a random control token, and serves a viewer page (URL bar, back/forward/
//! reload, the live player in control mode, latency readout) on the next port.

use crate::assets::PLAYER_LIVE_MIN_JS;
use crate::error::CliError;
use crate::stream;
use axum::Router;
use axum::http::header;
use axum::response::Html;
use axum::routing::get;
use domcast_cdp::{CdpRecorder, ReadPacing, RecordOpts};
use std::io::Read;
use std::time::{Duration, Instant};

const LIVE_HTML: &str = include_str!("../assets/live.html");

pub struct LiveArgs {
    pub url: Option<String>,
    pub host: String,
    pub port: u16,
    pub idle_exit: Duration,
    pub deadline: Duration,
    pub headed: bool,
}

fn random_token() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub async fn run(args: LiveArgs) -> Result<(), CliError> {
    let token = random_token();
    let (live, tap) = stream::start(stream::Args {
        addr: &format!("{}:{}", args.host, args.port),
        token: Some(token.clone()),
        control_token: Some(token.clone()),
        redact: None,
    })
    .await?;
    let recorder = CdpRecorder::start_with_tap(
        RecordOpts {
            url: Some(args.url.clone().unwrap_or_else(|| "https://example.com".into())),
            headless: !args.headed,
            // Someone drives the page and watches the result: read changes as soon as possible.
            read_pacing: ReadPacing::INTERACTIVE,
            // The viewer predicts each wheel input's final offset; the page lands there at once.
            smooth_scroll: false,
            ..Default::default()
        },
        Some(Box::new(tap)),
    )
    .await
    .map_err(crate::session::recorder_start_error)?;
    live.set_control(recorder.session());

    let html = LIVE_HTML.replace("__STREAM_PORT__", &live.local_addr().port().to_string());
    let app = Router::new()
        .route("/", get(move || async move { Html(html) }))
        .route(
            "/player-live.min.js",
            get(|| async { ([(header::CONTENT_TYPE, "application/javascript; charset=utf-8")], PLAYER_LIVE_MIN_JS) }),
        );
    let view_addr = format!("{}:{}", args.host, args.port + 1);
    let listener = tokio::net::TcpListener::bind(&view_addr).await.map_err(|e| {
        CliError::bad_args("BIND_FAILED", format!("viewer port {view_addr}: {e}"), "Pick another --port.")
    })?;
    let shown_host = if args.host == "0.0.0.0" { "127.0.0.1" } else { args.host.as_str() };
    eprintln!("domcast live: stream ws://{shown_host}:{} (control token required)", args.port);
    println!("open: http://{shown_host}:{}/#t={token}", args.port + 1);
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
    let reason = loop {
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(5)) => {}
            _ = tokio::signal::ctrl_c() => break "signal".to_string(),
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
