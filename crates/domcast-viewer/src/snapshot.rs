//! Hidden `--snapshot out.png`: WKWebView `takeSnapshot` of the whole webview, for
//! deterministic WebKit fidelity checks (no screen-recording permission needed).

use crate::app::UserEvent;
use block2::RcBlock;
use objc2::MainThreadMarker;
use objc2_app_kit::{NSBitmapImageFileType, NSBitmapImageRep, NSImage};
use objc2_foundation::{NSDictionary, NSError};
use objc2_web_kit::WKSnapshotConfiguration;
use std::path::PathBuf;
use tao::event_loop::EventLoopProxy;
use wry::WebViewExtMacOS;

pub(crate) fn take(webview: &wry::WebView, out: PathBuf, proxy: EventLoopProxy<UserEvent>) {
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = proxy.send_event(UserEvent::SnapshotDone(
            Err("not on the main thread".into()),
        ));
        return;
    };
    let wk = webview.webview();
    let config = unsafe { WKSnapshotConfiguration::new(mtm) };
    let handler = RcBlock::new(move |image: *mut NSImage, error: *mut NSError| {
        // SAFETY: WebKit passes either a valid image or a valid error (or null).
        let res = unsafe { encode_png(image, error) }.and_then(|png| {
            std::fs::write(&out, png).map_err(|e| format!("{}: {e}", out.display()))
        });
        let _ = proxy.send_event(UserEvent::SnapshotDone(res));
    });
    unsafe { wk.takeSnapshotWithConfiguration_completionHandler(Some(&config), &handler) };
}

unsafe fn encode_png(image: *mut NSImage, error: *mut NSError) -> Result<Vec<u8>, String> {
    let Some(image) = (unsafe { image.as_ref() }) else {
        let why = unsafe { error.as_ref() }
            .map(|e| e.localizedDescription().to_string())
            .unwrap_or_else(|| "WebKit returned no image".into());
        return Err(why);
    };
    let tiff = image.TIFFRepresentation().ok_or("no TIFF representation")?;
    let rep = NSBitmapImageRep::imageRepWithData(&tiff).ok_or("cannot decode TIFF")?;
    let png = unsafe {
        rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new())
    }
    .ok_or("PNG encoding failed")?;
    Ok(png.to_vec())
}
