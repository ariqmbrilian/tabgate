//! Remembered server certificates ("known hosts"), like the Windows App's "Don't ask me again".
//! Stored per host:port in known_hosts.json. A connection is blocked until the person trusts the
//! certificate the first time, and blocked again with a warning if it ever changes.

use std::collections::HashMap;

use serde::Serialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};

#[derive(Clone, Serialize)]
pub struct Fingerprint {
    pub sha256: String,
    pub sha1: String,
}

pub fn fingerprint(der: &[u8]) -> Fingerprint {
    let fmt = |b: &[u8]| b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":");
    Fingerprint {
        sha256: fmt(&Sha256::digest(der)),
        sha1: fmt(&Sha1::digest(der)),
    }
}

#[derive(Clone, Serialize)]
pub struct Pending {
    pub dest: String,
    pub seen: Fingerprint,
    /// SHA-256 trusted before, when the certificate changed.
    pub previous: Option<String>,
}

pub struct KnownHosts {
    trusted: HashMap<String, String>, // "host:port" (lowercase) -> sha256
    pending: HashMap<String, Pending>,
}

fn path() -> std::path::PathBuf {
    crate::store::data_dir().join("known_hosts.json")
}

pub fn key(host: &str, port: u16) -> String {
    format!("{}:{port}", host.to_lowercase())
}

pub enum Check {
    Trusted,
    Unknown,
    Changed,
}

impl KnownHosts {
    pub fn load() -> Self {
        let trusted = std::fs::read(path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { trusted, pending: HashMap::new() }
    }

    /// Compares a certificate with the remembered one; remembers it as pending when it isn't trusted.
    pub fn check(&mut self, dest: &str, fp: Fingerprint) -> Check {
        match self.trusted.get(dest) {
            Some(t) if *t == fp.sha256 => Check::Trusted,
            other => {
                let previous = other.cloned();
                let changed = previous.is_some();
                self.pending.insert(dest.to_string(), Pending { dest: dest.to_string(), seen: fp, previous });
                if changed { Check::Changed } else { Check::Unknown }
            }
        }
    }

    pub fn pending(&self, dest: &str) -> Option<Pending> {
        self.pending.get(dest).cloned()
    }

    /// Trust only the exact certificate the helper itself saw for this server.
    pub fn trust(&mut self, dest: &str, sha256: &str) -> Result<(), String> {
        match self.pending.get(dest) {
            Some(p) if p.seen.sha256 == sha256 => {
                self.trusted.insert(dest.to_string(), sha256.to_string());
                self.pending.remove(dest);
                let json = serde_json::to_vec_pretty(&self.trusted).map_err(|e| e.to_string())?;
                std::fs::write(path(), json).map_err(|e| e.to_string())
            }
            _ => Err("That certificate is not the one the server presented. Connect again.".into()),
        }
    }
}
