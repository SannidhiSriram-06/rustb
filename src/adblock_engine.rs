//! Ad blocking powered by Brave's `adblock` crate (uBlock Origin / ABP filter syntax).
//!
//! Two layers:
//! 1. `Engine` — used for navigation checks (top-level + frames).
//! 2. WKContentRuleList — the same filters compiled into WebKit's native blocker, which
//!    blocks sub-resources (scripts, images, XHR) inside the WebKit network process at ~zero RAM cost.
use adblock::{Engine, FilterSet, lists::ParseOptions, request::Request};
use block2::RcBlock;
use objc2::{MainThreadMarker, rc::Retained};
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore};
use std::{hash::{DefaultHasher, Hash, Hasher}, path::PathBuf};
use wry::{WebView, WebViewExtMacOS};

/// WebKit refuses rule lists larger than this.
const MAX_WK_RULES: usize = 149_000;

/// Hides common ad containers on every page (cosmetic filtering, first cut).
pub const COSMETIC_JS: &str = r#"
(()=>{const st=document.createElement('style');
st.textContent='.adsbygoogle,.ad-banner,[id^="google_ads_"],iframe[src*="doubleclick.net"]{display:none!important}';
(document.head||document.documentElement).appendChild(st)})();
"#;

pub struct Blocker {
    pub engine: Engine,
    /// Cache identifier for the compiled WebKit rule list (derived from the list files).
    pub wk_ident: String,
    /// On-disk copy of the WebKit content-blocker JSON; only read if WebKit lost its compiled cache.
    pub wk_json_path: PathBuf,
}

fn filter_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/rustb/filters"))
}

fn filter_files() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = filter_dir().and_then(|d| std::fs::read_dir(d).ok()).into_iter()
        .flat_map(|rd| rd.flatten().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "txt")).collect();
    v.sort();
    v
}

pub fn load() -> Blocker {
    let basic = include_str!("../filters/basic.txt").to_string();
    let files = filter_files();
    // Identify the list set by name/size/mtime so we can skip all heavy work when nothing changed.
    let mut h = DefaultHasher::new();
    basic.hash(&mut h);
    for f in &files {
        f.hash(&mut h);
        if let Ok(m) = std::fs::metadata(f) { m.len().hash(&mut h); m.modified().ok().hash(&mut h); }
    }
    let wk_ident = format!("rustb-{:x}", h.finish());
    let wk_json_path = filter_dir().unwrap_or_default().join(format!(".compiled-{wk_ident}.json"));
    let texts = || std::iter::once(basic.clone()).chain(files.iter().filter_map(|f| std::fs::read_to_string(f).ok()));

    // First run with these lists: convert to WebKit rules and cache to disk. The debug-mode
    // FilterSet is huge, so it lives only in this block and never during normal browsing.
    if !wk_json_path.exists() {
        let mut set = FilterSet::new(true);
        for t in texts() { set.add_filter_list(t, ParseOptions::default()); }
        let mut rules = set.into_content_blocking().map(|(r, _)| r).unwrap_or_default();
        rules.truncate(MAX_WK_RULES);
        if let Some(d) = wk_json_path.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(&wk_json_path, serde_json::to_string(&rules).unwrap_or_else(|_| "[]".into()));
    }
    // Compact (non-debug) engine for navigation checks.
    let mut set = FilterSet::new(false);
    for t in texts() { set.add_filter_list(t, ParseOptions::default()); }
    Blocker { engine: Engine::new_with_filter_set(set), wk_ident, wk_json_path }
}

pub fn should_block(engine: &Engine, url: &str) -> bool {
    if !url.starts_with("http") { return false; }
    Request::new(url, url, "document", "GET")
        .map(|r| { let res = engine.check_network_request(&r); res.filter.is_some() && res.exception.is_none() })
        .unwrap_or(false)
}

/// Attaches the compiled WebKit rule list to a webview. The compiled list is cached by
/// WebKit under `wk_ident`, so only the first call pays the compile cost.
pub fn attach_wk_rules(view: &WebView, b: &Blocker) {
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(store) = (unsafe { WKContentRuleListStore::defaultStore(mtm) }) else { return };
    let ucc = unsafe { view.webview().configuration().userContentController() };
    let ident = NSString::from_str(&b.wk_ident);
    let json_path = b.wk_json_path.clone();

    let (store2, ident2, ucc2) = (store.clone(), ident.clone(), ucc.clone());
    let compiled = RcBlock::new({
        let ucc = ucc.clone();
        move |list: *mut WKContentRuleList, _e: *mut NSError| {
            if let Some(l) = unsafe { list.as_ref() } { unsafe { ucc.addContentRuleList(l) } }
        }
    });
    let lookup = RcBlock::new(move |list: *mut WKContentRuleList, _e: *mut NSError| {
        if let Some(l) = unsafe { list.as_ref() } {
            unsafe { ucc2.addContentRuleList(l) };
        } else {
            // Cache miss (first run / lists changed): read the JSON from disk just for this compile.
            let Ok(text) = std::fs::read_to_string(&json_path) else { return };
            let json = NSString::from_str(&text);
            unsafe {
                store2.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                    Some(&ident2), Some(&json), Some(&compiled));
            }
        }
    });
    unsafe { store.lookUpContentRuleListForIdentifier_completionHandler(Some(&ident), Some(&lookup)) };
    let _: Option<Retained<NSString>> = None;
}

/// Fully tears down a tab's WKWebView so its WebContent process actually exits.
/// Merely dropping the wry `WebView` leaves the process alive (observed: 14 helper
/// processes survived after their tabs were discarded), so we first stop loading, navigate to
/// a blank page and ask WebKit to close the page via its private `_close`.
pub fn discard(view: WebView) {
    use objc2::{msg_send, sel, runtime::{AnyObject, Sel}};
    let wk = view.webview();
    unsafe {
        wk.stopLoading();
        let obj: &AnyObject = &wk;
        let close: Sel = sel!(_close);
        let responds: bool = msg_send![obj, respondsToSelector: close];
        if responds { let _: () = msg_send![obj, _close]; }
    }
    drop(wk);
    drop(view);
}
