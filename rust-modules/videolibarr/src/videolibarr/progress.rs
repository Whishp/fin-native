//! Persistent Continue Watching / playback progress for Videolibarr online streams.
//!
//! Stores a fast local JSON mirror (`online_progress.json` beside `videolibarr.json`) and
//! asynchronously syncs with `GET/PUT/DELETE /api/stream/progress` on Videolibarr.

use super::api;
use super::config;
use super::models::OnlineProgressEntry;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_NAME: &str = "online_progress.json";
static SERVER_SYNC_STARTED: AtomicBool = AtomicBool::new(false);

struct Store {
    entries: HashMap<String, OnlineProgressEntry>,
    gen: u32,
}

static PROGRESS: LazyLock<Mutex<Store>> = LazyLock::new(|| {
    Mutex::new(Store {
        entries: HashMap::new(),
        gen: 1,
    })
});

pub fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn persist_entries(entries: &HashMap<String, OnlineProgressEntry>) {
    let list: Vec<&OnlineProgressEntry> = entries.values().collect();
    let Ok(payload) = serde_json::to_vec(&list) else {
        return;
    };
    for path in config::state_candidates(FILE_NAME) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &payload)
            .and_then(|()| std::fs::rename(&tmp, &path))
            .is_ok()
        {
            break;
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

pub fn load() {
    let mut loaded: HashMap<String, OnlineProgressEntry> = HashMap::new();
    for path in config::state_candidates(FILE_NAME) {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(list) = serde_json::from_slice::<Vec<OnlineProgressEntry>>(&bytes) {
                for item in list {
                    if !item.key.is_empty() {
                        loaded.insert(item.key.clone(), item);
                    }
                }
                break;
            }
        }
    }
    {
        let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        g.entries = loaded;
        g.gen = g.gen.wrapping_add(1).max(1);
    }
    SERVER_SYNC_STARTED.store(false, Ordering::Release);
}

/// Trigger the initial server progress sync once, after `plx_net` has bound libcurl.
pub fn ensure_synced() {
    if config::is_configured() && !SERVER_SYNC_STARTED.swap(true, Ordering::AcqRel) {
        spawn_refresh_from_server();
    }
}

pub fn generation() -> u32 {
    PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).gen
}

pub fn get(progress_key: &str) -> Option<OnlineProgressEntry> {
    PROGRESS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .get(progress_key)
        .cloned()
}

pub fn active_entries() -> Vec<OnlineProgressEntry> {
    let mut items: Vec<OnlineProgressEntry> = PROGRESS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entries
        .values()
        .filter(|e| e.is_in_progress())
        .cloned()
        .collect();
    items.sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
    items
}

pub fn record(mut entry: OnlineProgressEntry) {
    if entry.key.is_empty() {
        return;
    }
    if entry.updated_at <= 0 {
        entry.updated_at = now_unix_secs();
    }
    let snapshot = {
        let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(prev) = g.entries.get(&entry.key) {
            if entry.poster.is_empty() {
                entry.poster = prev.poster.clone();
            }
            if entry.backdrop.is_empty() {
                entry.backdrop = prev.backdrop.clone();
            }
            if entry.overview.is_empty() {
                entry.overview = prev.overview.clone();
            }
            if entry.torrent_hash.is_empty() {
                entry.torrent_hash = prev.torrent_hash.clone();
            }
            if entry.file_id.is_none() {
                entry.file_id = prev.file_id;
            }
            if entry.stream_url.is_empty() {
                entry.stream_url = prev.stream_url.clone();
            }
            if entry.release_title.is_empty() {
                entry.release_title = prev.release_title.clone();
            }
            if entry.release_json.is_empty() {
                entry.release_json = prev.release_json.clone();
            }
            if entry.duration_ms <= 0 {
                entry.duration_ms = prev.duration_ms;
            }
            if entry.title.is_empty() {
                entry.title = prev.title.clone();
            }
            if entry.title_ru.is_empty() {
                entry.title_ru = prev.title_ru.clone();
            }
            if entry.year.is_none() {
                entry.year = prev.year;
            }
        }
        g.entries.insert(entry.key.clone(), entry.clone());
        g.gen = g.gen.wrapping_add(1).max(1);
        g.entries.clone()
    };
    plx_machine::present::wake_from_worker();
    let _ = plx_base::task::spawn_small("vl-prog", move || {
        persist_entries(&snapshot);
        if config::is_configured() {
            let _ = api::put_progress(&entry);
        }
    });
}

pub fn remove(progress_key: &str) -> bool {
    let key = progress_key.to_owned();
    let snapshot = {
        let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
        let removed = g.entries.remove(&key).is_some();
        if !removed {
            return false;
        }
        g.gen = g.gen.wrapping_add(1).max(1);
        g.entries.clone()
    };
    plx_machine::present::wake_from_worker();
    let _ = plx_base::task::spawn_small("vl-prog-del", move || {
        persist_entries(&snapshot);
        if config::is_configured() {
            let _ = api::delete_progress(&key);
        }
    });
    true
}

pub fn spawn_refresh_from_server() {
    let _ = plx_base::task::spawn_small("vl-prog-sync", || {
        match api::fetch_progress(true) {
            Ok(remote) => {
                let mut changed = false;
                let snapshot = {
                    let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
                    for mut item in remote {
                        if let Some(prev) = g.entries.get(&item.key) {
                            if item.overview.is_empty() && !prev.overview.is_empty() {
                                item.overview = prev.overview.clone();
                            }
                        }
                        let replace = g.entries.get(&item.key).is_none_or(|cur| {
                            item.updated_at > cur.updated_at
                                || (cur != &item && item.updated_at >= cur.updated_at)
                        });
                        if replace {
                            g.entries.insert(item.key.clone(), item);
                            changed = true;
                        }
                    }
                    if changed {
                        g.gen = g.gen.wrapping_add(1).max(1);
                    }
                    g.entries.clone()
                };
                if changed {
                    persist_entries(&snapshot);
                    plx_machine::present::wake_from_worker();
                }
            }
            Err(e) => {
                plx_base::eventlog::log(&format!("videolibarr: progress sync failed: {e:?}"));
            }
        }

        // Backfill missing overview for active Continue Watching items (at most 6).
        let need_overview: Vec<(String, super::models::OnlineKind, i64)> = {
            let g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
            g.entries
                .values()
                .filter(|e| e.is_in_progress() && e.overview.is_empty())
                .take(6)
                .map(|e| (e.key.clone(), e.kind, e.tmdb_id))
                .collect()
        };
        for (key, kind, tmdb_id) in need_overview {
            let Ok(det) = api::details(kind, tmdb_id) else {
                continue;
            };
            if det.card.overview.is_empty() {
                continue;
            }
            let (updated_entry, snapshot) = {
                let mut g = PROGRESS.lock().unwrap_or_else(|e| e.into_inner());
                let Some(entry) = g.entries.get_mut(&key) else {
                    continue;
                };
                entry.overview = det.card.overview;
                if entry.backdrop.is_empty() {
                    entry.backdrop = det.card.backdrop;
                }
                if entry.poster.is_empty() {
                    entry.poster = det.card.poster;
                }
                let cloned = entry.clone();
                g.gen = g.gen.wrapping_add(1).max(1);
                (cloned, g.entries.clone())
            };
            persist_entries(&snapshot);
            let _ = api::put_progress(&updated_entry);
            plx_machine::present::wake_from_worker();
        }
    });
}
