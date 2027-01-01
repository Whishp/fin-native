//! Persistent Videolibarr connection config (`videolibarr.json`), stored beside FinNative's session.
//!
//! Keeps an in-memory snapshot so frame-thread UI checks never block on disk IO.
//! Never logs `api_key`.

use super::models::OnlineSource;
use plx_net::net::origin::Origin;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;

const FILE_NAME: &str = "videolibarr.json";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineConfig {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub default_source: OnlineSource,
}

impl OnlineConfig {
    pub fn normalized_url(&self) -> String {
        self.url.trim().trim_end_matches('/').to_owned()
    }

    pub fn origin(&self) -> Option<Origin> {
        let u = self.normalized_url();
        if u.is_empty() {
            return None;
        }
        let default_port = if u.starts_with("https://") { 443 } else { 80 };
        Origin::parse_connection(&u, default_port)
    }

    pub fn is_configured(&self) -> bool {
        self.origin().is_some()
    }
}

struct LiveState {
    config: OnlineConfig,
    gen: u32,
}

static LIVE: Mutex<LiveState> = Mutex::new(LiveState {
    config: OnlineConfig {
        url: String::new(),
        api_key: String::new(),
        default_source: OnlineSource::Tmdb,
    },
    gen: 1,
});

/// Candidate paths for `videolibarr.json` beside FinNative's session file or persistent state root.
pub(crate) fn state_candidates(file_name: &str) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = plx_base::paths::session_candidates()
        .into_iter()
        .filter_map(|p| p.parent().map(PathBuf::from))
        .collect();
    let root = plx_base::paths::persistent_state_root();
    if !dirs.iter().any(|d| d == &root) {
        dirs.push(root);
    }
    let rt = plx_base::paths::runtime_dir().to_path_buf();
    if !dirs.iter().any(|d| d == &rt) {
        dirs.push(rt);
    }
    dirs.into_iter().map(|d| d.join(file_name)).collect()
}

/// Load `videolibarr.json` from the writable app state dir (once at boot, or explicitly).
pub fn load() -> OnlineConfig {
    let mut found = OnlineConfig::default();
    for path in state_candidates(FILE_NAME) {
        if let Ok(bytes) = std::fs::read(&path) {
            if let Ok(parsed) = serde_json::from_slice::<OnlineConfig>(&bytes) {
                found = parsed;
                plx_base::eventlog::log(&format!(
                    "videolibarr: loaded config (configured={}, source={:?})",
                    found.is_configured(),
                    found.default_source
                ));
                break;
            }
        }
    }
    let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
    g.config = found.clone();
    g.gen = g.gen.wrapping_add(1).max(1);
    found
}

/// Current in-memory config snapshot (fast, non-blocking).
pub fn current() -> OnlineConfig {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).config.clone()
}

/// True when Videolibarr URL is configured.
pub fn is_configured() -> bool {
    current().is_configured()
}

/// Monotonic generation bumped whenever config changes.
pub fn generation() -> u32 {
    LIVE.lock().unwrap_or_else(|e| e.into_inner()).gen
}

/// Persist `cfg` atomically (tmp + rename) and refresh the live cache.
pub fn save(mut cfg: OnlineConfig) -> Result<(), String> {
    cfg.url = cfg.normalized_url();
    cfg.api_key = cfg.api_key.trim().to_owned();
    let payload = serde_json::to_vec_pretty(&cfg).map_err(|e| format!("serialize: {e}"))?;

    let mut wrote = false;
    let mut last_err = String::new();
    for path in state_candidates(FILE_NAME) {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = path.with_extension("json.tmp");
        match write_private(&tmp, &payload).and_then(|()| std::fs::rename(&tmp, &path)) {
            Ok(()) => {
                wrote = true;
                break;
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                last_err = e.to_string();
            }
        }
    }

    {
        let mut g = LIVE.lock().unwrap_or_else(|e| e.into_inner());
        g.config = cfg;
        g.gen = g.gen.wrapping_add(1).max(1);
    }

    if wrote {
        Ok(())
    } else {
        Err(if last_err.is_empty() {
            "no writable path for videolibarr.json".into()
        } else {
            last_err
        })
    }
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// Suggest a default `videolibarr` URL on the same host as the signed-in Jellyfin server (`:8092`).
pub fn default_url_hint() -> String {
    let saved = plx_plex::plex::session::peek();
    let host = saved.server.address.trim();
    if !host.is_empty() {
        return format!("http://{host}:8092");
    }
    String::new()
}
