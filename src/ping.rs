//! Server list ping ("is the server up, what version, how many players").

use std::time::{Duration, Instant};

use anyhow::{Context, anyhow};
use azalea::protocol::address::{ResolvedAddr, ServerAddr};

use crate::config::ProxyEntry;

#[derive(Clone, Debug)]
pub struct PingInfo {
    pub version: String,
    pub protocol: i32,
    pub online: i32,
    pub max: i32,
    pub motd: String,
    pub latency: Duration,
}

impl PingInfo {
    pub fn compatible(&self) -> bool {
        self.protocol == crate::PROTOCOL_VERSION
    }

    pub fn summary(&self) -> String {
        let mut s = format!(
            "{} · {}/{} players · {} ms",
            self.version,
            self.online,
            self.max,
            self.latency.as_millis()
        );
        if !self.motd.trim().is_empty() {
            s.push_str(&format!(" · {}", self.motd.trim().replace('\n', " / ")));
        }
        if !self.compatible() {
            s.push_str(&format!(
                " — protocol {} differs from Basalt's {} ({}); joining may fail unless the server supports multiple versions (e.g. ViaVersion)",
                self.protocol,
                crate::PROTOCOL_VERSION,
                crate::MC_VERSION
            ));
        }
        s
    }
}

/// Resolve a server address (SRV records, then A/AAAA). Falls back to the
/// operating system's resolver for names Azalea's DNS client can't see
/// (hosts file entries, LAN computer names).
pub async fn resolve_server(server: &str) -> anyhow::Result<ResolvedAddr> {
    let server = server.trim();
    let addr = ServerAddr::try_from(server)
        .map_err(|_| anyhow!("invalid server address `{server}` (use host or host:port)"))?;
    let dns_error = match ResolvedAddr::new(addr.clone()).await {
        Ok(resolved) => return Ok(resolved),
        Err(e) => e,
    };
    let system = tokio::net::lookup_host((addr.host.as_str(), addr.port))
        .await
        .ok()
        .and_then(|found| {
            let found: Vec<_> = found.collect();
            found
                .iter()
                .find(|a| a.is_ipv4())
                .or(found.first())
                .copied()
        });
    match system {
        Some(socket) => Ok(ResolvedAddr {
            server: addr,
            socket,
        }),
        None => {
            let reason = dns_error.to_string();
            let reason = if reason.contains("no records found") || reason.contains("NXDomain") {
                "no such host (check the address)".to_owned()
            } else {
                reason
            };
            anyhow::bail!("couldn't resolve `{server}`: {reason}")
        }
    }
}

/// Ping a server, optionally through a proxy.
pub async fn ping(server: &str, proxy: Option<&ProxyEntry>) -> anyhow::Result<PingInfo> {
    let server = server.trim();
    let resolved = resolve_server(server).await?;
    let proxy = match proxy {
        Some(p) => Some(
            crate::proxy::azalea_proxy(p)
                .await
                .context("setting up the proxy")?,
        ),
        None => None,
    };
    let start = Instant::now();
    let fut = async {
        match proxy {
            Some(p) => azalea::ping::ping_server_with_proxy(&resolved, p).await,
            None => azalea::ping::ping_server(&resolved).await,
        }
    };
    let res = tokio::time::timeout(Duration::from_secs(12), fut)
        .await
        .map_err(|_| anyhow!("the server didn't answer within 12s"))?
        .map_err(|e| anyhow!("ping failed: {e}"))?;
    Ok(PingInfo {
        version: res.version.name.clone(),
        protocol: res.version.protocol,
        online: res.players.online,
        max: res.players.max,
        motd: crate::chat::plain(&res.description),
        latency: start.elapsed(),
    })
}
