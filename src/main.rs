//! rustb — a macOS-only, memory-capped browser built on WKWebView (via wry).
mod adblock_engine;
mod history;
mod macos;
mod memory;
mod menu;

use std::{cell::{Cell, RefCell}, rc::Rc, sync::{Arc, atomic::{AtomicUsize, Ordering}}, time::Instant};
use tao::{
    dpi::LogicalSize,
    event::{Event, StartCause, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder},
    platform::macos::WindowBuilderExtMacOS,
    window::WindowBuilder,
};
use wry::{
    Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize as WLogicalSize},
};

/// tab strip 42 + toolbar 44 + bookmarks bar 33
const CHROME_BASE_H: f64 = 86.0; // tab strip 42 + toolbar 44
const BOOKMARKS_H: f64 = 33.0;
const FIND_H: f64 = 40.0;
fn chrome_height(bm: bool, find: bool) -> f64 { CHROME_BASE_H + if bm { BOOKMARKS_H } else { 0.0 } + if find { FIND_H } else { 0.0 } }
const NEWTAB: &str = "rustb://newtab";
const HISTORY: &str = "rustb://history";
const MEM_LIMIT: u64 = 1_500_000_000; // 1.5 GB hard cap: sleep every tab but the current one
const SOFT_RATIO: f64 = 0.8; // above 80% of the cap: sleep least-recently-used tabs, one per tick

#[derive(Debug)]
enum UserEvent {
    Ipc(String),
    Mem(u64),
    Title(usize, String),
    Url(usize, String),
    Scroll(usize, f64),
    Loaded(usize),
}


struct Tab {
    id: usize,
    url: String,
    title: String,
    /// `None` means the tab is discarded (asleep) and uses ~0 memory.
    view: Option<WebView>,
    /// Last known vertical scroll offset; restored after a sleeping tab is woken.
    scroll: f64,
    restore: bool,
    last_active: Instant,
    zoom: f64,
}

/// Reports the top frame's scroll position (throttled) so a discarded tab can be restored.
const SCROLL_JS: &str = r#"
if (window.top === window) { let t = 0;
  addEventListener('scroll', () => { clearTimeout(t); t = setTimeout(() => window.ipc.postMessage('scroll:' + scrollY), 400); }, { passive: true }); }
"#;

fn normalize(input: &str) -> String {
    let t = input.trim();
    if t.contains("://") { t.into() }
    else if t.contains('.') && !t.contains(' ') { format!("https://{t}") }
    else { format!("https://www.google.com/search?q={}", t.replace(' ', "+")) }
}

fn main() {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = WindowBuilder::new()
        .with_title("rustb")
        .with_titlebar_transparent(true)
        .with_title_hidden(true)
        .with_fullsize_content_view(true)
        .with_traffic_light_inset(tao::dpi::LogicalPosition::new(14.0, 14.0))
        .with_inner_size(LogicalSize::new(1280.0, 800.0))
        .build(&event_loop)
        .unwrap();

    let blocker = Rc::new(adblock_engine::load());
    // Lifetime "trackers & ads blocked" total, persisted so the new-tab stats survive restarts.
    let stats_path = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support/rustb/stats.txt"));
    let blocked = Arc::new(AtomicUsize::new(
        stats_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| t.trim().parse().ok()).unwrap_or(0)));
    let mut saved_blocked = blocked.load(Ordering::Relaxed);

    let size = |w: &tao::window::Window| w.inner_size().to_logical::<f64>(w.scale_factor());
    // The chrome grows/shrinks (bookmarks bar, find bar), so its height is shared state.
    let chrome_h = Rc::new(Cell::new(chrome_height(true, false)));
    let content_rect: Rc<dyn Fn(f64, f64) -> Rect> = {
        let ch = chrome_h.clone();
        Rc::new(move |w: f64, h: f64| Rect {
            position: LogicalPosition::new(0.0, ch.get()).into(),
            size: WLogicalSize::new(w, (h - ch.get()).max(1.0)).into(),
        })
    };

    let s = size(&window);
    let p = proxy.clone();
    let chrome = WebViewBuilder::new()
        .with_bounds(Rect {
            position: LogicalPosition::new(0.0, 0.0).into(),
            size: WLogicalSize::new(s.width, chrome_h.get()).into(),
        })
        .with_html(include_str!("ui.html"))
        .with_ipc_handler(move |req| { let _ = p.send_event(UserEvent::Ipc(req.body().clone())); })
        .build_as_child(&window)
        .unwrap();

    // Cap can be lowered for testing: RUSTB_MEM_LIMIT_MB=600 cargo run --release
    let mem_limit = std::env::var("RUSTB_MEM_LIMIT_MB").ok().and_then(|v| v.parse::<u64>().ok())
        .map(|mb| mb * 1_000_000).unwrap_or(MEM_LIMIT);
    let tabs: Rc<RefCell<Vec<Tab>>> = Rc::new(RefCell::new(vec![]));
    let active = Rc::new(RefCell::new(0usize));
    let next_id = Rc::new(RefCell::new(0usize));
    let mem_now = Rc::new(RefCell::new(0u64));

    let hist: Rc<RefCell<Vec<history::Entry>>> = Rc::new(RefCell::new(history::load()));
    let hist_dirty = Rc::new(Cell::new(false));
    // Height (px) the chrome must cover while the omnibox suggestion dropdown is open (0 = closed).
    let overlay = Rc::new(Cell::new(0.0f64));

    // Builds a live WKWebView for a tab (new tab, or waking a discarded one).
    let make_view = {
        let blocker = blocker.clone();
        let blocked = blocked.clone();
        let proxy = proxy.clone();
        let content_rect = content_rect.clone();
        let hist = hist.clone();
        move |win: &tao::window::Window, id: usize, url: &str| -> WebView {
            let s = size(win);
            let (bl, b, p1, p2, p3, p4) = (blocker.clone(), blocked.clone(), proxy.clone(), proxy.clone(), proxy.clone(), proxy.clone());
            let builder = WebViewBuilder::new().with_bounds(content_rect(s.width, s.height)).with_devtools(true);
            let builder = if url == NEWTAB {
                builder.with_html(include_str!("newtab.html").replace("__BLOCKED__", &b.load(Ordering::Relaxed).to_string()))
            } else if url == HISTORY {
                builder.with_html(history::page(&hist.borrow()))
            } else { builder.with_url(url) };
            let view = builder
                .with_initialization_script(adblock_engine::COSMETIC_JS)
                .with_initialization_script(SCROLL_JS)
                .with_ipc_handler(move |req| {
                    let body = req.body();
                    if let Some(y) = body.strip_prefix("scroll:").and_then(|v| v.parse().ok()) {
                        let _ = p3.send_event(UserEvent::Scroll(id, y));
                    } else if body.starts_with("hdel:") || body == "hclear" {
                        // From the rustb://history page.
                        let _ = p3.send_event(UserEvent::Ipc(body.clone()));
                    }
                })
                .with_on_page_load_handler(move |ev, _| {
                    if matches!(ev, wry::PageLoadEvent::Finished) { let _ = p4.send_event(UserEvent::Loaded(id)); }
                })
                .with_navigation_handler(move |u| {
                    if adblock_engine::should_block(&bl.engine, &u) { b.fetch_add(1, Ordering::Relaxed); return false; }
                    if u.starts_with("http") { let _ = p1.send_event(UserEvent::Url(id, u)); }
                    true
                })
                .with_document_title_changed_handler(move |t| { let _ = p2.send_event(UserEvent::Title(id, t)); })
                .build_as_child(win)
                .unwrap();
            // Native sub-resource blocking (scripts/images/XHR) via WKContentRuleList.
            adblock_engine::attach_wk_rules(&view, &blocker);
            view
        }
    };
    let make_view = Rc::new(make_view);

    let relayout = {
        let (tabs, chrome_h, content_rect, overlay) = (tabs.clone(), chrome_h.clone(), content_rect.clone(), overlay.clone());
        move |win: &tao::window::Window, chrome: &WebView| {
            let s = size(win);
            let chrome_total = chrome_h.get().max(overlay.get());
            let _ = chrome.set_bounds(Rect {
                position: LogicalPosition::new(0.0, 0.0).into(),
                size: WLogicalSize::new(s.width, chrome_total).into(),
            });
            if overlay.get() > 0.0 { macos::bring_to_front(chrome); }
            for t in tabs.borrow().iter() {
                if let Some(v) = &t.view { let _ = v.set_bounds(content_rect(s.width, s.height)); }
            }
        }
    };
    let bm_path = std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join("Library/Application Support/rustb/bookmarks.json"));
    let bookmarks: Rc<RefCell<Vec<[String; 2]>>> = Rc::new(RefCell::new(
        bm_path.as_ref().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_else(|| [("Gmail","https://mail.google.com"),("YouTube","https://www.youtube.com"),("Outlook","https://outlook.office.com"),
                ("AWS","https://aws.amazon.com"),("Azure","https://portal.azure.com"),("Warp","https://www.warp.dev"),("Magic UI","https://magicui.design"),
                ("Shadcn","https://ui.shadcn.com"),("GitHub","https://github.com"),("LinkedIn","https://www.linkedin.com"),("X","https://x.com"),
                ("GroqCloud","https://console.groq.com"),("Cloudflare","https://dash.cloudflare.com")]
                .iter().map(|(t, u)| [t.to_string(), u.to_string()]).collect())));
    let save_bookmarks = {
        let (b, path) = (bookmarks.clone(), bm_path.clone());
        move || if let Some(p) = &path {
            if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
            let _ = std::fs::write(p, serde_json::to_string_pretty(&*b.borrow()).unwrap_or_default());
        }
    };
    let (bm_visible, find_open) = (Rc::new(Cell::new(true)), Rc::new(Cell::new(false)));
    let push_state = {
        let (tabs, active, mem_now, blocked) = (tabs.clone(), active.clone(), mem_now.clone(), blocked.clone());
        let (bookmarks, bm_visible, find_open) = (bookmarks.clone(), bm_visible.clone(), find_open.clone());
        move |chrome: &WebView| {
            let list: Vec<_> = tabs.borrow().iter().map(|t| serde_json::json!({
                "id": t.id, "url": t.url, "title": t.title, "live": t.view.is_some()
            })).collect();
            let st = serde_json::json!({"tabs": list, "active": *active.borrow(), "mem": *mem_now.borrow(), "blocked": blocked.load(Ordering::Relaxed), "bookmarks": &*bookmarks.borrow(), "bm": bm_visible.get(), "find": find_open.get()});
            let _ = chrome.evaluate_script(&format!("setState({st})"));
        }
    };

    // Shows only the active tab's view.
    let show_active = {
        let (tabs, active) = (tabs.clone(), active.clone());
        move || for t in tabs.borrow().iter() {
            if let Some(v) = &t.view { let _ = v.set_visible(t.id == *active.borrow()); }
        }
    };

    memory::spawn_monitor(proxy.clone(), |p, b| { let _ = p.send_event(UserEvent::Mem(b)); });

    let open_tab = {
        let (tabs, active, next_id, make_view) = (tabs.clone(), active.clone(), next_id.clone(), make_view.clone());
        move |win: &tao::window::Window, url: &str| {
            let id = { let mut n = next_id.borrow_mut(); *n += 1; *n };
            let view = make_view(win, id, url);
            tabs.borrow_mut().push(Tab { id, url: url.into(), title: if url == NEWTAB { "New tab".into() } else { String::new() }, zoom: 1.0, view: Some(view), scroll: 0.0, restore: false, last_active: Instant::now() });
            *active.borrow_mut() = id;
        }
    };
    let wake_tab = {
        let (tabs, make_view) = (tabs.clone(), make_view.clone());
        move |win: &tao::window::Window, id: usize| {
            let mut ts = tabs.borrow_mut();
            if let Some(t) = ts.iter_mut().find(|t| t.id == id) {
                if t.view.is_none() {
                    let v = make_view(win, id, &t.url);
                    if t.zoom != 1.0 { let _ = v.zoom(t.zoom); }
                    t.view = Some(v);
                    t.restore = t.scroll > 0.0;
                }
            }
        }
    };

    open_tab(&window, NEWTAB);
    let closed: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(vec![]));
    let native_menu = menu::build();
    // Test hook: RUSTB_TEST_TABS=15 opens extra heavy-ish tabs; RUSTB_DEBUG=1 logs memory + live tabs.
    let test_sites = ["https://en.wikipedia.org/wiki/Rust_(programming_language)", "https://www.bbc.com", "https://news.ycombinator.com",
        "https://www.nytimes.com", "https://www.cnn.com", "https://www.theverge.com", "https://www.reddit.com", "https://github.com",
        "https://www.apple.com", "https://www.amazon.com", "https://www.espn.com", "https://www.theguardian.com", "https://www.imdb.com", "https://stackoverflow.com"];
    for i in 0..std::env::var("RUSTB_TEST_TABS").ok().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0).min(14) {
        open_tab(&window, test_sites[i]);
    }
    let debug = std::env::var_os("RUSTB_DEBUG").is_some();

    {
        // Menu clicks / shortcuts come back as the same IPC command strings the chrome UI sends.
        let p = proxy.clone();
        muda::MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e: muda::MenuEvent| { let _ = p.send_event(UserEvent::Ipc(e.id.0.clone())); })));
    }

    event_loop.run(move |event, _, flow| {
        *flow = ControlFlow::Wait;
        match event {
            Event::NewEvents(StartCause::Init) => {
                native_menu.0.init_for_nsapp();
                native_menu.1.set_as_windows_menu_for_nsapp();
            }
            Event::WindowEvent { event: WindowEvent::CloseRequested, .. } => *flow = ControlFlow::Exit,
            Event::WindowEvent { event: WindowEvent::Resized(_), .. } => relayout(&window, &chrome),
            Event::UserEvent(ev) => {
                match ev {
                    UserEvent::Title(id, t) => if let Some(x) = tabs.borrow_mut().iter_mut().find(|x| x.id == id) { x.title = t },
                    UserEvent::Url(id, u) => if let Some(x) = tabs.borrow_mut().iter_mut().find(|x| x.id == id) { if x.url != u { x.title.clear(); } x.url = u },
                    UserEvent::Scroll(id, y) => if let Some(x) = tabs.borrow_mut().iter_mut().find(|x| x.id == id) { x.scroll = y },
                    UserEvent::Loaded(id) => if let Some(x) = tabs.borrow_mut().iter_mut().find(|x| x.id == id) {
                        if x.url.starts_with("http") && !x.restore { history::record(&mut hist.borrow_mut(), &x.url, &x.title); hist_dirty.set(true); }
                        if x.restore {
                            x.restore = false;
                            if let Some(v) = &x.view { let _ = v.evaluate_script(&format!("scrollTo(0,{})", x.scroll)); }
                        }
                    },
                    UserEvent::Mem(b) => {
                        *mem_now.borrow_mut() = b;
                        if debug { eprintln!("mem={:.0}MB live_tabs={}/{}", b as f64 / 1e6, tabs.borrow().iter().filter(|t| t.view.is_some()).count(), tabs.borrow().len()); }
                        if hist_dirty.replace(false) { history::save(&hist.borrow()); }
                        let now_blocked = blocked.load(Ordering::Relaxed);
                        if now_blocked != saved_blocked {
                            saved_blocked = now_blocked;
                            if let Some(p) = &stats_path { if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); } let _ = std::fs::write(p, now_blocked.to_string()); }
                        }
                        let a = *active.borrow();
                        let mut ts = tabs.borrow_mut();
                        if let Some(t) = ts.iter_mut().find(|t| t.id == a) { t.last_active = Instant::now(); }
                        if b > mem_limit {
                            // THE RULE: over the cap -> put every tab except the current one to sleep.
                            for t in ts.iter_mut().filter(|t| t.id != a && t.view.is_some()) {
                                if let Some(v) = t.view.take() { adblock_engine::discard(v); }
                            }
                        } else if b as f64 > mem_limit as f64 * SOFT_RATIO {
                            // Gentler step: sleep only the least-recently-used live background tab.
                            if let Some(t) = ts.iter_mut().filter(|t| t.id != a && t.view.is_some()).min_by_key(|t| t.last_active) {
                                if let Some(v) = t.view.take() { adblock_engine::discard(v); }
                            }
                        }
                    }
                    UserEvent::Ipc(m) => {
                        let (cmd, arg) = m.split_once(':').unwrap_or((m.as_str(), ""));
                        let cur = *active.borrow();
                        if let Some(t) = tabs.borrow_mut().iter_mut().find(|t| t.id == cur) { t.last_active = Instant::now(); }
                        let ids = |ts: &Vec<Tab>| ts.iter().map(|t| t.id).collect::<Vec<_>>();
                        match cmd {
                            "new" => {
                                open_tab(&window, NEWTAB);
                                let _ = chrome.focus();
                                let _ = chrome.evaluate_script("focusUrl()");
                            }
                            "switch" => if let Ok(id) = arg.parse() { *active.borrow_mut() = id; wake_tab(&window, id); },
                            "next" | "prev" | "tabn" => {
                                let v = ids(&tabs.borrow());
                                let pos = v.iter().position(|i| *i == cur).unwrap_or(0);
                                let target = match cmd {
                                    "next" => v.get((pos + 1) % v.len()).copied(),
                                    "prev" => v.get((pos + v.len() - 1) % v.len()).copied(),
                                    _ => arg.parse::<usize>().ok().and_then(|n| if n == 9 { v.last().copied() } else { v.get(n.wrapping_sub(1)).copied() }),
                                };
                                if let Some(id) = target { *active.borrow_mut() = id; wake_tab(&window, id); }
                            }
                            "close" | "closecur" => {
                                let id = if cmd == "closecur" { cur } else { arg.parse::<usize>().unwrap_or(0) };
                                let idx = tabs.borrow().iter().position(|t| t.id == id);
                                if let Some(i) = idx {
                                    let mut t = tabs.borrow_mut().remove(i);
                                    if t.url != NEWTAB { closed.borrow_mut().push(t.url.clone()); }
                                    // Fully tear down so the tab's WebContent process exits.
                                    if let Some(v) = t.view.take() { adblock_engine::discard(v); }
                                    if tabs.borrow().is_empty() { open_tab(&window, NEWTAB); }
                                    else if id == cur {
                                        let nid = { let ts = tabs.borrow(); ts[i.min(ts.len() - 1)].id };
                                        *active.borrow_mut() = nid; wake_tab(&window, nid);
                                    }
                                }
                            }
                            "reopen" => if let Some(u) = closed.borrow_mut().pop() { open_tab(&window, &u); },
                            "focus" => { let _ = chrome.focus(); let _ = chrome.evaluate_script("focusUrl()"); }
                            "nav" | "home" => {
                                let url = if cmd == "home" { NEWTAB.to_string() } else { normalize(arg) };
                                if let Some(t) = tabs.borrow_mut().iter_mut().find(|t| t.id == cur) {
                                    t.url = url.clone();
                                    if url == NEWTAB {
                                        // The new-tab page is inline HTML, so rebuild the view to show it.
                                        if let Some(v) = t.view.take() { adblock_engine::discard(v); }
                                        t.title = "New tab".into();
                                        t.view = Some(make_view(&window, cur, NEWTAB));
                                    } else if let Some(v) = &t.view { let _ = v.load_url(&url); let _ = v.focus(); }
                                }
                            }
                            "back" | "forward" | "reload" => {
                                let js = match cmd { "back" => "history.back()", "forward" => "history.forward()", _ => "location.reload()" };
                                if let Some(t) = tabs.borrow().iter().find(|t| t.id == cur) {
                                    if t.url != NEWTAB { if let Some(v) = &t.view { let _ = v.evaluate_script(js); } }
                                }
                            }
                            "hardreload" => if let Some(t) = tabs.borrow().iter().find(|t| t.id == cur) {
                                if t.url != NEWTAB { if let Some(v) = &t.view { let _ = v.load_url(&t.url); } }
                            },
                            "zoom" => if let Some(t) = tabs.borrow_mut().iter_mut().find(|t| t.id == cur) {
                                t.zoom = match arg { "in" => (t.zoom + 0.1).min(5.0), "out" => (t.zoom - 0.1).max(0.3), _ => 1.0 };
                                if let Some(v) = &t.view { let _ = v.zoom(t.zoom); }
                            },
                            "devtools" => if let Some(t) = tabs.borrow().iter().find(|t| t.id == cur) {
                                if let Some(v) = &t.view { v.open_devtools(); }
                            },
                            "find" | "findclose" | "togglebm" => {
                                if cmd == "togglebm" { bm_visible.set(!bm_visible.get()); } else { find_open.set(cmd == "find"); }
                                chrome_h.set(chrome_height(bm_visible.get(), find_open.get()));
                                relayout(&window, &chrome);
                                let _ = chrome.focus();
                                if cmd == "find" { let _ = chrome.evaluate_script("openFind()"); }
                                if cmd == "findclose" {
                                    if let Some(v) = tabs.borrow().iter().find(|t| t.id == cur).and_then(|t| t.view.as_ref()) {
                                        let _ = v.evaluate_script("getSelection().removeAllRanges()");
                                        let _ = v.focus();
                                    }
                                }
                            }
                            // Incremental search / next / previous match via the page's own find.
                            "findnext" | "findprev" => { let _ = chrome.evaluate_script(if cmd == "findnext" { "findStep(false)" } else { "findStep(true)" }); }
                            "findq" | "findn" => {
                                let (q, back) = if cmd == "findq" { (arg.to_string(), false) } else { let (q, d) = arg.rsplit_once('\u{1}').unwrap_or((arg, "f")); (q.to_string(), d == "b") };
                                if let Some(v) = tabs.borrow().iter().find(|t| t.id == cur).and_then(|t| t.view.as_ref()) {
                                    if q.is_empty() { let _ = v.evaluate_script("getSelection().removeAllRanges()"); }
                                    else { let _ = v.evaluate_script(&format!("window.find({},false,{},true,false,false,false)", serde_json::to_string(&q).unwrap_or_default(), back)); }
                                }
                            }
                            "bookmark" => {
                                let cur_page = tabs.borrow().iter().find(|t| t.id == cur).map(|t| (t.title.clone(), t.url.clone()));
                                if let Some((title, url)) = cur_page.filter(|(_, u)| u.starts_with("http")) {
                                    let mut b = bookmarks.borrow_mut();
                                    if let Some(i) = b.iter().position(|x| x[1] == url) { b.remove(i); } // toggle
                                    else { b.push([if title.is_empty() { url.clone() } else { title }, url]); }
                                    drop(b);
                                    save_bookmarks();
                                }
                            }
                            "bmdel" => { bookmarks.borrow_mut().retain(|x| x[1] != arg); save_bookmarks(); }
                            "open" => {
                                if let Some(t) = tabs.borrow_mut().iter_mut().find(|t| t.id == cur) {
                                    t.url = arg.to_string();
                                    if let Some(v) = &t.view { let _ = v.load_url(arg); let _ = v.focus(); }
                                }
                            }
                            "history" => {
                                let existing = tabs.borrow().iter().find(|t| t.url == HISTORY).map(|t| t.id);
                                match existing {
                                    Some(id) => { *active.borrow_mut() = id; wake_tab(&window, id); }
                                    None => open_tab(&window, HISTORY),
                                }
                            }
                            "suggest" => {
                                let rows = history::suggest(&hist.borrow(), &bookmarks.borrow(), arg);
                                let _ = chrome.evaluate_script(&format!("showSuggest({})", serde_json::to_string(&rows).unwrap_or_default()));
                            }
                            // Dropdown opened/closed: grow the chrome webview over the page (0 = closed).
                            "sugh" => {
                                overlay.set(arg.parse().unwrap_or(0.0));
                                relayout(&window, &chrome);
                            }
                            "hdel" => { hist.borrow_mut().retain(|e| e.url != arg); history::save(&hist.borrow()); }
                            "hclear" => { hist.borrow_mut().clear(); history::save(&hist.borrow()); }
                            "drag" => { let _ = window.drag_window(); }
                            "zoomwin" => window.set_maximized(!window.is_maximized()),
                            _ => {} // bookmark etc.: not implemented yet
                        }
                        show_active();
                    }
                }
                push_state(&chrome);
            }
            _ => {}
        }
    });
}
