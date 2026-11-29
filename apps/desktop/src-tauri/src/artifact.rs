//! The `henia-artifact` scheme: serves the artifact renderer (sandbox.html and the scripts
//! it loads) from the app's own files, with a policy of its own. The window shows it in an
//! iframe with `sandbox="allow-scripts"`, so the artifact gets an opaque origin, and this
//! policy takes the network from it: no fetch, no WebSocket, no form, no other frame.
//! Only the built UI files are served, read only.

use std::borrow::Cow;

use tauri::http::{header, Request, Response, StatusCode};
use tauri::{AppHandle, Runtime};

pub const SCHEME: &str = "henia-artifact";

/// What an artifact may do: run its own scripts and styles, show inline pictures. Nothing
/// leaves the frame.
pub const POLICY: &str = "default-src 'none'; script-src 'self' 'unsafe-inline' 'unsafe-eval' blob: http://henia-artifact.localhost henia-artifact:; style-src 'self' 'unsafe-inline' http://henia-artifact.localhost henia-artifact:; img-src data: blob:; font-src data:; media-src data: blob:; connect-src 'none'; frame-src 'none'; worker-src blob:; form-action 'none'; base-uri 'none'";

/// Files the renderer needs: its page and the bundled scripts and styles.
pub fn allowed(path: &str) -> bool {
    let path = path.trim_start_matches('/');
    path == "sandbox.html"
        || (path.starts_with("assets/")
            && !path.contains("..")
            && (path.ends_with(".js") || path.ends_with(".css") || path.ends_with(".woff2")))
}

fn status(code: StatusCode) -> Response<Cow<'static, [u8]>> {
    Response::builder()
        .status(code)
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Cow::Borrowed(&b""[..]))
        .unwrap_or_default()
}

pub fn serve<R: Runtime>(
    app: &AppHandle<R>,
    request: Request<Vec<u8>>,
) -> Response<Cow<'static, [u8]>> {
    if request.method() != tauri::http::Method::GET {
        return status(StatusCode::METHOD_NOT_ALLOWED);
    }
    let path = request.uri().path().to_string();
    if !allowed(&path) {
        return status(StatusCode::NOT_FOUND);
    }
    let Some(asset) = app
        .asset_resolver()
        .get(path.trim_start_matches('/').to_string())
    else {
        return status(StatusCode::NOT_FOUND);
    };
    Response::builder()
        .header(header::CONTENT_TYPE, asset.mime_type)
        .header("Content-Security-Policy", POLICY)
        // The frame's origin is opaque ("null"): its module scripts load as cross-origin.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header("X-Content-Type-Options", "nosniff")
        .header("Referrer-Policy", "no-referrer")
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .body(Cow::Owned(asset.bytes))
        .unwrap_or_else(|_| status(StatusCode::INTERNAL_SERVER_ERROR))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_renderer_and_its_bundled_files_are_served() {
        assert!(allowed("/sandbox.html"));
        assert!(allowed("/assets/main-abc123.js"));
        assert!(allowed("/assets/sandbox-x.css"));
        assert!(!allowed("/index.html"));
        assert!(!allowed("/assets/../index.html"));
        assert!(!allowed("/assets/logo.png"));
        assert!(!allowed("/../../Cargo.toml"));
    }

    #[test]
    fn the_policy_takes_the_network_away() {
        assert!(POLICY.contains("connect-src 'none'"));
        assert!(POLICY.contains("default-src 'none'"));
        assert!(POLICY.contains("form-action 'none'"));
        assert!(!POLICY.contains("https:"));
    }
}
