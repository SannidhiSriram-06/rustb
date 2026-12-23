//! Native macOS menu bar. Its accelerators work no matter which webview has focus.
//! Every item id is an IPC command string handled in `main.rs`.
use muda::{
    Menu, MenuItem, PredefinedMenuItem, Submenu,
    accelerator::{Accelerator, Code, Modifiers},
};

fn item(id: &str, text: &str, mods: Option<Modifiers>, key: Option<Code>) -> MenuItem {
    MenuItem::with_id(id, text, true, key.map(|k| Accelerator::new(mods.unwrap_or(Modifiers::empty()), k)))
}

const CMD: Modifiers = Modifiers::META;

pub fn build() -> (Menu, Submenu) {
    let menu = Menu::new();

    let app = Submenu::with_items("rustb", true, &[
        &PredefinedMenuItem::about(None, None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::services(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::hide(None),
        &PredefinedMenuItem::hide_others(None),
        &PredefinedMenuItem::show_all(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::quit(None),
    ]).unwrap();

    let file = Submenu::with_items("File", true, &[
        &item("new", "New Tab", Some(CMD), Some(Code::KeyT)),
        &item("reopen", "Reopen Closed Tab", Some(CMD | Modifiers::SHIFT), Some(Code::KeyT)),
        &item("focus", "Open Location…", Some(CMD), Some(Code::KeyL)),
        &PredefinedMenuItem::separator(),
        &item("closecur", "Close Tab", Some(CMD), Some(Code::KeyW)),
    ]).unwrap();

    let edit = Submenu::with_items("Edit", true, &[
        &PredefinedMenuItem::undo(None),
        &PredefinedMenuItem::redo(None),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::cut(None),
        &PredefinedMenuItem::copy(None),
        &PredefinedMenuItem::paste(None),
        &PredefinedMenuItem::select_all(None),
        &PredefinedMenuItem::separator(),
        &item("find", "Find…", Some(CMD), Some(Code::KeyF)),
        &item("findnext", "Find Next", Some(CMD), Some(Code::KeyG)),
        &item("findprev", "Find Previous", Some(CMD | Modifiers::SHIFT), Some(Code::KeyG)),
    ]).unwrap();

    let view = Submenu::with_items("View", true, &[
        &item("reload", "Reload This Page", Some(CMD), Some(Code::KeyR)),
        &item("hardreload", "Hard Reload", Some(CMD | Modifiers::SHIFT), Some(Code::KeyR)),
        &PredefinedMenuItem::separator(),
        &item("zoom:reset", "Actual Size", Some(CMD), Some(Code::Digit0)),
        &item("zoom:in", "Zoom In", Some(CMD), Some(Code::Equal)),
        &item("zoom:out", "Zoom Out", Some(CMD), Some(Code::Minus)),
        &PredefinedMenuItem::separator(),
        &PredefinedMenuItem::fullscreen(None),
    ]).unwrap();

    let history = Submenu::with_items("History", true, &[
        &item("history", "Show Full History", Some(CMD), Some(Code::KeyY)),
        &PredefinedMenuItem::separator(),
        &item("home", "Home", Some(CMD | Modifiers::SHIFT), Some(Code::KeyH)),
        &item("back", "Back", Some(CMD), Some(Code::BracketLeft)),
        &item("forward", "Forward", Some(CMD), Some(Code::BracketRight)),
    ]).unwrap();

    let bookmarks = Submenu::with_items("Bookmarks", true, &[
        &item("bookmark", "Bookmark This Tab (toggle)", Some(CMD), Some(Code::KeyD)),
        &item("togglebm", "Show/Hide Bookmarks Bar", Some(CMD | Modifiers::SHIFT), Some(Code::KeyB)),
    ]).unwrap();

    let digits = [Code::Digit1, Code::Digit2, Code::Digit3, Code::Digit4, Code::Digit5, Code::Digit6, Code::Digit7, Code::Digit8, Code::Digit9];
    let window = Submenu::with_items("Window", true, &[
        &PredefinedMenuItem::minimize(None),
        &PredefinedMenuItem::maximize(None),
        &PredefinedMenuItem::separator(),
        &item("next", "Select Next Tab", Some(Modifiers::CONTROL), Some(Code::Tab)),
        &item("prev", "Select Previous Tab", Some(Modifiers::CONTROL | Modifiers::SHIFT), Some(Code::Tab)),
        &item("next", "Select Next Tab", Some(CMD | Modifiers::ALT), Some(Code::ArrowRight)),
        &item("prev", "Select Previous Tab", Some(CMD | Modifiers::ALT), Some(Code::ArrowLeft)),
    ]).unwrap();
    for (i, d) in digits.iter().enumerate() {
        let label = if i == 8 { "Last Tab".to_string() } else { format!("Select Tab {}", i + 1) };
        window.append(&item(&format!("tabn:{}", i + 1), &label, Some(CMD), Some(*d))).unwrap();
    }

    let dev = Submenu::with_items("Developer", true, &[
        &item("devtools", "Developer Tools", Some(CMD | Modifiers::ALT), Some(Code::KeyI)),
    ]).unwrap();

    menu.append_items(&[&app, &file, &edit, &view, &history, &bookmarks, &window, &dev]).unwrap();
    (menu, window)
}
