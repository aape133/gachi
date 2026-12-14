//! WebSocket client for the connection server (Cloudflare Worker).
//!
//! The server setting may be `https://…`, `wss://…`, `ws://…` or a plain `host[:port]`
//! (e.g. `gachi.you.workers.dev`). Plain addresses use TLS unless they point at this
//! computer (local `wrangler dev`): passwords travel over this connection.

use futures_util::{SinkExt, StreamExt};
use gachi_proto::signal::{FromWorker, ToWorker};
use std::time::Duration;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

/// Keepalive: the server answers "ping" with "pong" without waking up. Every 5 s: a
/// connection that died on the way (a router that forgot it: seen ten times in an hour on
/// one network) is only noticed when we next send on it, and until then the host is not
/// reached by anyone asking to join. At 20 s that was up to 20 s of "the host does not
/// answer"; the server noticed such a connection 17 minutes later.
const KEEPALIVE: Duration = Duration::from_secs(5);

/// How long a connection we are done with may take to finish closing.
pub const CLOSE_WAIT: Duration = Duration::from_millis(1500);

/// Where the connection server is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// `host[:port]`
    pub host_port: String,
    pub secure: bool,
}

impl Endpoint {
    pub fn parse(server: &str) -> Endpoint {
        let server = server.trim();
        let (scheme, rest) = match server.split_once("://") {
            Some((s, r)) => (Some(s.to_ascii_lowercase()), r),
            None => (None, server),
        };
        let host_port = rest.split('/').next().unwrap_or(rest).to_string();
        let secure = match scheme.as_deref() {
            Some("wss" | "https") => true,
            Some(_) => false,
            None => !is_this_computer(&host_port),
        };
        Endpoint { host_port, secure }
    }

    fn ws(&self, path: &str) -> String {
        format!(
            "{}://{}{path}",
            if self.secure { "wss" } else { "ws" },
            self.host_port
        )
    }

    /// Host connection: a new code, or reopen / take over `code`.
    pub fn host_url(&self, code: Option<&str>) -> String {
        match code {
            Some(c) => self.ws(&format!("/ws/host?code={c}")),
            None => self.ws("/ws/host"),
        }
    }

    /// Open rooms on our network (`lan`: our private /24, e.g. "192.168.0"; `gw`: what
    /// devices behind our router have in common, see `gachi_net::router_key`).
    pub fn nearby_url(&self, lan: Option<&str>, gw: Option<&str>) -> String {
        let query: Vec<String> = [("lan", lan), ("gw", gw)]
            .into_iter()
            .filter_map(|(k, v)| Some(format!("{k}={}", v?)))
            .collect();
        if query.is_empty() {
            self.ws("/ws/nearby")
        } else {
            self.ws(&format!("/ws/nearby?{}", query.join("&")))
        }
    }

    /// Newcomer connection for `code`.
    pub fn join_url(&self, code: &str) -> String {
        self.ws(&format!("/ws/join/{code}"))
    }

    /// Plain `ws://` to another machine: passwords would be readable on the way.
    pub fn insecure_remote(&self) -> bool {
        !self.secure && !is_this_computer(&self.host_port)
    }
}

fn is_this_computer(host_port: &str) -> bool {
    let host = match host_port.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host_port.rsplit_once(':').map_or(host_port, |(h, _)| h),
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// TLS settings for wss:// (`None`: tungstenite tries on its own).
fn tls() -> Option<tokio_tungstenite::Connector> {
    tls_config().map(tokio_tungstenite::Connector::Rustls)
}

/// The TLS settings, built once (also what the update check's HTTPS request uses).
pub fn tls_config() -> Option<std::sync::Arc<rustls::ClientConfig>> {
    use rustls_platform_verifier::BuilderVerifierExt;
    static CFG: std::sync::OnceLock<Option<std::sync::Arc<rustls::ClientConfig>>> =
        std::sync::OnceLock::new();
    CFG.get_or_init(|| {
        // the provider by name: aws-lc-rs, the one rustls is built with here (see Cargo.toml).
        // Its key exchange offers X25519MLKEM768 first (post-quantum, with X25519 inside it)
        // and X25519 alone to a server without it, so what goes to the connection server
        // cannot be kept and read once a quantum computer exists. (The sound between players
        // has keys of its own, X25519 with ML-KEM: see gachi-net.)
        let provider = std::sync::Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        // The server's certificate is checked by the system, as rustls advises for clients
        // (Windows: CertGetCertificateChain with its SSL policy): the roots it trusts and
        // those it fetches when first needed, a company's own, what it has stopped trusting,
        // and whether the server's certificate was revoked, where that can be told (not
        // knowing does not refuse). Reading the store's roots for webpki, as before, saw
        // only the roots already there and none of the system's distrust.
        let cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .with_platform_verifier()
            .ok()?
            .with_no_client_auth();
        Some(std::sync::Arc::new(cfg))
    })
    .clone()
}

/// Opens a WebSocket to `url`, trying once more if the first try fails quickly (a brief
/// network or DNS hiccup). Dropping the sender closes the connection.
pub async fn connect(
    url: &str,
) -> Result<(UnboundedSender<ToWorker>, UnboundedReceiver<FromWorker>), String> {
    let t = std::time::Instant::now();
    match connect_once(url).await {
        Err(e) if t.elapsed() < Duration::from_secs(3) => {
            tracing::info!("connection server: {e}; trying again");
            tokio::time::sleep(Duration::from_millis(400)).await;
            connect_once(url).await
        }
        r => r,
    }
}

async fn connect_once(
    url: &str,
) -> Result<(UnboundedSender<ToWorker>, UnboundedReceiver<FromWorker>), String> {
    // no Nagle: our messages are small and each one waits for an answer
    let connecting = tokio_tungstenite::connect_async_tls_with_config(url, None, true, tls());
    let (ws, _) = tokio::time::timeout(Duration::from_secs(8), connecting)
        .await
        .map_err(|_| gachi_lang::tr!("net.timed_out"))?
        .map_err(|e| e.to_string())?;
    let (mut sink, mut stream) = ws.split();
    let (out_tx, mut out_rx) = unbounded_channel::<ToWorker>();
    let (in_tx, in_rx) = unbounded_channel::<FromWorker>();

    tauri::async_runtime::spawn(async move {
        // say something right away. A connection on which we never send anything (a nearby
        // lookup, a join that is refused before it asks) is counted by the server's host as
        // one that broke off, however properly it is closed afterwards; one keepalive is
        // enough to make it an ordinary connection (measured against the live server)
        if sink.send(Message::Text("ping".into())).await.is_err() {
            return;
        }
        let mut keepalive = tokio::time::interval(KEEPALIVE);
        keepalive.tick().await;
        loop {
            tokio::select! {
                msg = out_rx.recv() => {
                    let Some(msg) = msg else { break };
                    let text = serde_json::to_string(&msg).expect("ToWorker serializes");
                    if sink.send(Message::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                _ = keepalive.tick() => {
                    if sink.send(Message::Text("ping".into())).await.is_err() {
                        return;
                    }
                }
            }
        }
        let _ = sink.close().await;
    });

    tauri::async_runtime::spawn(async move {
        // a dead link (no pong for two keepalive rounds) ends the stream too
        while let Ok(Some(Ok(msg))) =
            tokio::time::timeout(KEEPALIVE * 2 + Duration::from_secs(5), stream.next()).await
        {
            let Message::Text(text) = msg else { continue };
            if text == "pong" {
                continue;
            }
            match serde_json::from_str::<FromWorker>(&text) {
                Ok(m) => {
                    if in_tx.send(m).is_err() {
                        break;
                    }
                }
                Err(e) => tracing::warn!("bad server message: {e}"),
            }
        }
        // nobody is listening any more: stay a moment longer so that the close is answered
        // (ours by the server, or the server's by us) and the connection ends as a closed
        // one, not as a broken one
        let _ = tokio::time::timeout(CLOSE_WAIT, async {
            while let Some(Ok(_)) = stream.next().await {}
        })
        .await;
    });

    Ok((out_tx, in_rx))
}

#[cfg(test)]
mod tests;
