//! Tabgate helper: a small local server that lets a Chromium browser open RDP sessions in tabs.
//!
//! Browsers cannot open raw TCP sockets, so the RDP client (IronRDP compiled to WebAssembly) runs in the
//! page and talks to this helper over a WebSocket. The helper speaks the RDCleanPath protocol: it opens
//! the TCP connection to the RDP server, does the X.224 + TLS handshake, checks the server certificate,
//! hands it back to the page, then relays bytes both ways.
//!
//! Security model:
//! - listens on 127.0.0.1 only; Host header must be localhost (stops DNS rebinding)
//! - Origin must be our own for browser requests; state-changing requests must carry it
//! - everything except the pairing page needs a paired-browser cookie (HttpOnly, SameSite=Strict);
//!   pairing needs a one-time link from `--open` or approval in a macOS dialog
//! - the proxy only connects to saved connections, and only to certificates the person trusted

mod auth;
mod certs;
mod control;
mod proxy;
mod secrets;
mod ssh;
mod status;
mod store;
mod vnc;

use std::net::SocketAddr;
use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Path, Query, Request, State, WebSocketUpgrade};
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::auth::Auth;
use crate::certs::KnownHosts;
use crate::store::{Connection, Store};

pub struct AppState {
    pub port: u16,
    pub store: Mutex<Store>,
    pub auth: Mutex<Auth>,
    pub certs: Mutex<KnownHosts>,
    pub pairing_busy: Mutex<bool>,
    pub status: Mutex<status::StatusCache>,
    pub ssh_known: Mutex<ssh::SshKnownHosts>,
}

type Shared = Arc<AppState>;

const INDEX_HTML: &str = include_str!("../web/index.html");
const SESSION_HTML: &str = include_str!("../web/session.html");
const PAIR_HTML: &str = include_str!("../web/pair.html");
const STYLE_CSS: &str = include_str!("../web/style.css");
const APP_JS: &str = include_str!("../web/app.js");
const SESSION_JS: &str = include_str!("../web/session.js");
const TERMINAL_HTML: &str = include_str!("../web/terminal.html");
const TERMINAL_JS: &str = include_str!("../web/terminal.js");
const VENDOR_XTERM: &[u8] = include_bytes!("../web/vendor/xterm.mjs");
const VENDOR_XTERM_CSS: &[u8] = include_bytes!("../web/vendor/xterm.css");
const VENDOR_XTERM_FIT: &[u8] = include_bytes!("../web/vendor/addon-fit.mjs");
const VENDOR_XTERM_LINKS: &[u8] = include_bytes!("../web/vendor/addon-web-links.mjs");
const VNC_HTML: &str = include_str!("../web/vnc.html");
const VNC_JS: &str = include_str!("../web/vnc.js");
const VENDOR_NOVNC: &[u8] = include_bytes!("../web/vendor/novnc-rfb.mjs");
const FAVICON: &str = include_str!("../web/favicon.svg");
const VENDOR_IRD: &[u8] = include_bytes!("../web/vendor/iron-remote-desktop.js");
const VENDOR_IRD_RDP: &[u8] = include_bytes!("../web/vendor/iron-remote-desktop-rdp.js");

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port: u16 = std::env::var("TABGATE_PORT")
        .or_else(|_| std::env::var("TABRDP_PORT")) // the old name still works
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(7272);

    let cmd = args.first().map(String::as_str).unwrap_or("serve");
    let mut open_browser = false;
    match cmd {
        "serve" | "run" | "start" => {}
        "--open" => open_browser = true,
        "open" => std::process::exit(control::open(port)),
        "status" => std::process::exit(control::status(port)),
        "stop" => std::process::exit(control::stop(port)),
        "reset-pairing" | "--reset-pairing" => {
            Auth::reset();
            println!("All paired browsers were forgotten. Restart Tabgate (brew services restart tabgate), then pair again.");
            return;
        }
        "-V" | "--version" | "version" => {
            println!("tabgate {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        "-h" | "--help" | "help" => {
            print_help(port);
            return;
        }
        other => {
            eprintln!("Unknown command: {other}\n");
            print_help(port);
            std::process::exit(2);
        }
    }
    if args.iter().any(|a| a == "--open") {
        open_browser = true;
    }
    if control::running_version(port).is_some() {
        if open_browser {
            std::process::exit(control::open(port));
        }
        eprintln!("Tabgate is already running on http://localhost:{port}/ (use `tabgate open`, `tabgate status` or `tabgate stop`).");
        std::process::exit(1);
    }

    let store = match Store::load() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Could not load saved connections: {e}");
            std::process::exit(1);
        }
    };

    let state: Shared = Arc::new(AppState {
        port,
        store: Mutex::new(store),
        auth: Mutex::new(Auth::load()),
        certs: Mutex::new(KnownHosts::load()),
        pairing_busy: Mutex::new(false),
        status: Mutex::new(status::StatusCache::default()),
        ssh_known: Mutex::new(ssh::SshKnownHosts::load()),
    });

    let app = Router::new()
        // public
        .route("/pair", get(pair_page))
        .route("/pair/request", post(pair_request))
        .route("/style.css", get(|| async { asset("text/css", STYLE_CSS.as_bytes()) }))
        .route("/favicon.svg", get(|| async { asset("image/svg+xml", FAVICON.as_bytes()) }))
        .route("/healthz", get(|| async { format!("tabgate {}", env!("CARGO_PKG_VERSION")) }))
        // need a paired browser
        .route("/", get(|| async { page(INDEX_HTML) }))
        .route("/session", get(|| async { page(SESSION_HTML) }))
        .route("/terminal", get(|| async { page(TERMINAL_HTML) }))
        .route("/vnc", get(|| async { page(VNC_HTML) }))
        .route("/vnc.js", get(|| async { asset("text/javascript", VNC_JS.as_bytes()) }))
        .route("/vendor/novnc-rfb.mjs", get(|| async { asset("text/javascript", VENDOR_NOVNC) }))
        .route("/terminal.js", get(|| async { asset("text/javascript", TERMINAL_JS.as_bytes()) }))
        .route("/vendor/xterm.mjs", get(|| async { asset("text/javascript", VENDOR_XTERM) }))
        .route("/vendor/xterm.css", get(|| async { asset("text/css", VENDOR_XTERM_CSS) }))
        .route("/vendor/addon-fit.mjs", get(|| async { asset("text/javascript", VENDOR_XTERM_FIT) }))
        .route("/vendor/addon-web-links.mjs", get(|| async { asset("text/javascript", VENDOR_XTERM_LINKS) }))
        .route("/app.js", get(|| async { asset("text/javascript", APP_JS.as_bytes()) }))
        .route("/session.js", get(|| async { asset("text/javascript", SESSION_JS.as_bytes()) }))
        .route("/vendor/iron-remote-desktop.js", get(|| async { asset("text/javascript", VENDOR_IRD) }))
        .route("/vendor/iron-remote-desktop-rdp.js", get(|| async { asset("text/javascript", VENDOR_IRD_RDP) }))
        .route("/api/connections", get(list_connections).post(save_connection))
        .route("/api/connections/{id}", axum::routing::delete(delete_connection))
        .route("/api/connections/{id}/secret", post(get_secret))
        .route("/api/connections/{id}/duplicate", post(duplicate_connection))
        .route("/api/status", get(server_status))
        .route("/api/certs/pending", get(cert_pending))
        .route("/api/certs/trust", post(cert_trust))
        .route("/ws/rdp", get(ws_rdp))
        .route("/ws/ssh", get(ws_ssh))
        .route("/ws/vnc", get(ws_vnc))
        .route("/api/ssh/trust", post(ssh_trust))
        .route("/api/ssh/config", get(ssh_config))
        .layer(middleware::from_fn_with_state(state.clone(), guard))
        .with_state(state.clone());

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = match tokio::net::TcpListener::bind(addr).await {
        Ok(l) => l,
        Err(e) => {
            eprintln!("Could not listen on {addr}: {e}");
            eprintln!("Is Tabgate already running (brew services list)? Use `tabgate open` to open it, or pick another port with TABGATE_PORT=7373.");
            std::process::exit(1);
        }
    };

    let url = format!("http://localhost:{port}/");
    println!("Tabgate {} is running.", env!("CARGO_PKG_VERSION"));
    println!("  Open {url} in Helium (or any Chromium browser).");
    println!("  A new browser asks for access once; approve it in the macOS dialog.");
    println!("  Saved connections: {}", state.store.lock().await.path().display());
    println!("  Press Ctrl+C to stop.");

    if open_browser {
        let code = state.auth.lock().await.new_code();
        open_in_browser(&format!("http://localhost:{port}/pair?code={code}"));
    }

    let _ = std::fs::write(control::pid_file(), std::process::id().to_string());
    let shutdown = async {
        let ctrl_c = tokio::signal::ctrl_c();
        #[cfg(unix)]
        {
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal");
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {} }
        }
        #[cfg(not(unix))]
        {
            let _ = ctrl_c.await;
        }
    };
    axum::serve(listener, app).with_graceful_shutdown(shutdown).await.expect("server error");
    let _ = std::fs::remove_file(control::pid_file());
    println!("Tabgate stopped.");
}

fn print_help(port: u16) {
    println!(
        "tabgate {ver} - Tabgate: RDP, SSH and VNC in browser tabs

USAGE:
  tabgate open            Open Tabgate in Helium; starts the helper in the background if needed
  tabgate status          Is the helper running?
  tabgate stop            Stop the background helper
  tabgate                 Run the helper in this terminal instead (Ctrl+C to stop)
  tabgate --open          Same, and open Helium already allowed (no approval dialog)
  tabgate reset-pairing   Forget all allowed browsers
  tabgate --version       Show the version

To start it automatically every time you log in (Homebrew):
  brew services start tabgate

Then open http://localhost:{port}/ in Helium or any Chromium browser.
Port: set TABGATE_PORT to change it (default 7272).",
        ver = env!("CARGO_PKG_VERSION")
    );
}

pub fn random_token() -> String {
    use rand::RngCore;
    let mut b = [0u8; 32];
    rand::rng().fill_bytes(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub(crate) fn open_in_browser(url: &str) {
    #[cfg(target_os = "macos")]
    {
        let helium = std::process::Command::new("open").args(["-a", "Helium", url]).status();
        if !matches!(helium, Ok(s) if s.success()) {
            let _ = std::process::Command::new("open").arg(url).status();
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).status();
    }
}

fn is_public(path: &str) -> bool {
    matches!(path, "/pair" | "/pair/request" | "/style.css" | "/favicon.svg" | "/healthz")
}

async fn guard(State(st): State<Shared>, req: Request, next: Next) -> Response {
    let port = st.port;
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");

    // 1. Host: stops DNS rebinding. 127.0.0.1 is sent to localhost so the cookie is always the same one.
    if host == format!("127.0.0.1:{port}") && req.method() == Method::GET && !req.uri().path().starts_with("/ws/") {
        let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
        return Redirect::temporary(&format!("http://localhost:{port}{pq}")).into_response();
    }
    if host != format!("localhost:{port}") {
        return (StatusCode::FORBIDDEN, "bad host").into_response();
    }

    // 2. Origin: other websites are refused; anything that changes state must say where it comes from.
    let own = format!("http://localhost:{port}");
    match req.headers().get(header::ORIGIN).and_then(|o| o.to_str().ok()) {
        Some(o) if o != own => return (StatusCode::FORBIDDEN, "bad origin").into_response(),
        None if req.method() != Method::GET => return (StatusCode::FORBIDDEN, "missing origin").into_response(),
        _ => {}
    }
    if let Some(site) = req.headers().get("sec-fetch-site").and_then(|v| v.to_str().ok()) {
        if site == "cross-site" || site == "same-site" {
            return (StatusCode::FORBIDDEN, "cross-site request").into_response();
        }
    }

    // 3. Paired browser cookie.
    let path = req.uri().path().to_string();
    if !is_public(&path) {
        let ok = match auth::read_cookie(req.headers()) {
            Some(c) => st.auth.lock().await.is_valid(&c),
            None => false,
        };
        if !ok {
            if req.method() == Method::GET && (path == "/" || path == "/session" || path == "/terminal" || path == "/vnc") {
                let pq = req.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/");
                return Redirect::temporary(&format!("/pair?next={}", urlencode(pq))).into_response();
            }
            return (StatusCode::UNAUTHORIZED, "browser not paired").into_response();
        }
    }

    let mut res = next.run(req).await;
    let h = res.headers_mut();
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-content-type-options", HeaderValue::from_static("nosniff"));
    res
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn asset(ctype: &'static str, body: &'static [u8]) -> Response {
    let mut r = Response::new(Body::from(body));
    r.headers_mut().insert(header::CONTENT_TYPE, HeaderValue::from_static(ctype));
    r.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    r
}

fn page(html: &'static str) -> Response {
    let mut r = Response::new(Body::from(html));
    let h = r.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("text/html; charset=utf-8"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}

fn safe_next(next: Option<&String>) -> String {
    match next {
        // Only paths on this helper, never another site.
        Some(n) if n.starts_with('/') && !n.starts_with("//") && !n.contains('\\') => n.clone(),
        _ => "/".into(),
    }
}

#[derive(Deserialize)]
struct PairQuery {
    code: Option<String>,
    next: Option<String>,
}

async fn pair_page(State(st): State<Shared>, Query(q): Query<PairQuery>) -> Response {
    if let Some(code) = q.code.as_deref() {
        let mut auth = st.auth.lock().await;
        if auth.take_code(code) {
            let token = auth.new_session();
            let mut r = Redirect::to(&safe_next(q.next.as_ref())).into_response();
            r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&auth::cookie_header(&token)).unwrap());
            return r;
        }
    }
    page(PAIR_HTML)
}

async fn pair_request(State(st): State<Shared>) -> Response {
    {
        let mut busy = st.pairing_busy.lock().await;
        if *busy {
            return (StatusCode::TOO_MANY_REQUESTS, "A request is already waiting for approval on the Mac.").into_response();
        }
        *busy = true;
    }
    eprintln!("[tabgate] a browser asked to pair; waiting for approval");
    let approved = tokio::task::spawn_blocking(auth::ask_user_to_approve).await.unwrap_or(false);
    *st.pairing_busy.lock().await = false;
    if !approved {
        return (StatusCode::FORBIDDEN, "Access was denied on the Mac.").into_response();
    }
    let token = st.auth.lock().await.new_session();
    let mut r = StatusCode::NO_CONTENT.into_response();
    r.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&auth::cookie_header(&token)).unwrap());
    eprintln!("[tabgate] browser paired");
    r
}

async fn list_connections(State(st): State<Shared>) -> Json<Vec<Connection>> {
    Json(st.store.lock().await.list())
}

#[derive(Deserialize)]
struct SaveRequest {
    #[serde(flatten)]
    conn: Connection,
    #[serde(default)]
    password: Option<String>,
    #[serde(default)]
    save_password: bool,
}

async fn save_connection(State(st): State<Shared>, Json(req): Json<SaveRequest>) -> Response {
    let mut store = st.store.lock().await;
    match store.save(req.conn, req.password, req.save_password) {
        Ok(c) => Json(c).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

async fn delete_connection(State(st): State<Shared>, Path(id): Path<String>) -> Response {
    let mut store = st.store.lock().await;
    match store.delete(&id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

async fn duplicate_connection(State(st): State<Shared>, Path(id): Path<String>) -> Response {
    let mut store = st.store.lock().await;
    match store.duplicate(&id) {
        Ok(c) => Json(c).into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

#[derive(Deserialize)]
struct StatusQuery {
    #[serde(default)]
    force: bool,
}

async fn server_status(State(st): State<Shared>, Query(q): Query<StatusQuery>) -> Response {
    let targets: Vec<(String, String, u16)> = st
        .store
        .lock()
        .await
        .list()
        .into_iter()
        .map(|c| (c.id, c.host, c.port))
        .collect();
    Json(status::StatusCache::check_all(&st.status, targets, q.force).await).into_response()
}

async fn get_secret(State(st): State<Shared>, Path(id): Path<String>) -> Response {
    let store = st.store.lock().await;
    if store.get(&id).is_none() {
        return (StatusCode::NOT_FOUND, "no such connection").into_response();
    }
    let password = secrets::get(&id).unwrap_or_default();
    Json(serde_json::json!({ "password": password })).into_response()
}

#[derive(Deserialize)]
struct DestQuery {
    host: String,
    port: u16,
}

async fn cert_pending(State(st): State<Shared>, Query(q): Query<DestQuery>) -> Response {
    match st.certs.lock().await.pending(&certs::key(&q.host, q.port)) {
        Some(p) => Json(p).into_response(),
        None => (StatusCode::NOT_FOUND, "nothing pending").into_response(),
    }
}

#[derive(Deserialize)]
struct TrustRequest {
    host: String,
    port: u16,
    sha256: String,
}

async fn cert_trust(State(st): State<Shared>, Json(t): Json<TrustRequest>) -> Response {
    let dest = certs::key(&t.host, t.port);
    match st.certs.lock().await.trust(&dest, &t.sha256) {
        Ok(()) => {
            eprintln!("[tabgate] certificate trusted for {dest}");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

#[derive(Deserialize)]
struct SshQuery {
    id: String,
    #[serde(default = "default_cols")]
    cols: u32,
    #[serde(default = "default_rows")]
    rows: u32,
}
fn default_cols() -> u32 {
    120
}
fn default_rows() -> u32 {
    32
}

async fn ws_ssh(State(st): State<Shared>, Query(q): Query<SshQuery>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| ssh::run(socket, st, q.id, q.cols, q.rows))
}

#[derive(Deserialize)]
struct VncQuery {
    id: String,
}

async fn ws_vnc(State(st): State<Shared>, Query(q): Query<VncQuery>, ws: WebSocketUpgrade) -> Response {
    // noVNC asks for the "binary" subprotocol; answer with it when offered.
    ws.protocols(["binary"])
        .max_message_size(64 * 1024 * 1024)
        .on_upgrade(move |socket| vnc::run(socket, st, q.id))
}

#[derive(Deserialize)]
struct SshTrust {
    host: String,
    port: u16,
    fp: String,
}

async fn ssh_trust(State(st): State<Shared>, Json(t): Json<SshTrust>) -> Response {
    let key = certs::key(&t.host, t.port);
    match st.ssh_known.lock().await.trust(&key, &t.fp) {
        Ok(()) => {
            eprintln!("[tabgate] ssh host key trusted for {key}");
            StatusCode::NO_CONTENT.into_response()
        }
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

async fn ssh_config() -> Response {
    Json(tokio::task::spawn_blocking(ssh::read_ssh_config).await.unwrap_or_default()).into_response()
}

async fn ws_rdp(State(st): State<Shared>, ws: WebSocketUpgrade) -> Response {
    ws.max_message_size(64 * 1024 * 1024)
        .on_upgrade(move |socket| proxy::run(socket, st))
}
