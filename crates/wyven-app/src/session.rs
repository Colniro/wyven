//! Open files per project: which tabs were open, where the cursor and the scroll position were,
//! and the split. Kept in `%APPDATA%\Wyven\sessions.json` and brought back when the project
//! opens again. Files without a name are not kept: closing the window asks about them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// The most projects remembered; the oldest drop out.
const MAX_PROJECTS: usize = 30;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tab {
    pub path: PathBuf,
    /// Cursor (char offset) and the other end of the selection.
    pub cursor: usize,
    #[serde(default)]
    pub anchor: usize,
    #[serde(default)]
    pub scroll: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Half {
    pub tabs: Vec<Tab>,
    pub active: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Split {
    /// Side by side (true) or stacked.
    pub vertical: bool,
    /// The right or lower half.
    pub second: Half,
    /// The keyboard focus was in the first (left or upper) half.
    pub focus_first: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// The left or upper half (the whole editor without a split).
    pub first: Half,
    #[serde(default)]
    pub split: Option<Split>,
    /// Order of saving, to forget the oldest projects first.
    #[serde(default)]
    pub stamp: u64,
}

impl Session {
    pub fn is_empty(&self) -> bool {
        self.first.tabs.is_empty() && self.split.as_ref().is_none_or(|s| s.second.tabs.is_empty())
    }
}

fn store_path() -> Option<PathBuf> {
    crate::config::config_dir().map(|d| d.join("sessions.json"))
}

fn key(project: &Path) -> String {
    project.to_string_lossy().to_lowercase()
}

fn read_store(path: &Path) -> BTreeMap<String, Session> {
    std::fs::read_to_string(path).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// The saved session of a project (folder or workspace file), files that are gone left out.
pub fn load(project: &Path) -> Option<Session> {
    load_from(&store_path()?, project)
}

fn load_from(store: &Path, project: &Path) -> Option<Session> {
    let mut s = read_store(store).remove(&key(project))?;
    let keep = |h: &mut Half| {
        let active = h.tabs.get(h.active).map(|t| t.path.clone());
        h.tabs.retain(|t| t.path.is_file());
        h.active = active.and_then(|a| h.tabs.iter().position(|t| t.path == a)).unwrap_or(0);
    };
    keep(&mut s.first);
    if let Some(sp) = &mut s.split {
        keep(&mut sp.second);
    }
    if s.split.as_ref().is_some_and(|sp| sp.second.tabs.is_empty()) {
        s.split = None;
    }
    (!s.is_empty()).then_some(s)
}

/// Saves the session of `project` (an empty one forgets the project).
pub fn save(project: &Path, session: &Session) {
    let Some(path) = store_path() else { return };
    save_to(&path, project, session);
}

fn save_to(path: &Path, project: &Path, session: &Session) {
    let mut store = read_store(path);
    if session.is_empty() {
        store.remove(&key(project));
    } else {
        let stamp = store.values().map(|s| s.stamp).max().unwrap_or(0) + 1;
        store.insert(key(project), Session { stamp, ..session.clone() });
    }
    while store.len() > MAX_PROJECTS {
        let Some(oldest) = store.iter().min_by_key(|(_, s)| s.stamp).map(|(k, _)| k.clone()) else { break };
        store.remove(&oldest);
    }
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Written to a temporary file first, so a crash never leaves half a file.
    let tmp = path.with_extension("json.tmp");
    match serde_json::to_string_pretty(&store) {
        Ok(text) => {
            if let Err(e) = std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)) {
                log::warn!("sessions.json: {e}");
            }
        }
        Err(e) => log::warn!("sessions.json: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_round_trip_and_skip_missing_files() {
        let dir = std::env::temp_dir().join(format!("wyven-session-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("a.rs"), dir.join("b.rs"));
        std::fs::write(&a, "fn main() {}\n").unwrap();
        std::fs::write(&b, "").unwrap();
        let store = dir.join("sessions.json");
        let tab = |p: &Path, cursor| Tab { path: p.to_path_buf(), cursor, anchor: cursor, scroll: 3 };
        let session = Session {
            first: Half { tabs: vec![tab(&a, 5), tab(&dir.join("gone.rs"), 0), tab(&b, 0)], active: 2 },
            split: Some(Split { vertical: true, second: Half { tabs: vec![tab(&dir.join("gone.rs"), 0)], active: 0 }, focus_first: false }),
            stamp: 0,
        };
        save_to(&store, &dir, &session);
        let back = load_from(&store, &dir).unwrap();
        assert_eq!(back.first.tabs, vec![tab(&a, 5), tab(&b, 0)]);
        assert_eq!(back.first.active, 1, "the active file stays active");
        assert!(back.split.is_none(), "a half with only missing files is dropped");

        save_to(&store, &dir, &Session::default());
        assert!(load_from(&store, &dir).is_none(), "an empty session forgets the project");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
