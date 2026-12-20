//! RDCleanPath proxy: WebSocket (from the browser) <-> TCP/TLS (to the RDP server).
//!
//! 1. The page sends one RDCleanPath request: destination, auth token, and its X.224 Connection Request.
//! 2. We connect to the server, forward the X.224 request and read the X.224 Connection Confirm.
//! 3. If the server picked TLS/NLA, we do the TLS handshake (any certificate is accepted here; the page
//!    gets the certificate and binds CredSSP to it).
//! 4. We answer with the X.224 confirm + certificate, then relay bytes both ways until either side closes.

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use ironrdp_rdcleanpath::{DetectionResult, RDCleanPathErr, RDCleanPathMessage, RDCleanPathPdu};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

use crate::certs::{self, Check};
use crate::Shared;

/// Error codes in the implementation-specific range, read by session.js.
pub const ERR_CERT_UNKNOWN: u16 = 0x4001;
pub const ERR_CERT_CHANGED: u16 = 0x4002;
pub const ERR_NO_TLS: u16 = 0x4003;
pub const ERR_NOT_SAVED: u16 = 0x4004;

trait Stream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Stream for T {}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(12);

pub async fn run(mut ws: WebSocket, st: Shared) {
    match handshake(&mut ws, &st).await {
        Ok((server, label)) => {
            eprintln!("[tabgate] connected to {label}");
            relay(ws, server).await;
            eprintln!("[tabgate] closed {label}");
        }
        Err((pdu, msg)) => {
            eprintln!("[tabgate] connection failed: {msg}");
            if let Ok(bytes) = pdu.to_der() {
                let _ = ws.send(Message::Binary(bytes.into())).await;
            }
            let _ = ws.close().await;
        }
    }
}

fn err_pdu(code: u16) -> RDCleanPathPdu {
    RDCleanPathPdu {
        error: Some(RDCleanPathErr {
            error_code: code,
            http_status_code: None,
            wsa_last_error: None,
            tls_alert_code: None,
        }),
        ..RDCleanPathPdu::default()
    }
}

type HsError = (RDCleanPathPdu, String);

async fn handshake(ws: &mut WebSocket, st: &Shared) -> Result<(Box<dyn Stream>, String), HsError> {
    // 1. Read the RDCleanPath request (it may in theory span several WebSocket messages).
    let mut buf: Vec<u8> = Vec::new();
    let total = loop {
        match RDCleanPathPdu::detect(&buf) {
            DetectionResult::Detected { total_length, .. } if buf.len() >= total_length => break total_length,
            DetectionResult::Failed => {
                return Err((RDCleanPathPdu::new_general_error(), "not an RDCleanPath request".into()))
            }
            _ => {}
        }
        if buf.len() > 1024 * 1024 {
            return Err((RDCleanPathPdu::new_general_error(), "request too large".into()));
        }
        match tokio::time::timeout(Duration::from_secs(30), ws.recv()).await {
            Ok(Some(Ok(Message::Binary(b)))) => buf.extend_from_slice(&b),
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => {}
            _ => return Err((RDCleanPathPdu::new_general_error(), "browser closed before sending request".into())),
        }
    };

    let pdu = RDCleanPathPdu::from_der(&buf[..total])
        .map_err(|e| (RDCleanPathPdu::new_general_error(), format!("bad request: {e}")))?;
    let msg = pdu
        .into_message()
        .map_err(|e| (RDCleanPathPdu::new_general_error(), format!("bad request: {e}")))?;

    let RDCleanPathMessage::Request {
        destination,
        preconnection_blob,
        x224_connection_request,
        ..
    } = msg
    else {
        return Err((RDCleanPathPdu::new_general_error(), "unsupported request type".into()));
    };

    // The browser was already checked (paired cookie) when the WebSocket opened.

    // 2. Only servers saved in Tabgate.
    let (host, port) = split_host_port(&destination);
    let label = format!("{host}:{port}");
    if !st.store.lock().await.has_dest(&host, port) {
        return Err((err_pdu(ERR_NOT_SAVED), format!("{label}: not a saved connection")));
    }
    let tcp = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            let code = if e.kind() == std::io::ErrorKind::NotFound || e.to_string().contains("lookup") {
                ironrdp_rdcleanpath::DNS_RESOLUTION_FAILED_ERROR_CODE
            } else {
                ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE
            };
            return Err((err_pdu(code), format!("{label}: {e}")));
        }
        Err(_) => {
            return Err((
                err_pdu(ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE),
                format!("{label}: timed out"),
            ))
        }
    };
    let _ = tcp.set_nodelay(true);
    let server_addr = tcp.peer_addr().map(|a| a.to_string()).unwrap_or_else(|_| label.clone());
    let mut tcp = tcp;

    // 3. X.224 negotiation.
    let io = |e: std::io::Error| (err_pdu(ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE), format!("{label}: {e}"));
    if let Some(pcb) = preconnection_blob {
        tcp.write_all(pcb.as_bytes()).await.map_err(io)?;
    }
    tcp.write_all(x224_connection_request.as_bytes()).await.map_err(io)?;
    let confirm = tokio::time::timeout(CONNECT_TIMEOUT, read_tpkt(&mut tcp))
        .await
        .map_err(|_| (err_pdu(ironrdp_rdcleanpath::TARGET_UNREACHABLE_ERROR_CODE), format!("{label}: no X.224 reply")))?
        .map_err(io)?;

    // TPKT(4) + X.224 CC header(7) + optional RDP_NEG_RSP / RDP_NEG_FAILURE (8 bytes).
    let neg_type = confirm.get(11).copied();
    if neg_type == Some(0x03) {
        let pdu = RDCleanPathPdu::new_negotiation_error(confirm)
            .unwrap_or_else(|_| RDCleanPathPdu::new_general_error());
        return Err((pdu, format!("{label}: server refused the security protocol")));
    }
    let selected_protocol = if neg_type == Some(0x02) && confirm.len() >= 19 {
        u32::from_le_bytes([confirm[15], confirm[16], confirm[17], confirm[18]])
    } else {
        0
    };

    // 4. TLS unless the server chose Standard RDP Security (protocol 0).
    // Standard RDP Security (no TLS) has no certificate to check and weak encryption: refuse it.
    if selected_protocol == 0 {
        return Err((err_pdu(ERR_NO_TLS), format!("{label}: server only offers legacy RDP security (no TLS)")));
    }
    let (server, chain): (Box<dyn Stream>, Vec<Vec<u8>>) = {
        let connector = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .use_sni(false)
            .min_protocol_version(Some(native_tls::Protocol::Tlsv10))
            .build()
            .map_err(|e| (err_pdu(ironrdp_rdcleanpath::TLS_HANDSHAKE_FAILED_ERROR_CODE), e.to_string()))?;
        let connector = tokio_native_tls::TlsConnector::from(connector);
        let tls = tokio::time::timeout(CONNECT_TIMEOUT, connector.connect(&host, tcp))
            .await
            .map_err(|_| (err_pdu(ironrdp_rdcleanpath::TLS_HANDSHAKE_FAILED_ERROR_CODE), format!("{label}: TLS timed out")))?
            .map_err(|e| (err_pdu(ironrdp_rdcleanpath::TLS_HANDSHAKE_FAILED_ERROR_CODE), format!("{label}: TLS: {e}")))?;
        let leaf = tls
            .get_ref()
            .peer_certificate()
            .ok()
            .flatten()
            .and_then(|c| c.to_der().ok())
            .ok_or_else(|| {
                (
                    err_pdu(ironrdp_rdcleanpath::TLS_HANDSHAKE_FAILED_ERROR_CODE),
                    format!("{label}: server sent no certificate"),
                )
            })?;

        // The certificate must be one the person trusted. This happens before the page gets anything,
        // so no password is ever sent to an unknown or changed server.
        let fp = certs::fingerprint(&leaf);
        match st.certs.lock().await.check(&certs::key(&host, port), fp) {
            Check::Trusted => {}
            Check::Unknown => return Err((err_pdu(ERR_CERT_UNKNOWN), format!("{label}: new certificate, waiting for you to trust it"))),
            Check::Changed => return Err((err_pdu(ERR_CERT_CHANGED), format!("{label}: CERTIFICATE CHANGED since last time"))),
        }
        (Box::new(tls), vec![leaf])
    };

    // 5. Tell the page it can go on.
    let resp = RDCleanPathPdu::new_response(server_addr, confirm, chain)
        .and_then(|p| p.to_der())
        .map_err(|e| (RDCleanPathPdu::new_general_error(), e.to_string()))?;
    ws.send(Message::Binary(resp.into()))
        .await
        .map_err(|e| (RDCleanPathPdu::new_general_error(), e.to_string()))?;

    Ok((server, label))
}

fn split_host_port(dest: &str) -> (String, u16) {
    let dest = dest.trim();
    // [v6]:port
    if let Some(rest) = dest.strip_prefix('[') {
        if let Some((h, p)) = rest.split_once(']') {
            let port = p.trim_start_matches(':').parse().unwrap_or(3389);
            return (h.to_string(), port);
        }
    }
    match dest.rsplit_once(':') {
        Some((h, p)) if !h.contains(':') => (h.to_string(), p.parse().unwrap_or(3389)),
        _ => (dest.to_string(), 3389),
    }
}

async fn read_tpkt(s: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut head = [0u8; 4];
    s.read_exact(&mut head).await?;
    if head[0] != 3 {
        return Err(std::io::Error::other("not an RDP server (bad TPKT header)"));
    }
    let len = u16::from_be_bytes([head[2], head[3]]) as usize;
    if !(4..=8192).contains(&len) {
        return Err(std::io::Error::other("bad TPKT length"));
    }
    let mut out = head.to_vec();
    out.resize(len, 0);
    s.read_exact(&mut out[4..]).await?;
    Ok(out)
}

async fn relay(ws: WebSocket, server: Box<dyn Stream>) {
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (mut srv_rx, mut srv_tx) = tokio::io::split(server);

    let up = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            match msg {
                Message::Binary(b) => {
                    if srv_tx.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = srv_tx.shutdown().await;
    };

    let down = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match srv_rx.read(&mut buf).await {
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
}

#[cfg(test)]
mod tests {
    use super::split_host_port;

    #[test]
    fn host_port() {
        assert_eq!(split_host_port("10.0.0.1:3390"), ("10.0.0.1".into(), 3390));
        assert_eq!(split_host_port("server.local"), ("server.local".into(), 3389));
        assert_eq!(split_host_port("[::1]:3389"), ("::1".into(), 3389));
        assert_eq!(split_host_port("fe80::1"), ("fe80::1".into(), 3389));
    }
}
