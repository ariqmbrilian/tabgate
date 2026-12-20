//! `tabgate open`, `tabgate status`, `tabgate stop`: manage the background helper so people never need
//! to remember `brew services` commands.
//!
//! `tabgate open` starts the helper when it isn't running:
//! - Homebrew install: `brew services run tabgate` (runs under launchd, restarts if it crashes;
//!   does not add it to login items; `brew services start tabgate` does that)
//! - anything else: starts `tabgate` itself in the background, detached from the terminal.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn pid_file() -> PathBuf {
    crate::store::data_dir().join("tabgate.pid")
}

fn log_file() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = dirs::home_dir() {
            let dir = home.join("Library/Logs");
            let _ = std::fs::create_dir_all(&dir);
            return dir.join("tabgate.log");
        }
    }
    crate::store::data_dir().join("tabgate.log")
}

/// Returns the running helper's version if a Tabgate helper answers on this port.
pub fn running_version(port: u16) -> Option<String> {
    let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(400)).ok()?;
    s.set_read_timeout(Some(Duration::from_millis(800))).ok()?;
    write!(s, "GET /healthz HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\n\r\n").ok()?;
    let mut buf = String::new();
    let _ = s.read_to_string(&mut buf);
    let body = buf.split("\r\n\r\n").nth(1)?;
    body.strip_prefix("tabgate ").map(|v| v.trim().to_string())
}

fn is_homebrew_install() -> bool {
    std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .is_some_and(|p| p.to_string_lossy().contains("/Cellar/tabgate/"))
}

fn brew() -> Option<PathBuf> {
    ["/opt/homebrew/bin/brew", "/usr/local/bin/brew", "/home/linuxbrew/.linuxbrew/bin/brew"]
        .iter()
        .map(PathBuf::from)
        .find(|p| p.exists())
}

fn start_in_background() -> Result<String, String> {
    if is_homebrew_install() {
        if let Some(brew) = brew() {
            let ok = Command::new(&brew)
                .args(["services", "run", "tabgate"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                return Ok("started with Homebrew (brew services run tabgate)".into());
            }
        }
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_file())
        .map_err(|e| e.to_string())?;
    let log2 = log.try_clone().map_err(|e| e.to_string())?;
    let mut cmd = Command::new(exe);
    cmd.arg("serve").stdin(Stdio::null()).stdout(log).stderr(log2);
    #[cfg(unix)]
    {
        // Own process group: closing the terminal or pressing Ctrl+C there doesn't stop it.
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn().map_err(|e| e.to_string())?;
    Ok(format!("started in the background (log: {})", log_file().display()))
}

/// `tabgate open`
pub fn open(port: u16) -> i32 {
    if running_version(port).is_none() {
        print!("Tabgate isn't running. Starting it… ");
        let _ = std::io::stdout().flush();
        match start_in_background() {
            Ok(how) => println!("{how}"),
            Err(e) => {
                println!();
                eprintln!("Could not start Tabgate: {e}");
                return 1;
            }
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while running_version(port).is_none() {
            if Instant::now() > deadline {
                eprintln!("Tabgate didn't come up. Look at the log: {}", log_file().display());
                return 1;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
    let url = format!("http://localhost:{port}/");
    println!("Opening {url}");
    crate::open_in_browser(&url);
    0
}

/// `tabgate status`
pub fn status(port: u16) -> i32 {
    match running_version(port) {
        Some(v) => {
            println!("Tabgate {v} is running on http://localhost:{port}/");
            if is_homebrew_install() {
                if let Some(brew) = brew() {
                    if let Ok(out) = Command::new(brew).args(["services", "info", "tabgate"]).output() {
                        let s = String::from_utf8_lossy(&out.stdout);
                        if s.contains("Loaded: true") || s.contains("Running: true") {
                            println!("Managed by Homebrew services.");
                        }
                    }
                }
            }
            0
        }
        None => {
            println!("Tabgate is not running. Start it with: tabgate open");
            1
        }
    }
}

/// `tabgate stop`
pub fn stop(port: u16) -> i32 {
    if running_version(port).is_none() {
        println!("Tabgate is not running.");
        return 0;
    }
    // A Homebrew service would just be restarted by launchd, so stop it through Homebrew.
    if is_homebrew_install() {
        if let Some(brew) = brew() {
            let _ = Command::new(brew)
                .args(["services", "stop", "tabgate"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    if running_version(port).is_some() {
        if let Some(pid) = std::fs::read_to_string(pid_file()).ok().and_then(|s| s.trim().parse::<u32>().ok()) {
            let _ = Command::new("kill").arg(pid.to_string()).status();
        }
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    while running_version(port).is_some() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    if running_version(port).is_some() {
        eprintln!("Tabgate is still running. If you started it with launchd, stop it there (or: brew services stop tabgate).");
        1
    } else {
        println!("Tabgate stopped.");
        0
    }
}
