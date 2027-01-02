//! Finding a Videolibarr server on the local network (like Jellyfin's UDP discovery).
//!
//! 1. Broadcasts `Who is VideolibarrServer?` on UDP port 7360 and collects JSON answers:
//!    `{"Address":"http://192.168.1.20:8092","Id":"...","Name":"Videolibarr"}`.
//! 2. In parallel, probes the signed-in Jellyfin server's host on standard Videolibarr ports
//!    (`:8092` and `:8082`) via public `GET /api/health` so Docker bridge setups (where UDP
//!    broadcasts do not cross container NAT) are also discovered automatically.

use super::config::{self, OnlineConfig};
use super::models::OnlineSource;
use super::progress;
use serde::Deserialize;
use serde_json::Value;
use std::net::UdpSocket;
use std::time::{Duration, Instant};

pub const PORT: u16 = 7360;
pub const QUESTION: &[u8] = b"Who is VideolibarrServer?";

/// One Videolibarr server that answered discovery.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Found {
    pub address: String,
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// Parse one UDP answer datagram. Anything that isn't a server's answer is `None`.
pub fn parse(datagram: &[u8]) -> Option<Found> {
    let mut f: Found = serde_json::from_slice(datagram).ok()?;
    f.address = f.address.trim().trim_end_matches('/').to_owned();
    f.id = f.id.trim().to_owned();
    f.name = f.name.trim().to_owned();
    if f.name.is_empty() {
        f.name = "Videolibarr".to_owned();
    }
    (!f.address.is_empty() && !f.id.is_empty()).then_some(f)
}

/// UDP broadcast discovery on port 7360 (same pattern as `plx_jellyfin::jellyfin::discovery`).
pub fn discover_udp(wait: Duration) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    let Ok(sock) = UdpSocket::bind(("0.0.0.0", 0)) else {
        return found;
    };
    if sock.set_broadcast(true).is_err() {
        return found;
    }
    let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
    let start = Instant::now();
    let mut next_ask = start;
    let mut buf = [0u8; 2048];
    while start.elapsed() < wait {
        if Instant::now() >= next_ask {
            let _ = sock.send_to(QUESTION, ("255.255.255.255", PORT));
            next_ask += Duration::from_millis(700);
        }
        if let Ok((n, _)) = sock.recv_from(&mut buf) {
            if let Some(f) = parse(&buf[..n]) {
                if !found
                    .iter()
                    .any(|g| g.id == f.id || g.address.eq_ignore_ascii_case(&f.address))
                {
                    found.push(f);
                }
            }
        }
    }
    found
}

/// Verify a candidate base URL via public `GET /api/health` (requires `ok: true` + `catalog_configured`).
pub fn probe_http(base_url: &str) -> Option<Found> {
    let base = base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return None;
    }
    let url = format!("{base}/api/health");
    let headers = vec!["Accept: application/json".to_owned()];
    let reply = plx_net::net::request(
        &url,
        &headers,
        "GET",
        None,
        plx_net::net::API,
        false,
        None,
        None,
    )?;
    if !(200..300).contains(&reply.status) {
        return None;
    }
    let v: Value = serde_json::from_slice(&reply.body).ok()?;
    let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
    // `catalog_configured` is a Videolibarr-specific field in `/api/health`, preventing false positives.
    if !ok || v.get("catalog_configured").is_none() {
        return None;
    }
    let name = v
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Videolibarr")
        .to_owned();
    Some(Found {
        address: base.to_owned(),
        id: format!("http:{base}"),
        name,
    })
}

/// Discover Videolibarr servers via UDP broadcast + HTTP probe on the Jellyfin host (`:8092`, `:8082`).
pub fn discover(wait: Duration) -> Vec<Found> {
    let jf_host = plx_plex::plex::session::peek().server.address.trim().to_owned();
    let (udp_found, http_found) = std::thread::scope(|s| {
        let h_udp = plx_base::task::beside(s, "vl-udp-disc", move || discover_udp(wait));
        let h_http = plx_base::task::beside(s, "vl-http-disc", move || {
            let mut out = Vec::new();
            if !jf_host.is_empty() {
                for port in [8092u16, 8082u16] {
                    let candidate = format!("http://{jf_host}:{port}");
                    if let Some(f) = probe_http(&candidate) {
                        out.push(f);
                        break;
                    }
                }
            }
            out
        });
        (h_udp.finish(), h_http.finish())
    });

    let mut all = udp_found;
    for f in http_found {
        if !all
            .iter()
            .any(|g| g.address.eq_ignore_ascii_case(&f.address))
        {
            all.push(f);
        }
    }
    all
}

/// Non-blocking boot-time auto-discovery: if Videolibarr is not yet configured, look for a
/// server on the LAN and persist its URL automatically.
pub fn spawn_boot_autodiscover() {
    if config::is_configured() {
        return;
    }
    let _ = plx_base::task::spawn_small("vl-autodiscover", || {
        // Brief delay so Jellyfin session / network interface is settled.
        std::thread::sleep(Duration::from_millis(400));
        if config::is_configured() {
            return;
        }
        let found = discover(Duration::from_secs(2));
        if let Some(first) = found.into_iter().next() {
            if config::is_configured() {
                return;
            }
            plx_base::eventlog::log(&format!(
                "videolibarr: auto-discovered {} at {}",
                first.name, first.address
            ));
            let cfg = OnlineConfig {
                url: first.address,
                api_key: String::new(),
                default_source: OnlineSource::Tmdb,
            };
            if config::save(cfg).is_ok() {
                progress::spawn_refresh_from_server();
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_udp_answer_and_ignores_noise() {
        let f = parse(
            br#"{"Address":"http://192.168.1.20:8092/","Id":"vl-1","Name":"Home Videolibarr","Version":"1.0"}"#,
        )
        .unwrap();
        assert_eq!(f.address, "http://192.168.1.20:8092");
        assert_eq!(f.id, "vl-1");
        assert_eq!(f.name, "Home Videolibarr");
        assert_eq!(parse(QUESTION), None);
        assert_eq!(parse(br#"{"Address":"","Id":"vl-1","Name":"x"}"#), None);
    }
}
