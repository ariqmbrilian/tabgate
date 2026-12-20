//! SSH sessions for terminal tabs.
//!
//! The browser tab (xterm.js) talks to the helper over a WebSocket; the helper makes the SSH connection,
//! so private keys and passwords never reach the page.
//!
//! WebSocket protocol (`/ws/ssh?id=<connection id>&cols=..&rows=..`):
//! - binary frames, both ways: terminal bytes
//! - page -> helper text: {"t":"resize","cols":N,"rows":N} | {"t":"answer","value":"..","save":bool} | {"t":"cancel"}
//! - helper -> page text:
//!   {"t":"status","text":".."}                     progress ("Connecting…", "Signing in…")
//!   {"t":"ask","what":"password"|"passphrase","prompt":"..","retry":bool,"can_save":bool}
//!   {"t":"hostkey","state":"unknown"|"changed","fp":"SHA256:..","alg":"..","previous":".."}
//!   {"t":"connected"}
//!   {"t":"exit","code":N}                          the shell ended normally (no auto-reconnect)
//!   {"t":"error","kind":"unreachable"|"auth"|"dropped"|"config"|"cancelled","message":".."}

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::SinkExt;
use russh::client::{self, AuthResult, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
use russh::keys::agent::AgentIdentity;
use russh::keys::{HashAlg, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, MethodKind};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::net::TcpStream;

use crate::store::Connection;
use crate::Shared;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

// ---------------------------------------------------------------- host keys

#[derive(Clone, Serialize)]
pub struct PendingKey {
    pub fp: String,
    pub alg: String,
    pub previous: Option<String>,
}

/// Host keys trusted in Tabgate (`ssh_known_hosts.json`). `~/.ssh/known_hosts` is also honoured.
pub struct SshKnownHosts {
    trusted: HashMap<String, String>, // "host:port" -> "SHA256:…"
    pending: HashMap<String, PendingKey>,
}

fn known_path() -> PathBuf {
    crate::store::data_dir().join("ssh_known_hosts.json")
}

impl SshKnownHosts {
    pub fn load() -> Self {
        let trusted = std::fs::read(known_path())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Self { trusted, pending: HashMap::new() }
    }

    pub fn trust(&mut self, key: &str, fp: &str) -> Result<(), String> {
        match self.pending.get(key) {
            Some(p) if p.fp == fp => {
                self.trusted.insert(key.to_string(), fp.to_string());
                self.pending.remove(key);
                let json = serde_json::to_vec_pretty(&self.trusted).map_err(|e| e.to_string())?;
                std::fs::write(known_path(), json).map_err(|e| e.to_string())
            }
            _ => Err("That key is not the one the server presented. Connect again.".into()),
        }
    }
}

enum KeyCheck {
    Trusted,
    Unknown(PendingKey),
    Changed(PendingKey),
}

struct Client {
    st: Shared,
    host: String,
    port: u16,
    outcome: Arc<std::sync::Mutex<Option<KeyCheck>>>,
}

impl client::Handler for Client {
    type Error = russh::Error;

    async fn check_server_key(&mut self, server_key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        let pk = server_key.public_key();
        let fp = pk.fingerprint(HashAlg::Sha256).to_string();
        let alg = pk.algorithm().to_string();
        let key = crate::certs::key(&self.host, self.port);

        let mut known = self.st.ssh_known.lock().await;
        // 1. Trusted in Tabgate before.
        let check = if let Some(prev) = known.trusted.get(&key).cloned() {
            if prev == fp {
                KeyCheck::Trusted
            } else {
                KeyCheck::Changed(PendingKey { fp, alg, previous: Some(prev) })
            }
        } else {
            // 2. Already trusted in Terminal (~/.ssh/known_hosts).
            let home = dirs::home_dir().map(|h| h.join(".ssh/known_hosts")).filter(|p| p.exists());
            match home.map(|p| russh::keys::check_known_hosts_path(&self.host, self.port, &pk, p)) {
                Some(Ok(true)) => KeyCheck::Trusted,
                Some(Err(russh::keys::Error::KeyChanged { .. })) => KeyCheck::Changed(PendingKey {
                    fp,
                    alg,
                    previous: Some("a different key, recorded in ~/.ssh/known_hosts".into()),
                }),
                _ => KeyCheck::Unknown(PendingKey { fp, alg, previous: None }),
            }
        };
        let ok = matches!(check, KeyCheck::Trusted);
        if let KeyCheck::Unknown(p) | KeyCheck::Changed(p) = &check {
            known.pending.insert(key, p.clone());
        }
        *self.outcome.lock().unwrap() = Some(check);
        Ok(ok)
    }
}

// ---------------------------------------------------------------- session

struct Fail {
    kind: &'static str,
    message: String,
}

fn fail(kind: &'static str, message: impl Into<String>) -> Fail {
    Fail { kind, message: message.into() }
}

#[derive(Deserialize)]
#[serde(tag = "t", rename_all = "lowercase")]
enum PageMsg {
    Resize { cols: u32, rows: u32 },
    Answer { value: String, #[serde(default)] save: bool },
    Cancel,
}

async fn send_json(ws: &mut WebSocket, v: serde_json::Value) -> bool {
    ws.send(Message::Text(v.to_string().into())).await.is_ok()
}

pub async fn run(mut ws: WebSocket, st: Shared, id: String, cols: u32, rows: u32) {
    let conn = st.store.lock().await.get(&id).cloned();
    let Some(conn) = conn.filter(|c| c.kind == "ssh") else {
        send_json(&mut ws, json!({"t":"error","kind":"config","message":"Not a saved SSH connection."})).await;
        let _ = ws.close().await;
        return;
    };
    let label = format!("{}@{}:{}", user_of(&conn), conn.host, conn.port);
    match session(&mut ws, &st, &conn, cols.clamp(10, 1000), rows.clamp(4, 500)).await {
        Ok(code) => {
            eprintln!("[tabgate] ssh {label} ended (exit {code})");
            send_json(&mut ws, json!({"t":"exit","code":code})).await;
        }
        Err(f) => {
            eprintln!("[tabgate] ssh {label}: {} ({})", f.message, f.kind);
            send_json(&mut ws, json!({"t":"error","kind":f.kind,"message":f.message})).await;
        }
    }
    let _ = ws.close().await;
}

fn user_of(conn: &Connection) -> String {
    if conn.username.trim().is_empty() {
        std::env::var("USER").unwrap_or_else(|_| "root".into())
    } else {
        conn.username.trim().to_string()
    }
}

async fn session(ws: &mut WebSocket, st: &Shared, conn: &Connection, mut cols: u32, mut rows: u32) -> Result<u32, Fail> {
    let user = user_of(conn);
    send_json(ws, json!({"t":"status","text":format!("Connecting to {}…", conn.host)})).await;

    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((conn.host.as_str(), conn.port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(fail("unreachable", format!("Could not connect to {}:{}: {e}", conn.host, conn.port))),
        Err(_) => return Err(fail("unreachable", format!("Could not connect to {}:{}: timed out", conn.host, conn.port))),
    };
    let _ = tcp.set_nodelay(true);

    let config = Arc::new(client::Config {
        keepalive_interval: Some(Duration::from_secs(15)),
        keepalive_max: 3,
        inactivity_timeout: None,
        ..Default::default()
    });
    let outcome = Arc::new(std::sync::Mutex::new(None));
    let handler = Client { st: st.clone(), host: conn.host.clone(), port: conn.port, outcome: outcome.clone() };

    let mut handle = match tokio::time::timeout(CONNECT_TIMEOUT, client::connect_stream(config, tcp, handler)).await {
        Ok(Ok(h)) => h,
        Ok(Err(e)) => {
            let check = outcome.lock().unwrap().take();
            return match check {
                Some(KeyCheck::Unknown(p)) => {
                    send_json(ws, json!({"t":"hostkey","state":"unknown","fp":p.fp,"alg":p.alg})).await;
                    Err(fail("hostkey", "Waiting for you to trust the server's host key"))
                }
                Some(KeyCheck::Changed(p)) => {
                    send_json(ws, json!({"t":"hostkey","state":"changed","fp":p.fp,"alg":p.alg,"previous":p.previous})).await;
                    Err(fail("hostkey", "HOST KEY CHANGED since last time"))
                }
                _ => Err(fail("unreachable", format!("SSH handshake failed: {e}"))),
            };
        }
        Err(_) => return Err(fail("unreachable", "SSH handshake timed out")),
    };

    send_json(ws, json!({"t":"status","text":format!("Signing in as {user}…")})).await;
    authenticate(ws, st, conn, &user, &mut handle, &mut cols, &mut rows).await?;

    let channel = handle
        .channel_open_session()
        .await
        .map_err(|e| fail("dropped", format!("Could not open a session: {e}")))?;
    channel
        .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
        .await
        .map_err(|e| fail("dropped", format!("Could not open a terminal: {e}")))?;
    channel
        .request_shell(true)
        .await
        .map_err(|e| fail("dropped", format!("Could not start the shell: {e}")))?;
    send_json(ws, json!({"t":"connected"})).await;

    let (mut reader, writer) = channel.split();
    let mut exit_code: Option<u32> = None;
    loop {
        tokio::select! {
            msg = ws.recv() => match msg {
                Some(Ok(Message::Binary(b))) => {
                    if writer.data(&b[..]).await.is_err() { break; }
                }
                Some(Ok(Message::Text(t))) => {
                    if let Ok(PageMsg::Resize { cols, rows }) = serde_json::from_str::<PageMsg>(&t) {
                        let _ = writer.window_change(cols.clamp(10, 1000), rows.clamp(4, 500), 0, 0).await;
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => {
                    // The tab went away: end the SSH session cleanly.
                    let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                    return Ok(exit_code.unwrap_or(0));
                }
                _ => {}
            },
            msg = reader.wait() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    if ws.send(Message::Binary(data.to_vec().into())).await.is_err() { break; }
                }
                Some(ChannelMsg::ExitStatus { exit_status }) => exit_code = Some(exit_status),
                Some(ChannelMsg::ExitSignal { .. }) => exit_code = Some(exit_code.unwrap_or(255)),
                Some(ChannelMsg::Close) => {
                    let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                    return Ok(exit_code.unwrap_or(0));
                }
                Some(ChannelMsg::Eof) => {
                    if exit_code.is_some() {
                        let _ = handle.disconnect(russh::Disconnect::ByApplication, "", "en").await;
                        return Ok(exit_code.unwrap_or(0));
                    }
                }
                Some(_) => {}
                // The connection itself went away (network drop, server reboot, keepalive timeout).
                None => {
                    return match exit_code {
                        Some(c) => Ok(c),
                        None => Err(fail("dropped", "The connection to the server was lost")),
                    };
                }
            },
        }
    }
    Err(fail("dropped", "The connection was lost"))
}

// ---------------------------------------------------------------- sign-in

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

fn default_keys() -> Vec<PathBuf> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    ["id_ed25519", "id_ecdsa", "id_rsa"]
        .iter()
        .map(|n| home.join(".ssh").join(n))
        .filter(|p| p.exists())
        .collect()
}

/// Asks the person in the tab for a secret. None = cancelled.
async fn ask(
    ws: &mut WebSocket,
    what: &str,
    prompt: &str,
    retry: bool,
    can_save: bool,
    cols: &mut u32,
    rows: &mut u32,
) -> Option<(String, bool)> {
    if !send_json(ws, json!({"t":"ask","what":what,"prompt":prompt,"retry":retry,"can_save":can_save})).await {
        return None;
    }
    loop {
        match tokio::time::timeout(Duration::from_secs(600), ws.recv()).await {
            Ok(Some(Ok(Message::Text(t)))) => match serde_json::from_str::<PageMsg>(&t) {
                Ok(PageMsg::Answer { value, save }) => return Some((value, save)),
                Ok(PageMsg::Cancel) => return None,
                Ok(PageMsg::Resize { cols: c, rows: r }) => {
                    *cols = c;
                    *rows = r;
                }
                Err(_) => {}
            },
            Ok(Some(Ok(_))) => {}
            _ => return None,
        }
    }
}

fn allows(methods: &Option<russh::MethodSet>, m: MethodKind) -> bool {
    methods.as_ref().is_none_or(|set| set.contains(&m))
}

async fn try_password(
    handle: &mut client::Handle<Client>,
    user: &str,
    password: &str,
    methods: &mut Option<russh::MethodSet>,
) -> bool {
    if allows(methods, MethodKind::Password) {
        match handle.authenticate_password(user, password).await {
            Ok(AuthResult::Success) => return true,
            Ok(AuthResult::Failure { remaining_methods, .. }) => *methods = Some(remaining_methods),
            Err(_) => return false,
        }
    }
    // Many servers (macOS, PAM setups) only take passwords through keyboard-interactive.
    if allows(methods, MethodKind::KeyboardInteractive) {
        let mut resp = match handle.authenticate_keyboard_interactive_start(user, None).await {
            Ok(r) => r,
            Err(_) => return false,
        };
        for _ in 0..5 {
            match resp {
                KeyboardInteractiveAuthResponse::Success => return true,
                KeyboardInteractiveAuthResponse::Failure { remaining_methods, .. } => {
                    *methods = Some(remaining_methods);
                    return false;
                }
                KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                    let answers = prompts
                        .iter()
                        .map(|p| if p.echo { String::new() } else { password.to_string() })
                        .collect();
                    resp = match handle.authenticate_keyboard_interactive_respond(answers).await {
                        Ok(r) => r,
                        Err(_) => return false,
                    };
                }
            }
        }
    }
    false
}

async fn try_key(
    handle: &mut client::Handle<Client>,
    user: &str,
    key: russh::keys::PrivateKey,
    methods: &mut Option<russh::MethodSet>,
) -> bool {
    if !allows(methods, MethodKind::PublicKey) {
        return false;
    }
    let hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
    match handle
        .authenticate_publickey(user, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await
    {
        Ok(AuthResult::Success) => true,
        Ok(AuthResult::Failure { remaining_methods, .. }) => {
            *methods = Some(remaining_methods);
            false
        }
        Err(_) => false,
    }
}

#[allow(clippy::too_many_arguments)]
async fn authenticate(
    ws: &mut WebSocket,
    st: &Shared,
    conn: &Connection,
    user: &str,
    handle: &mut client::Handle<Client>,
    cols: &mut u32,
    rows: &mut u32,
) -> Result<(), Fail> {
    let mode = conn.auth.as_str(); // "auto" | "password" | "key"
    let mut methods: Option<russh::MethodSet> = None;
    let mut encrypted_keys: Vec<PathBuf> = Vec::new();

    if mode != "password" {
        // 1. ssh-agent (macOS's own, 1Password, Secretive…)
        if mode == "auto" {
            if let Ok(mut agent) = AgentClient::connect_env().await {
                if let Ok(ids) = agent.request_identities().await {
                    for id in ids {
                        if let AgentIdentity::PublicKey { key, .. } = id {
                            if !allows(&methods, MethodKind::PublicKey) {
                                break;
                            }
                            let hash = handle.best_supported_rsa_hash().await.ok().flatten().flatten();
                            match handle.authenticate_publickey_with(user, key, hash, &mut agent).await {
                                Ok(AuthResult::Success) => return Ok(()),
                                Ok(AuthResult::Failure { remaining_methods, .. }) => methods = Some(remaining_methods),
                                Err(_) => {}
                            }
                        }
                    }
                }
            }
        }
        // 2. Key files without a passphrase.
        let paths = if !conn.key_path.trim().is_empty() {
            vec![expand(conn.key_path.trim())]
        } else {
            default_keys()
        };
        if mode == "key" && paths.is_empty() {
            return Err(fail("config", "No key file found. Set the key file in the connection, e.g. ~/.ssh/id_ed25519."));
        }
        for p in paths {
            match russh::keys::load_secret_key(&p, None) {
                Ok(k) => {
                    if try_key(handle, user, k, &mut methods).await {
                        return Ok(());
                    }
                }
                Err(russh::keys::Error::KeyIsEncrypted) => encrypted_keys.push(p),
                Err(e) if mode == "key" => {
                    return Err(fail("config", format!("Could not read the key file {}: {e}", p.display())));
                }
                Err(_) => {}
            }
        }
    }

    // 3. Saved password (Keychain).
    if mode != "key" && conn.has_password {
        if let Some(pw) = crate::secrets::get(&conn.id) {
            if try_password(handle, user, &pw, &mut methods).await {
                return Ok(());
            }
        }
    }

    // 4. Keys with a passphrase: ask for it.
    if mode != "password" {
        for p in encrypted_keys {
            if !allows(&methods, MethodKind::PublicKey) {
                break;
            }
            let name = p.display().to_string().replace(&dirs::home_dir().unwrap_or_default().display().to_string(), "~");
            let mut retry = false;
            for _ in 0..3 {
                let Some((pass, _)) = ask(ws, "passphrase", &format!("Passphrase for {name}"), retry, false, cols, rows).await else {
                    break; // skipped: try the next way to sign in
                };
                if pass.is_empty() {
                    break;
                }
                match russh::keys::load_secret_key(&p, Some(&pass)) {
                    Ok(k) => {
                        if try_key(handle, user, k, &mut methods).await {
                            return Ok(());
                        }
                        break; // right passphrase, but the server didn't accept the key
                    }
                    Err(_) => retry = true,
                }
            }
        }
    }

    // 5. Ask for the password.
    if mode != "key" && (allows(&methods, MethodKind::Password) || allows(&methods, MethodKind::KeyboardInteractive)) {
        let prompt = format!("Password for {user}@{}", conn.host);
        let mut retry = conn.has_password; // the saved one didn't work
        for _ in 0..3 {
            let Some((pw, save)) = ask(ws, "password", &prompt, retry, true, cols, rows).await else {
                return Err(fail("cancelled", "Sign-in cancelled"));
            };
            if try_password(handle, user, &pw, &mut methods).await {
                if save {
                    if crate::secrets::set(&conn.id, &pw).is_ok() {
                        let _ = st.store.lock().await.set_has_password(&conn.id, true);
                    }
                }
                return Ok(());
            }
            retry = true;
        }
        return Err(fail("auth", "Wrong username or password."));
    }

    let accepted = methods
        .map(|m| m.iter().map(|k| <&str>::from(k)).collect::<Vec<_>>().join(", "))
        .unwrap_or_default();
    Err(fail(
        "auth",
        if accepted.is_empty() {
            "The server didn't accept any of your keys.".to_string()
        } else {
            format!("The server didn't accept your keys. It accepts: {accepted}.")
        },
    ))
}

// ---------------------------------------------------------------- ~/.ssh/config import

#[derive(Serialize, Default, Clone)]
pub struct SshConfigHost {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity_file: String,
}

/// Reads `Host` entries from ~/.ssh/config (and files it `Include`s under ~/.ssh).
/// Wildcard patterns are skipped since they aren't single servers.
pub fn read_ssh_config() -> Vec<SshConfigHost> {
    let Some(home) = dirs::home_dir() else { return vec![] };
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    parse_file(&home.join(".ssh/config"), &home, &mut out, &mut seen, 0);
    out
}

fn parse_file(
    path: &std::path::Path,
    home: &std::path::Path,
    out: &mut Vec<SshConfigHost>,
    seen: &mut std::collections::HashSet<PathBuf>,
    depth: u8,
) {
    if depth > 4 || !seen.insert(path.to_path_buf()) {
        return;
    }
    let Ok(text) = std::fs::read_to_string(path) else { return };
    let mut current: Vec<SshConfigHost> = Vec::new();
    let flush = |current: &mut Vec<SshConfigHost>, out: &mut Vec<SshConfigHost>| {
        for mut h in current.drain(..) {
            if h.host.is_empty() {
                h.host = h.alias.clone();
            }
            out.push(h);
        }
    };
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (k, v) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k.to_ascii_lowercase(), v.trim().trim_start_matches('=').trim().trim_matches('"').to_string()),
            None => continue,
        };
        match k.as_str() {
            "host" => {
                flush(&mut current, out);
                current = v
                    .split_whitespace()
                    .filter(|a| !a.contains(['*', '?', '!']))
                    .map(|a| SshConfigHost { alias: a.to_string(), port: 22, ..Default::default() })
                    .collect();
            }
            "match" => flush(&mut current, out),
            "include" => {
                flush(&mut current, out);
                for pat in v.split_whitespace() {
                    let p = if let Some(r) = pat.strip_prefix("~/") {
                        home.join(r)
                    } else if pat.starts_with('/') {
                        PathBuf::from(pat)
                    } else {
                        home.join(".ssh").join(pat)
                    };
                    // Simple globs only: "dir/*" style.
                    let s = p.display().to_string();
                    if let Some(dir) = s.strip_suffix("/*") {
                        if let Ok(rd) = std::fs::read_dir(dir) {
                            let mut files: Vec<_> = rd.flatten().map(|e| e.path()).filter(|p| p.is_file()).collect();
                            files.sort();
                            for f in files {
                                parse_file(&f, home, out, seen, depth + 1);
                            }
                        }
                    } else {
                        parse_file(&p, home, out, seen, depth + 1);
                    }
                }
            }
            "hostname" => current.iter_mut().for_each(|h| h.host = v.clone()),
            "user" => current.iter_mut().for_each(|h| h.user = v.clone()),
            "port" => current.iter_mut().for_each(|h| h.port = v.parse().unwrap_or(22)),
            "identityfile" => current.iter_mut().for_each(|h| {
                if h.identity_file.is_empty() {
                    h.identity_file = v.clone();
                }
            }),
            _ => {}
        }
    }
    flush(&mut current, out);
}

#[cfg(test)]
mod tests {
    #[test]
    fn parses_ssh_config() {
        let dir = std::env::temp_dir().join(format!("tabgate-sshcfg-{}", std::process::id()));
        std::fs::create_dir_all(dir.join(".ssh/conf.d")).unwrap();
        std::fs::write(
            dir.join(".ssh/config"),
            "Host *\n  ServerAliveInterval 30\n\nHost web1 web1-alias\n  HostName 10.0.0.5\n  User deploy\n  Port 2222\n  IdentityFile ~/.ssh/work_ed25519\n\nInclude conf.d/*\n",
        )
        .unwrap();
        std::fs::write(dir.join(".ssh/conf.d/db"), "Host db\n  HostName=db.internal\n  User=postgres\n").unwrap();
        let mut out = Vec::new();
        let mut seen = Default::default();
        super::parse_file(&dir.join(".ssh/config"), &dir, &mut out, &mut seen, 0);
        let names: Vec<_> = out.iter().map(|h| (h.alias.as_str(), h.host.as_str(), h.port, h.user.as_str())).collect();
        assert_eq!(
            names,
            vec![("web1", "10.0.0.5", 2222, "deploy"), ("web1-alias", "10.0.0.5", 2222, "deploy"), ("db", "db.internal", 22, "postgres")]
        );
        assert_eq!(out[0].identity_file, "~/.ssh/work_ed25519");
        let _ = std::fs::remove_dir_all(dir);
    }
}
