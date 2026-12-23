//! Browsing history: storage, omnibox suggestions and the rustb://history page.
use serde::{Deserialize, Serialize};
use std::{path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

const MAX_ENTRIES: usize = 10_000;

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub url: String,
    pub title: String,
    /// Unix seconds of the last visit.
    pub ts: u64,
    pub visits: u32,
}

pub fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

pub fn path() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support/rustb/history.json"))
}

pub fn load() -> Vec<Entry> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

pub fn save(h: &[Entry]) {
    if let Some(p) = path() {
        if let Some(d) = p.parent() { let _ = std::fs::create_dir_all(d); }
        let _ = std::fs::write(p, serde_json::to_string(h).unwrap_or_default());
    }
}

/// Records (or bumps) a visit.
pub fn record(h: &mut Vec<Entry>, url: &str, title: &str) {
    if !url.starts_with("http") { return; }
    if let Some(e) = h.iter_mut().find(|e| e.url == url) {
        e.visits += 1; e.ts = now();
        if !title.is_empty() { e.title = title.to_string(); }
    } else {
        h.push(Entry { url: url.into(), title: title.into(), ts: now(), visits: 1 });
        if h.len() > MAX_ENTRIES {
            h.sort_by_key(|e| std::cmp::Reverse(e.ts));
            h.truncate(MAX_ENTRIES);
        }
    }
}

fn bare(u: &str) -> &str {
    u.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.")
}

/// Ranked omnibox suggestions from bookmarks + history: `[title, url, kind]`, kind "b" or "h".
pub fn suggest(h: &[Entry], bookmarks: &[[String; 2]], q: &str) -> Vec<[String; 3]> {
    let q = q.trim().to_lowercase();
    if q.is_empty() { return vec![]; }
    let now = now() as f64;
    let mut scored: Vec<(f64, [String; 3])> = vec![];
    let mut consider = |title: &str, url: &str, kind: &str, base: f64| {
        let (t, b) = (title.to_lowercase(), bare(url).to_lowercase());
        let m = if b.starts_with(&q) { 3.0 } else if b.contains(&q) { 2.0 } else if t.contains(&q) { 1.0 } else { return };
        scored.push((m * 10.0 + base, [title.into(), url.into(), kind.into()]));
    };
    for b in bookmarks { consider(&b[0], &b[1], "b", 5.0); }
    for e in h {
        let age_days = ((now - e.ts as f64) / 86400.0).max(0.0);
        consider(&e.title, &e.url, "h", (e.visits as f64).ln_1p() * 2.0 + 3.0 / (1.0 + age_days));
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let mut seen = std::collections::HashSet::new();
    scored.into_iter().filter(|(_, r)| seen.insert(r[1].clone())).take(6).map(|(_, r)| r).collect()
}

pub fn page(h: &[Entry]) -> String {
    let mut recent: Vec<&Entry> = h.iter().collect();
    recent.sort_by_key(|e| std::cmp::Reverse(e.ts));
    recent.truncate(1500);
    let data = serde_json::to_string(&recent).unwrap_or_else(|_| "[]".into()).replace("</", "<\\/");
    include_str!("history.html").replace("__DATA__", &data)
}
