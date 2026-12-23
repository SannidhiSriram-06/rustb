# rustb

A macOS-only, memory-capped browser written in Rust. It uses the system WKWebView (via `tao` + `wry`) with a Brave-style UI.

- **Memory cap:** keeps the whole browser under 1.5 GB. Above 80% of the cap it sleeps least-recently-used tabs; above the cap it sleeps every tab except the current one.
- **Ad blocking:** Brave's `adblock` crate (uBlock Origin / EasyList syntax), compiled into WebKit's native content blocker. Drop extra `*.txt` filter lists in `~/Library/Application Support/rustb/filters/`.
- **Features:** tabs, bookmarks bar, find in page, history with omnibox suggestions, native macOS keyboard shortcuts.

## Run

```sh
cargo run --release
```

Test hooks: `RUSTB_TEST_TABS=14` (open 15 tabs), `RUSTB_MEM_LIMIT_MB=800` (lower the cap), `RUSTB_DEBUG=1` (log memory).

Status: early prototype.
