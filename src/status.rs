//! "Is this server reachable?" checks for the green/red dots.
//! Opens a TCP connection to each saved server's RDP port and closes it right away (no RDP, no sign-in).
//! Results are cached briefly so many open pages don't multiply the checks.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use tokio::net::TcpStream;
use tokio::task::JoinSet;

const TIMEOUT: Duration = Duration::from_millis(2500);
const CACHE_FOR: Duration = Duration::from_secs(15);

#[derive(Clone, Serialize)]
pub struct Status {
    pub reachable: bool,
    /// Round-trip time of the TCP connect, when reachable.
    pub ms: Option<u32>,
}

#[derive(Default)]
pub struct StatusCache {
    entries: HashMap<String, (Instant, Status)>,
}

async fn probe(host: String, port: u16) -> Status {
    let start = Instant::now();
    match tokio::time::timeout(TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(_s)) => Status { reachable: true, ms: Some(start.elapsed().as_millis() as u32) },
        _ => Status { reachable: false, ms: None },
    }
}

impl StatusCache {
    /// `targets`: (connection id, host, port). Returns connection id -> status.
    pub async fn check_all(
        cache: &tokio::sync::Mutex<StatusCache>,
        targets: Vec<(String, String, u16)>,
        force: bool,
    ) -> HashMap<String, Status> {
        let mut out = HashMap::new();
        let mut to_probe: HashMap<String, (String, u16)> = HashMap::new();
        {
            let c = cache.lock().await;
            for (id, host, port) in &targets {
                let key = crate::certs::key(host, *port);
                match c.entries.get(&key) {
                    Some((at, s)) if !force && at.elapsed() < CACHE_FOR => {
                        out.insert(id.clone(), s.clone());
                    }
                    _ => {
                        to_probe.insert(key, (host.clone(), *port));
                    }
                }
            }
        }

        let mut set = JoinSet::new();
        for (key, (host, port)) in to_probe {
            set.spawn(async move { (key, probe(host, port).await) });
        }
        let mut fresh = HashMap::new();
        while let Some(Ok((key, s))) = set.join_next().await {
            fresh.insert(key, s);
        }

        let mut c = cache.lock().await;
        for (key, s) in &fresh {
            c.entries.insert(key.clone(), (Instant::now(), s.clone()));
        }
        for (id, host, port) in targets {
            if let Some(s) = fresh.get(&crate::certs::key(&host, port)) {
                out.insert(id, s.clone());
            }
        }
        out
    }
}
