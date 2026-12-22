//! What a webview build puts in its windows beside the app: the script that
//! keeps the app running while its page is out of sight, the type faces, and
//! the desktop window's icon.

/// Keeps the app's tasks running while its page is out of sight: a window
/// minimised or covered, a phone locked or another app in front. Every
/// webview build has it in the page's head, ahead of the renderer.
#[cfg(not(feature = "web"))]
pub(crate) const KEEP_RUNNING_JS: &str = include_str!("keep_running.js");

/// The type faces' sheet, linked from a webview's head, so the faces are
/// asked for as the page loads rather than once the app has mounted: they
/// are `display=optional`, used only if they arrive in time for the first
/// text. It must not hold up the first paint, which a phone with no network
/// would wait on, so it loads as print media and switches itself on once it
/// has arrived; until then, and offline, the system's faces stand in.
#[cfg(not(feature = "web"))]
pub(crate) fn font_head() -> String {
    format!(
        r#"<link rel="preconnect" href="https://fonts.gstatic.com" crossorigin><link rel="stylesheet" href="{}" media="print" onload="this.media='all'">"#,
        crate::app::FONT_CSS_URL
    )
}

/// The Dust mark on the window. GNOME's launcher uses the `.desktop` icon;
/// this is what the title bar shows.
#[cfg(feature = "desktop")]
pub(crate) fn window_icon() -> dioxus::desktop::tao::window::Icon {
    dioxus::desktop::icon_from_memory(include_bytes!("../assets/icon.png"))
        .expect("assets/icon.png")
}
