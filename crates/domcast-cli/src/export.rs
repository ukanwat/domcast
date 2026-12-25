use crate::assets::{STEPS_MIN_JS, player_with_media};
use base64::Engine;

pub struct HtmlBundleOpts {
    pub title: String,
    pub copy_mode: bool,
    pub controls: bool,
    pub search: bool,
    pub autoplay: bool,
    pub loop_playback: bool,
    pub wrapper_html: Option<String>,
}

/// Builds a single self-contained, zero-network `.html` file embedding `player.min.js`
/// and the base64-encoded `.dcast` binary archive.
pub fn build_standalone_html(dcast_bytes: &[u8], opts: &HtmlBundleOpts) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(dcast_bytes);
    // Escape closing </script> inside embedded JS so HTML parsers never prematurely close the tag.
    let safe_player_js = player_with_media().replace("</script", "<\\/script");
    let title = html_escape(&opts.title);

    if let Some(wrapper) = &opts.wrapper_html {
        // The page may use anything the player has, so it carries the optional modules too.
        let steps_js = STEPS_MIN_JS.replace("</script", "<\\/script");
        let injected_script = format!(
            r#"<script>{steps_js}
{safe_player_js}</script>
<script>
window.__DOMCAST_DATA_URL__ = "data:application/octet-stream;base64,{b64}";
</script>"#
        );
        let mut out = wrapper.clone();
        for module in ["media", "steps"] {
            out = out.replace(&format!("<script src=\"/{module}.min.js\"></script>"), "");
        }
        out = out.replace("{{DOMCAST_SRC}}", &format!("data:application/octet-stream;base64,{b64}"));
        out = out.replace("{{DOMCAST_TITLE}}", &title);
        if out.contains("src=\"/recording.dcast\"") {
            out = out.replace(
                "src=\"/recording.dcast\"",
                &format!("src=\"data:application/octet-stream;base64,{b64}\""),
            );
        }
        if out.contains("'/recording.dcast'") {
            out = out.replace(
                "'/recording.dcast'",
                &format!("'data:application/octet-stream;base64,{b64}'"),
            );
        }
        if out.contains("<script src=\"/player.min.js\"></script>") {
            out = out.replace("<script src=\"/player.min.js\"></script>", &injected_script);
        } else if let Some(idx) = out.find("</head>") {
            out.insert_str(idx, &format!("{injected_script}\n"));
        } else {
            out = format!("{injected_script}\n{out}");
        }
        return out;
    }

    let mut attrs = Vec::new();
    if opts.controls {
        attrs.push("controls");
    }
    if opts.copy_mode {
        attrs.push("copy-mode");
    }
    if opts.search {
        attrs.push("search");
    }
    if opts.autoplay {
        attrs.push("autoplay");
    }
    if opts.loop_playback {
        attrs.push("loop");
    }
    let attrs_str = if attrs.is_empty() {
        String::new()
    } else {
        format!(" {}", attrs.join(" "))
    };

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{title}</title>
<style>
  *,*::before,*::after{{box-sizing:border-box}}
  html,body{{margin:0;padding:0;height:100%;background:#0d0f14;color:#f3f4f6;font:14px/1.5 ui-sans-serif,system-ui,-apple-system,sans-serif}}
  .wrap{{display:flex;flex-direction:column;height:100vh;padding:16px;gap:12px}}
  header{{display:flex;align-items:center;justify-content:space-between;gap:12px;flex-shrink:0}}
  h1{{margin:0;font-size:15px;font-weight:600;color:#e5e7eb;overflow:hidden;text-overflow:ellipsis;white-space:nowrap}}
  .badge{{font-size:11px;color:#9ca3af;border:1px solid #262b38;border-radius:999px;padding:2px 8px;white-space:nowrap}}
  domcast-player{{flex:1;min-height:0;width:100%;border:1px solid #262b38;border-radius:8px}}
</style>
<script>{safe_player_js}</script>
</head>
<body>
<div class="wrap">
  <header>
    <h1>{title}</h1>
    <span class="badge">offline .dcast</span>
  </header>
  <domcast-player id="player"{attrs_str}></domcast-player>
</div>
<script>
(function(){{
  var b64 = "{b64}";
  var bin = atob(b64);
  var bytes = new Uint8Array(bin.length);
  for (var i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
  var url = URL.createObjectURL(new Blob([bytes], {{ type: "application/octet-stream" }}));
  document.getElementById("player").setAttribute("src", url);
}})();
</script>
</body>
</html>
"#
    )
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
