//! Saved connections, kept as JSON (no passwords in it).
//! macOS: ~/Library/Application Support/Tabgate/connections.json

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::secrets;

fn yes() -> bool {
    true
}

fn default_port() -> u16 {
    3389
}

fn default_kind() -> String {
    "rdp".into()
}

fn default_auth() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Connection {
    #[serde(default)]
    pub id: String,
    /// "rdp", "ssh" or "vnc"
    #[serde(default = "default_kind")]
    pub kind: String,
    /// SSH sign-in: "auto" (ssh-agent, key files, then password), "password" or "key"
    #[serde(default = "default_auth")]
    pub auth: String,
    /// SSH private key file, e.g. ~/.ssh/id_ed25519 (empty = the usual ones)
    #[serde(default)]
    pub key_path: String,
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub domain: String,
    #[serde(default)]
    pub group: String,
    /// "fit" (match the browser tab) or "WIDTHxHEIGHT".
    #[serde(default)]
    pub resolution: String,
    #[serde(default = "yes")]
    pub clipboard: bool,
    #[serde(default = "yes")]
    pub auto_reconnect: bool,
    /// Set by the helper: whether a password is stored in the Keychain.
    #[serde(default)]
    pub has_password: bool,
}

pub fn data_dir() -> PathBuf {
    let base = dirs::data_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Tabgate");
    // Tabgate used to be called TabRDP: move its data (connections, paired browsers, trusted keys) over once.
    let old = base.join("TabRDP");
    if !dir.exists() && old.is_dir() {
        let _ = std::fs::rename(&old, &dir);
    }
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub struct Store {
    path: PathBuf,
    items: Vec<Connection>,
}

impl Store {
    pub fn load() -> Result<Self, String> {
        let path = data_dir().join("connections.json");
        let items = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| format!("{}: {e}", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Self { path, items })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn list(&self) -> Vec<Connection> {
        let mut v = self.items.clone();
        v.sort_by(|a, b| {
            (a.group.to_lowercase(), a.name.to_lowercase()).cmp(&(b.group.to_lowercase(), b.name.to_lowercase()))
        });
        v
    }

    /// Only saved RDP connections may be reached through the RDP proxy.
    pub fn has_dest(&self, host: &str, port: u16) -> bool {
        self.items
            .iter()
            .any(|c| c.kind == "rdp" && c.port == port && c.host.eq_ignore_ascii_case(host))
    }

    pub fn set_has_password(&mut self, id: &str, value: bool) -> Result<(), String> {
        if let Some(c) = self.items.iter_mut().find(|c| c.id == id) {
            c.has_password = value;
        }
        self.flush()
    }

    pub fn get(&self, id: &str) -> Option<&Connection> {
        self.items.iter().find(|c| c.id == id)
    }

    pub fn save(
        &mut self,
        mut conn: Connection,
        password: Option<String>,
        save_password: bool,
    ) -> Result<Connection, String> {
        conn.name = conn.name.trim().to_string();
        conn.host = conn.host.trim().to_string();
        conn.username = conn.username.trim().to_string();
        conn.domain = conn.domain.trim().to_string();
        conn.group = conn.group.trim().to_string();
        if conn.host.is_empty() {
            return Err("Host is required".into());
        }
        if conn.host.contains(char::is_whitespace) || conn.host.contains('/') {
            return Err("Host must be a hostname or IP address".into());
        }
        if conn.name.is_empty() {
            conn.name = conn.host.clone();
        }
        conn.kind = match conn.kind.as_str() {
            "ssh" => "ssh".into(),
            "vnc" => "vnc".into(),
            _ => "rdp".into(),
        };
        conn.auth = match conn.auth.as_str() {
            "password" | "key" => conn.auth.clone(),
            _ => "auto".into(),
        };
        conn.key_path = conn.key_path.trim().to_string();
        if conn.port == 0 {
            conn.port = match conn.kind.as_str() {
                "ssh" => 22,
                "vnc" => 5900,
                _ => 3389,
            };
        }
        if conn.resolution.is_empty() {
            conn.resolution = "fit".into();
        }

        let existing = self.items.iter().position(|c| !conn.id.is_empty() && c.id == conn.id);
        if existing.is_none() {
            conn.id = uuid::Uuid::new_v4().to_string();
        }
        let had_password = existing.map(|i| self.items[i].has_password).unwrap_or(false);

        conn.has_password = if save_password {
            match password.filter(|p| !p.is_empty()) {
                Some(p) => {
                    secrets::set(&conn.id, &p)?;
                    true
                }
                None => had_password,
            }
        } else {
            secrets::delete(&conn.id);
            false
        };

        match existing {
            Some(i) => self.items[i] = conn.clone(),
            None => self.items.push(conn.clone()),
        }
        self.flush()?;
        Ok(conn)
    }

    /// Copies a connection, including its Keychain password, as "<name> copy".
    pub fn duplicate(&mut self, id: &str) -> Result<Connection, String> {
        let src = self.get(id).cloned().ok_or("no such connection")?;
        let mut copy = src.clone();
        copy.id = uuid::Uuid::new_v4().to_string();
        let base = format!("{} copy", src.name);
        let mut name = base.clone();
        let mut n = 2;
        while self.items.iter().any(|c| c.name == name) {
            name = format!("{base} {n}");
            n += 1;
        }
        copy.name = name;
        copy.has_password = false;
        if src.has_password {
            if let Some(p) = secrets::get(&src.id) {
                secrets::set(&copy.id, &p)?;
                copy.has_password = true;
            }
        }
        self.items.push(copy.clone());
        self.flush()?;
        Ok(copy)
    }

    pub fn delete(&mut self, id: &str) -> Result<(), String> {
        let before = self.items.len();
        self.items.retain(|c| c.id != id);
        if self.items.len() == before {
            return Err("no such connection".into());
        }
        secrets::delete(id);
        self.flush()
    }

    fn flush(&self) -> Result<(), String> {
        let json = serde_json::to_vec_pretty(&self.items).map_err(|e| e.to_string())?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.path).map_err(|e| e.to_string())
    }
}
