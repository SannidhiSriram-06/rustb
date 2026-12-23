//! Small AppKit helpers.
use objc2_app_kit::NSWindowOrderingMode;
use wry::{WebView, WebViewExtMacOS};

/// Re-stacks the webview above its siblings so the omnibox dropdown draws over page content.
pub fn bring_to_front(view: &WebView) {
    let wk = view.webview();
    if let Some(parent) = unsafe { wk.superview() } {
        parent.addSubview_positioned_relativeTo(&wk, NSWindowOrderingMode::Above, None);
    }
}
