//! The events the app sends the page, and the page's ears for them (ui/backend.js).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// Every `.rs` file under `dir`.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("the app's sources") {
        let path = entry.expect("a source").path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// The names in `text` that follow `before` (spaces and line ends allowed between) in
/// `quote`s: `emit("room"`, `listen('join-link'`.
fn names_after(text: &str, before: &str, quote: char, out: &mut BTreeSet<String>) {
    for (at, _) in text.match_indices(before) {
        let rest = text[at + before.len()..].trim_start();
        let Some(rest) = rest.strip_prefix(quote) else {
            continue;
        };
        // (an event's name: lower case and dashes; anything else is no call, as in this
        // file's own words)
        if let Some(name) = rest.find(quote).map(|end| &rest[..end]) {
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-') {
                out.insert(name.to_string());
            }
        }
    }
}

/// What the app sends the page (`emit("…"`), and what the Tauri side of ui/backend.js
/// hears: the list it hears all the time (`APP_EVENTS`) and its own `listen('…'`s.
fn sent_and_heard() -> (BTreeSet<String>, BTreeSet<String>) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    sources(&root.join("src"), &mut files);
    let mut sent = BTreeSet::new();
    for f in files.iter().filter(|f| !f.ends_with("page_events.rs")) {
        let text = std::fs::read_to_string(f).expect("a source");
        names_after(&text, "emit(", '"', &mut sent);
    }
    let js = std::fs::read_to_string(root.join("../ui/backend.js")).expect("ui/backend.js");
    // (the Tauri side only: the preview's stand-in makes up events of its own)
    let tauri = js
        .split("class TauriBackend")
        .nth(1)
        .and_then(|t| t.split("class MockBackend").next())
        .expect("the Tauri backend");
    let list = js
        .split("const APP_EVENTS = [")
        .nth(1)
        .and_then(|t| t.split(']').next())
        .expect("APP_EVENTS");
    let mut heard = BTreeSet::new();
    for name in list.split(',') {
        let name = name.trim().trim_matches('\'');
        if !name.is_empty() {
            heard.insert(name.to_string());
        }
    }
    names_after(tauri, "listen(", '\'', &mut heard);
    (sent, heard)
}

/// Every event the app sends is heard by the page. 'close-wait' was not (0.12.6): the app
/// kept the window closed in a recording open and waited for the page, which never heard
/// of it, and the recording and our sound to the room went on.
#[test]
fn every_event_the_app_sends_is_heard_by_the_page() {
    let (sent, heard) = sent_and_heard();
    // (the reading itself: the events we know of are found)
    for known in [
        "room",
        "stats",
        "connect-step",
        "close-wait",
        "update-progress",
    ] {
        assert!(sent.contains(known), "{known} not found as sent: {sent:?}");
    }
    let unheard: Vec<_> = sent.difference(&heard).collect();
    assert!(
        unheard.is_empty(),
        "sent by the app, heard nowhere in the page: {unheard:?}"
    );
}
