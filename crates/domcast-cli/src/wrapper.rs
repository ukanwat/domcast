//! A wrapper page and its local files go together: `play --browser --wrapper` serves the
//! wrapper's directory beside it, and `export --wrapper` inlines its local scripts and
//! stylesheets, so a page that runs in one runs in the other.

use crate::error::CliError;
use regex::Regex;
use std::path::{Component, Path, PathBuf};
use std::sync::LazyLock;

/// Paths domcast itself serves next to a wrapper (and replaces or inlines in an export).
pub const DOMCAST_PATHS: &[&str] = &["/player.min.js", "/media.min.js", "/steps.min.js", "/recording.dcast", "/events"];

/// The file under `dir` that a wrapper's reference `url` names, if it is a local file: relative,
/// or absolute from the wrapper's directory, never outside it. Remote URLs, data: URLs and the
/// paths domcast serves itself are not local files.
pub fn local_file(dir: &Path, url: &str) -> Option<PathBuf> {
    let url = url.split(['?', '#']).next()?;
    if url.is_empty() || url.starts_with("//") || url.contains(':') || DOMCAST_PATHS.contains(&url) {
        return None;
    }
    let rel = Path::new(url.trim_start_matches('/'));
    let mut out = dir.to_path_buf();
    for c in rel.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    Some(out)
}

static SCRIPT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?is)<script\b([^>]*?)\ssrc\s*=\s*["']([^"']+)["']([^>]*)>\s*</script>"#).unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)<link\b[^>]*>"#).unwrap());
static ATTR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?is)\b(rel|href)\s*=\s*["']([^"']*)["']"#).unwrap());

fn read(dir: &Path, url: &str, path: &Path) -> Result<String, CliError> {
    std::fs::read_to_string(path).map_err(|e| {
        CliError::not_found(
            "WRAPPER_FILE_NOT_FOUND",
            format!("The wrapper references '{url}' ({}): {e}", path.display()),
            format!("Put the file next to the wrapper in {}, or reference it by an absolute URL.", dir.display()),
        )
    })
}

/// The wrapper with every local `<script src>` and `<link rel="stylesheet" href>` replaced by
/// its file's content. Inlined files are not followed further (a script's own `import`s and a
/// stylesheet's `url()`s stay as they are).
pub fn inline_local(html: &str, dir: &Path) -> Result<String, CliError> {
    let mut err = None;
    let out = SCRIPT.replace_all(html, |c: &regex::Captures| {
        let Some(path) = local_file(dir, &c[2]) else { return c[0].to_string() };
        match read(dir, &c[2], &path) {
            Ok(js) => format!("<script{}{}>{}</script>", &c[1], &c[3], js.replace("</script", "<\\/script")),
            Err(e) => {
                err.get_or_insert(e);
                c[0].to_string()
            }
        }
    });
    let out = LINK.replace_all(&out, |c: &regex::Captures| {
        let (mut rel, mut href) = (None, None);
        for a in ATTR.captures_iter(&c[0]) {
            match a[1].to_ascii_lowercase().as_str() {
                "rel" => rel = Some(a[2].to_ascii_lowercase()),
                _ => href = Some(a[2].to_string()),
            }
        }
        let (Some(rel), Some(href)) = (rel, href) else { return c[0].to_string() };
        let Some(path) = local_file(dir, &href).filter(|_| rel.split_whitespace().any(|r| r == "stylesheet")) else {
            return c[0].to_string();
        };
        match read(dir, &href, &path) {
            Ok(css) => format!("<style>{}</style>", css.replace("</style", "<\\/style")),
            Err(e) => {
                err.get_or_insert(e);
                c[0].to_string()
            }
        }
    });
    match err {
        Some(e) => Err(e),
        None => Ok(out.into_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_files_are_inlined_and_the_rest_stays() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.js"), "const a = '</script>';").unwrap();
        std::fs::create_dir(dir.path().join("css")).unwrap();
        std::fs::write(dir.path().join("css/style.css"), "body { color: red }").unwrap();
        let html = r#"<link rel="stylesheet" href="./css/style.css?v=2"><link rel="icon" href="x.png">
<script src="/player.min.js"></script><script src="https://cdn.example/x.js"></script>
<script type="module" src="app.js"></script>"#;
        let out = inline_local(html, dir.path()).unwrap();
        assert!(out.contains("<style>body { color: red }</style>"), "{out}");
        assert!(out.contains(r#"<link rel="icon" href="x.png">"#));
        assert!(out.contains(r#"<script src="/player.min.js"></script>"#));
        assert!(out.contains(r#"<script src="https://cdn.example/x.js"></script>"#));
        assert!(out.contains(r#"<script type="module">const a = '<\/script>';</script>"#), "{out}");
    }

    #[test]
    fn a_missing_file_is_an_error_and_paths_stay_inside_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let e = inline_local(r#"<script src="gone.js"></script>"#, dir.path()).unwrap_err();
        assert_eq!(e.code, "WRAPPER_FILE_NOT_FOUND");
        assert_eq!(local_file(dir.path(), "../secret.txt"), None);
        assert_eq!(local_file(dir.path(), "/a/../../b"), None);
        assert_eq!(local_file(dir.path(), "/recording.dcast"), None);
        assert_eq!(local_file(dir.path(), "/a/b.js"), Some(dir.path().join("a/b.js")));
    }
}
