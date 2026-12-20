//! Browser pairing.
//!
//! The helper never puts a secret inside a web page. Instead a browser is "paired" once and gets an
//! HttpOnly cookie that scripts and other programs can't read:
//! - `tabrdp --open` opens Helium with a one-time link (valid 2 minutes, single use), or
//! - the browser clicks "Request access" and you approve it in a macOS dialog.
//!
//! Only a hash of each cookie is kept on disk (sessions.json, readable only by you).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

pub const COOKIE: &str = "tabrdp_session";
const CODE_TTL: Duration = Duration::from_secs(120);

pub struct Auth {
    sessions: HashSet<String>, // sha256(cookie) hex
    codes: HashMap<String, Instant>,
}

fn sessions_path() -> std::path::PathBuf {
    crate::store::data_dir().join("sessions.json")
}

pub fn hash(s: &str) -> String {
    let d = Sha256::digest(s.as_bytes());
    d.iter().map(|b| format!("{b:02x}")).collect()
}

impl Auth {
    pub fn load() -> Self {
        let sessions = std::fs::read(sessions_path())
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
            .unwrap_or_default()
            .into_iter()
            .collect();
        Self { sessions, codes: HashMap::new() }
    }

    pub fn reset() {
        let _ = std::fs::remove_file(sessions_path());
    }

    pub fn is_valid(&self, cookie_value: &str) -> bool {
        !cookie_value.is_empty() && self.sessions.contains(&hash(cookie_value))
    }

    /// Creates a new paired-browser session and returns the cookie value.
    pub fn new_session(&mut self) -> String {
        let token = crate::random_token();
        self.sessions.insert(hash(&token));
        self.flush();
        token
    }

    pub fn new_code(&mut self) -> String {
        let code = crate::random_token();
        self.codes.insert(code.clone(), Instant::now());
        code
    }

    /// Single use: a code works once, within CODE_TTL.
    pub fn take_code(&mut self, code: &str) -> bool {
        self.codes.retain(|_, t| t.elapsed() < CODE_TTL);
        self.codes.remove(code).is_some()
    }

    fn flush(&self) {
        let p = sessions_path();
        let v: Vec<&String> = self.sessions.iter().collect();
        if std::fs::write(&p, serde_json::to_vec(&v).unwrap()).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
            }
        }
    }
}

pub fn cookie_header(value: &str) -> String {
    format!("{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age=31536000")
}

pub fn read_cookie(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get_all(axum::http::header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|kv| kv.trim().split_once('='))
        .find(|(k, _)| *k == COOKIE)
        .map(|(_, v)| v.to_string())
}

/// Asks the person at the Mac whether to pair a browser. Blocks up to 60 s.
#[cfg(target_os = "macos")]
pub fn ask_user_to_approve() -> bool {
    let script = r#"display dialog "A browser on this Mac is asking to use Tabgate (your saved RDP connections and passwords).

Click Allow only if you just clicked “Request access” in Helium." with title "Tabgate" buttons {"Deny", "Allow"} default button "Deny" cancel button "Deny" with icon caution giving up after 60"#;
    match std::process::Command::new("osascript").args(["-e", script]).output() {
        Ok(out) => {
            let s = String::from_utf8_lossy(&out.stdout);
            out.status.success() && s.contains("button returned:Allow") && !s.contains("gave up:true")
        }
        Err(_) => false,
    }
}

/// Non-macOS builds are for development only: approve only when explicitly told to.
#[cfg(not(target_os = "macos"))]
pub fn ask_user_to_approve() -> bool {
    let ok = std::env::var("TABGATE_DEV_AUTO_APPROVE").as_deref() == Ok("1");
    eprintln!("[tabgate] pairing request {}", if ok { "auto-approved (dev mode)" } else { "denied (no approval dialog on this OS)" });
    ok
}
