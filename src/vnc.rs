//! VNC relay: WebSocket (noVNC in the tab) <-> TCP (VNC server).
//!
//! The VNC protocol itself, including sign-in (VNC password, Apple Remote Desktop / macOS Screen Sharing,
//! RSA-AES), runs in the page. The helper only connects to the saved connection's host and port, chosen
//! by connection id, so a page can't make it connect anywhere else.

use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::Shared;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

/// Close codes the page reads (4000–4999 are free for applications).
pub const CLOSE_NOT_SAVED: u16 = 4004;
pub const CLOSE_UNREACHABLE: u16 = 4010;

async fn close_with(mut ws: WebSocket, code: u16, reason: String) {
    let _ = ws
        .send(Message::Close(Some(CloseFrame { code, reason: reason.into() })))
        .await;
}

pub async fn run(ws: WebSocket, st: Shared, id: String) {
    let conn = st.store.lock().await.get(&id).cloned();
    let Some(conn) = conn.filter(|c| c.kind == "vnc") else {
        close_with(ws, CLOSE_NOT_SAVED, "not a saved VNC connection".into()).await;
        return;
    };
    let label = format!("{}:{}", conn.host, conn.port);

    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((conn.host.as_str(), conn.port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            eprintln!("[tabgate] vnc {label}: {e}");
            close_with(ws, CLOSE_UNREACHABLE, e.to_string().chars().take(100).collect()).await;
            return;
        }
        Err(_) => {
            eprintln!("[tabgate] vnc {label}: timed out");
            close_with(ws, CLOSE_UNREACHABLE, "timed out".into()).await;
            return;
        }
    };
    let _ = tcp.set_nodelay(true);
    eprintln!("[tabgate] vnc connected to {label}");

    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut tcp_rx, mut tcp_tx) = tcp.into_split();

    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(b) => {
                    if tcp_tx.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = tcp_tx.shutdown().await;
    };
    let down = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match tcp_rx.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if ws_tx.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                        break;
                    }
                }
            }
        }
        let _ = ws_tx.close().await;
    };
    tokio::select! {
        _ = up => {},
        _ = down => {},
    }
    eprintln!("[tabgate] vnc closed {label}");
}
