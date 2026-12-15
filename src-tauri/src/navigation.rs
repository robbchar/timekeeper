//! Keeps the webview on the app's own pages. The CSP stops `fetch` to other hosts, but not
//! `location = "https://…?data"`, so injected script could otherwise navigate data away.
//! `window.open` needs no guard: with no handler, Tauri denies new windows.

use tauri::{
    plugin::{Builder, TauriPlugin},
    Runtime, Url,
};

/// Refuses any navigation away from the bundled UI, or from the dev server under `tauri dev`.
pub fn guard<R: Runtime>(dev_url: Option<Url>) -> TauriPlugin<R> {
    Builder::new("navigation-guard")
        .on_navigation(move |_, url| is_app_url(url, dev_url.as_ref()))
        .build()
}

/// The bundled UI is `tauri://localhost` on Linux and `http(s)://tauri.localhost` on Windows.
fn is_app_url(url: &Url, dev_url: Option<&Url>) -> bool {
    let bundled = match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost") && url.port().is_none(),
        _ => false,
    };
    bundled || dev_url.is_some_and(|dev| dev.origin() == url.origin())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    #[test]
    fn allows_the_bundled_ui_on_each_platform() {
        assert!(is_app_url(&url("http://tauri.localhost/"), None));
        assert!(is_app_url(&url("https://tauri.localhost/index.html"), None));
        assert!(is_app_url(&url("tauri://localhost/"), None));
    }

    #[test]
    fn refuses_other_hosts_and_schemes() {
        for other in [
            "https://example.com/?leak=1",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost:8080/",
            "http://localhost:1420/",
            "tauri://example.com/",
            "file:///C:/Windows/win.ini",
            "data:text/html,hi",
            "javascript:alert(1)",
        ] {
            assert!(!is_app_url(&url(other), None), "{other}");
        }
    }

    #[test]
    fn allows_only_the_dev_server_origin_in_dev() {
        let dev = url("http://localhost:1420");
        assert!(is_app_url(
            &url("http://localhost:1420/src/main.tsx"),
            Some(&dev)
        ));
        assert!(!is_app_url(&url("http://localhost:1421/"), Some(&dev)));
        assert!(!is_app_url(&url("https://localhost:1420/"), Some(&dev)));
        assert!(!is_app_url(&url("https://example.com/"), Some(&dev)));
    }
}
