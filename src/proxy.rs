//! Proxy support.
//!
//! Azalea connects through SOCKS5 natively. SOCKS4 and HTTP (CONNECT) proxies
//! are supported through a tiny local bridge: Basalt listens on a random
//! localhost port as a SOCKS5 server and tunnels each connection through the
//! real proxy. The same path is used for Mojang's session server request, so
//! every proxy type works for both.

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::LazyLock,
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use parking_lot::Mutex;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};
use uuid::Uuid;

use crate::config::{ProxyEntry, ProxyKind};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

// ---------------------------------------------------------------------------
// Parsing
// ---------------------------------------------------------------------------

/// Parse one proxy from text. Accepted formats:
///
/// - `socks5://user:pass@host:port` (also `socks4://`, `http://`, `https://`)
/// - `user:pass@host:port`
/// - `host:port`
/// - `host:port:user:pass`
///
/// `default_kind` is used when the line has no scheme.
pub fn parse_proxy_line(line: &str, default_kind: ProxyKind) -> anyhow::Result<ProxyEntry> {
    let mut rest = line.trim();
    if rest.is_empty() {
        bail!("empty line");
    }
    let mut kind = default_kind;
    if let Some((scheme, after)) = rest.split_once("://") {
        kind = match scheme.to_ascii_lowercase().as_str() {
            "socks5" | "socks5h" | "socks" => ProxyKind::Socks5,
            "socks4" | "socks4a" => ProxyKind::Socks4,
            "http" | "https" => ProxyKind::Http,
            other => bail!("unknown proxy type `{other}`"),
        };
        rest = after;
    }
    rest = rest.trim_end_matches('/');

    let (mut username, mut password) = (String::new(), String::new());
    let hostport;
    if let Some((auth, hp)) = rest.rsplit_once('@') {
        let (u, p) = auth.split_once(':').unwrap_or((auth, ""));
        username = percent_decode(u);
        password = percent_decode(p);
        hostport = hp;
    } else {
        let parts: Vec<&str> = rest.split(':').collect();
        match parts.len() {
            2 => hostport = rest,
            4 => {
                username = parts[2].to_owned();
                password = parts[3].to_owned();
                // re-join host:port
                let idx = parts[0].len() + 1 + parts[1].len();
                hostport = &rest[..idx];
            }
            _ => bail!("expected host:port, host:port:user:pass or user:pass@host:port"),
        }
    }
    let (host, port) = split_host_port(hostport)?;
    Ok(ProxyEntry {
        id: Uuid::new_v4(),
        name: String::new(),
        kind,
        host,
        port,
        username,
        password,
        last_test: None,
        last_ok: None,
    })
}

fn split_host_port(s: &str) -> anyhow::Result<(String, u16)> {
    // [ipv6]:port
    if let Some(rest) = s.strip_prefix('[') {
        let (host, port) = rest
            .split_once("]:")
            .ok_or_else(|| anyhow!("invalid IPv6 proxy address"))?;
        let port: u16 = port.parse().context("invalid port")?;
        return Ok((host.to_owned(), port));
    }
    let (host, port) = s
        .rsplit_once(':')
        .ok_or_else(|| anyhow!("missing port in `{s}`"))?;
    if host.is_empty() {
        bail!("missing host");
    }
    let port: u16 = port
        .trim()
        .parse()
        .with_context(|| format!("invalid port `{port}`"))?;
    if port == 0 {
        bail!("port can't be 0");
    }
    Ok((host.trim().to_owned(), port))
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Using proxies
// ---------------------------------------------------------------------------

async fn resolve(host: &str, port: u16) -> anyhow::Result<SocketAddr> {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let mut addrs = tokio::net::lookup_host((host, port))
        .await
        .with_context(|| format!("couldn't resolve proxy host `{host}`"))?;
    // prefer IPv4, it's what most proxy providers expect
    let all: Vec<SocketAddr> = addrs.by_ref().collect();
    all.iter()
        .find(|a| a.is_ipv4())
        .or(all.first())
        .copied()
        .ok_or_else(|| anyhow!("proxy host `{host}` has no addresses"))
}

/// Get the SOCKS5 proxy Azalea should use for this entry.
pub async fn azalea_proxy(entry: &ProxyEntry) -> anyhow::Result<azalea::protocol::connect::Proxy> {
    use azalea::protocol::connect::Proxy;
    match entry.kind {
        ProxyKind::Socks5 => {
            let addr = resolve(&entry.host, entry.port).await?;
            let auth = (!entry.username.is_empty()).then(|| {
                socks5_impl::protocol::UserKey::new(entry.username.clone(), entry.password.clone())
            });
            Ok(Proxy::new(addr, auth))
        }
        ProxyKind::Socks4 | ProxyKind::Http => {
            let b = bridge_for(entry).await?;
            Ok(Proxy::new(
                b.addr,
                Some(socks5_impl::protocol::UserKey::new(b.user, b.pass)),
            ))
        }
    }
}

/// A proxy URL for HTTP requests made with reqwest (Microsoft login etc.).
pub async fn reqwest_proxy_url(entry: &ProxyEntry) -> anyhow::Result<String> {
    let auth = if entry.username.is_empty() {
        String::new()
    } else {
        format!(
            "{}:{}@",
            percent_encode(&entry.username),
            percent_encode(&entry.password)
        )
    };
    let host = if entry.host.contains(':') {
        format!("[{}]", entry.host)
    } else {
        entry.host.clone()
    };
    Ok(match entry.kind {
        ProxyKind::Socks5 => format!("socks5h://{auth}{host}:{}", entry.port),
        ProxyKind::Http => format!("http://{auth}{host}:{}", entry.port),
        ProxyKind::Socks4 => {
            let b = bridge_for(entry).await?;
            format!("socks5h://{}:{}@{}", b.user, b.pass, b.addr)
        }
    })
}

/// Open a TCP connection to `target_host:target_port` through the proxy.
pub async fn connect_through(
    entry: &ProxyEntry,
    target_host: &str,
    target_port: u16,
) -> anyhow::Result<TcpStream> {
    let proxy_addr = resolve(&entry.host, entry.port).await?;
    let fut = async {
        let mut stream = TcpStream::connect(proxy_addr)
            .await
            .with_context(|| format!("couldn't connect to the proxy at {proxy_addr}"))?;
        stream.set_nodelay(true).ok();
        match entry.kind {
            ProxyKind::Socks5 => {
                socks5_handshake(&mut stream, entry, target_host, target_port).await?
            }
            ProxyKind::Socks4 => {
                socks4_handshake(&mut stream, entry, target_host, target_port).await?
            }
            ProxyKind::Http => http_connect(&mut stream, entry, target_host, target_port).await?,
        }
        anyhow::Ok(stream)
    };
    tokio::time::timeout(CONNECT_TIMEOUT, fut)
        .await
        .map_err(|_| {
            anyhow!(
                "the proxy didn't respond within {}s",
                CONNECT_TIMEOUT.as_secs()
            )
        })?
}

/// Check that a proxy works by tunnelling to `target` (host:port). Returns
/// how long the tunnel took to set up.
pub async fn test_proxy(entry: &ProxyEntry, target: &str) -> anyhow::Result<Duration> {
    let (host, port) = split_host_port(target).unwrap_or_else(|_| (target.to_owned(), 25565));
    let start = Instant::now();
    let _stream = connect_through(entry, &host, port).await?;
    Ok(start.elapsed())
}

async fn socks5_handshake(
    stream: &mut TcpStream,
    entry: &ProxyEntry,
    host: &str,
    port: u16,
) -> anyhow::Result<()> {
    let with_auth = !entry.username.is_empty();
    if with_auth {
        stream.write_all(&[5, 2, 0x00, 0x02]).await?;
    } else {
        stream.write_all(&[5, 1, 0x00]).await?;
    }
    let mut resp = [0u8; 2];
    stream
        .read_exact(&mut resp)
        .await
        .context("proxy closed the connection")?;
    if resp[0] != 5 {
        bail!("not a SOCKS5 proxy (bad greeting reply)");
    }
    match resp[1] {
        0x00 => {}
        0x02 => {
            let user = entry.username.as_bytes();
            let pass = entry.password.as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                bail!("proxy username/password too long");
            }
            let mut msg = vec![1, user.len() as u8];
            msg.extend_from_slice(user);
            msg.push(pass.len() as u8);
            msg.extend_from_slice(pass);
            stream.write_all(&msg).await?;
            let mut r = [0u8; 2];
            stream.read_exact(&mut r).await?;
            if r[1] != 0 {
                bail!("the proxy rejected the username/password");
            }
        }
        0xFF => bail!("the proxy requires authentication (or rejected the offered methods)"),
        m => bail!("the proxy picked an unsupported auth method {m}"),
    }
    // CONNECT
    let mut req = vec![5, 1, 0];
    push_socks5_addr(&mut req, host, port)?;
    stream.write_all(&req).await?;
    let mut head = [0u8; 4];
    stream.read_exact(&mut head).await?;
    if head[1] != 0 {
        bail!("SOCKS5 connect failed: {}", socks5_error(head[1]));
    }
    // read and discard the bound address
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            len[0] as usize
        }
        t => bail!("bad SOCKS5 reply address type {t}"),
    };
    let mut buf = vec![0u8; skip + 2];
    stream.read_exact(&mut buf).await?;
    Ok(())
}

fn push_socks5_addr(buf: &mut Vec<u8>, host: &str, port: u16) -> anyhow::Result<()> {
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => {
            buf.push(1);
            buf.extend_from_slice(&ip.octets());
        }
        Ok(IpAddr::V6(ip)) => {
            buf.push(4);
            buf.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            let h = host.as_bytes();
            if h.len() > 255 {
                bail!("hostname too long");
            }
            buf.push(3);
            buf.push(h.len() as u8);
            buf.extend_from_slice(h);
        }
    }
    buf.extend_from_slice(&port.to_be_bytes());
    Ok(())
}

fn socks5_error(code: u8) -> &'static str {
    match code {
        1 => "general failure",
        2 => "connection not allowed by ruleset",
        3 => "network unreachable",
        4 => "host unreachable",
        5 => "connection refused",
        6 => "TTL expired",
        7 => "command not supported",
        8 => "address type not supported",
        _ => "unknown error",
    }
}

async fn socks4_handshake(
    stream: &mut TcpStream,
    entry: &ProxyEntry,
    host: &str,
    port: u16,
) -> anyhow::Result<()> {
    let mut req = vec![4, 1];
    req.extend_from_slice(&port.to_be_bytes());
    let ipv4 = host.parse::<std::net::Ipv4Addr>().ok();
    match ipv4 {
        Some(ip) => req.extend_from_slice(&ip.octets()),
        None => req.extend_from_slice(&[0, 0, 0, 1]), // SOCKS4a: let the proxy resolve
    }
    req.extend_from_slice(entry.username.as_bytes());
    req.push(0);
    if ipv4.is_none() {
        req.extend_from_slice(host.as_bytes());
        req.push(0);
    }
    stream.write_all(&req).await?;
    let mut resp = [0u8; 8];
    stream
        .read_exact(&mut resp)
        .await
        .context("proxy closed the connection")?;
    match resp[1] {
        0x5A => Ok(()),
        0x5B => bail!("SOCKS4 request rejected or failed"),
        0x5C => bail!("SOCKS4 request failed: the proxy couldn't reach identd"),
        0x5D => bail!("SOCKS4 request rejected: identd user mismatch"),
        c => bail!("not a SOCKS4 proxy (reply code {c:#x})"),
    }
}

async fn http_connect(
    stream: &mut TcpStream,
    entry: &ProxyEntry,
    host: &str,
    port: u16,
) -> anyhow::Result<()> {
    let target = if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };
    let mut req =
        format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Connection: Keep-Alive\r\n");
    if !entry.username.is_empty() {
        let token = B64.encode(format!("{}:{}", entry.username, entry.password));
        req.push_str(&format!("Proxy-Authorization: Basic {token}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).await?;

    // Read the response headers one byte at a time so we don't swallow any
    // tunnelled bytes that follow them.
    let mut head = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            bail!("the HTTP proxy closed the connection");
        }
        head.push(byte[0]);
        if head.len() > 16 * 1024 {
            bail!("the HTTP proxy sent an oversized response");
        }
    }
    let text = String::from_utf8_lossy(&head);
    let status_line = text.lines().next().unwrap_or_default();
    let code: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| anyhow!("not an HTTP proxy (got `{status_line}`)"))?;
    match code {
        200..=299 => Ok(()),
        407 => bail!("the HTTP proxy needs a (different) username/password (407)"),
        _ => bail!("the HTTP proxy refused the tunnel: {status_line}"),
    }
}

// ---------------------------------------------------------------------------
// Local SOCKS5 bridge for SOCKS4 / HTTP proxies
// ---------------------------------------------------------------------------

/// Bridges keyed by everything that identifies the upstream proxy, so editing
/// a proxy starts a new bridge instead of reusing a stale one.
static BRIDGES: LazyLock<Mutex<HashMap<String, Bridge>>> = LazyLock::new(Default::default);

/// A running local bridge. It only accepts clients that know its random
/// username/password, so other programs on the PC can't use it to reach the
/// upstream proxy.
#[derive(Clone)]
struct Bridge {
    addr: SocketAddr,
    user: String,
    pass: String,
}

fn random_token() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..24)
        .map(|_| {
            let n: u8 = rng.random_range(0..62);
            match n {
                0..=9 => (b'0' + n) as char,
                10..=35 => (b'a' + n - 10) as char,
                _ => (b'A' + n - 36) as char,
            }
        })
        .collect()
}

fn bridge_key(entry: &ProxyEntry) -> String {
    format!(
        "{}|{}|{}|{}|{}",
        entry.kind.scheme(),
        entry.host,
        entry.port,
        entry.username,
        entry.password
    )
}

async fn bridge_for(entry: &ProxyEntry) -> anyhow::Result<Bridge> {
    let key = bridge_key(entry);
    if let Some(b) = BRIDGES.lock().get(&key) {
        return Ok(b.clone());
    }
    let listener = crate::runtime::handle()
        .spawn(async { TcpListener::bind(("127.0.0.1", 0)).await })
        .await
        .context("couldn't start the local proxy bridge")?
        .context("couldn't start the local proxy bridge")?;
    let bridge = Bridge {
        addr: listener.local_addr()?,
        user: random_token(),
        pass: random_token(),
    };
    let upstream = entry.clone();
    let creds = (bridge.user.clone(), bridge.pass.clone());
    // the listener lives on the shared runtime so it outlives the bot that
    // happened to create it
    crate::runtime::handle().spawn(async move {
        loop {
            let client = match listener.accept().await {
                Ok((client, _)) => client,
                Err(e) => {
                    tracing::debug!("proxy bridge accept failed: {e}");
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            let upstream = upstream.clone();
            let creds = creds.clone();
            tokio::spawn(async move {
                if let Err(e) = serve_bridge_client(client, &upstream, &creds).await {
                    tracing::debug!("proxy bridge connection failed: {e:#}");
                }
            });
        }
    });
    tracing::info!(
        "started local bridge {} for {}",
        bridge.addr,
        entry.display_name()
    );
    BRIDGES.lock().insert(key, bridge.clone());
    Ok(bridge)
}

async fn serve_bridge_client(
    mut client: TcpStream,
    upstream: &ProxyEntry,
    creds: &(String, String),
) -> anyhow::Result<()> {
    client.set_nodelay(true).ok();
    // greeting: require username/password auth (method 2)
    let mut head = [0u8; 2];
    client.read_exact(&mut head).await?;
    if head[0] != 5 {
        bail!("bridge: client isn't speaking SOCKS5");
    }
    let mut methods = vec![0u8; head[1] as usize];
    client.read_exact(&mut methods).await?;
    if !methods.contains(&2) {
        client.write_all(&[5, 0xFF]).await?;
        bail!("bridge: client didn't offer username/password auth");
    }
    client.write_all(&[5, 2]).await?;
    let mut ver_ulen = [0u8; 2];
    client.read_exact(&mut ver_ulen).await?;
    let mut user = vec![0u8; ver_ulen[1] as usize];
    client.read_exact(&mut user).await?;
    let mut plen = [0u8; 1];
    client.read_exact(&mut plen).await?;
    let mut pass = vec![0u8; plen[0] as usize];
    client.read_exact(&mut pass).await?;
    if user != creds.0.as_bytes() || pass != creds.1.as_bytes() {
        client.write_all(&[1, 1]).await?;
        bail!("bridge: wrong credentials");
    }
    client.write_all(&[1, 0]).await?;

    // request
    let mut req = [0u8; 4];
    client.read_exact(&mut req).await?;
    if req[1] != 1 {
        client.write_all(&[5, 7, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
        bail!("bridge: only CONNECT is supported");
    }
    let host = match req[3] {
        1 => {
            let mut b = [0u8; 4];
            client.read_exact(&mut b).await?;
            std::net::Ipv4Addr::from(b).to_string()
        }
        4 => {
            let mut b = [0u8; 16];
            client.read_exact(&mut b).await?;
            std::net::Ipv6Addr::from(b).to_string()
        }
        3 => {
            let mut len = [0u8; 1];
            client.read_exact(&mut len).await?;
            let mut b = vec![0u8; len[0] as usize];
            client.read_exact(&mut b).await?;
            String::from_utf8_lossy(&b).into_owned()
        }
        t => bail!("bridge: bad address type {t}"),
    };
    let mut port = [0u8; 2];
    client.read_exact(&mut port).await?;
    let port = u16::from_be_bytes(port);

    match connect_through(upstream, &host, port).await {
        Ok(mut remote) => {
            client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
            let _ = tokio::io::copy_bidirectional(&mut client, &mut remote).await;
            Ok(())
        }
        Err(e) => {
            LAST_BRIDGE_ERROR
                .lock()
                .insert(bridge_key(upstream), (format!("{e:#}"), Instant::now()));
            let _ = client.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
            Err(e)
        }
    }
}

/// The real reason the last tunnel through a bridged (SOCKS4/HTTP) proxy
/// failed. Azalea only sees "connection refused" from the local bridge.
static LAST_BRIDGE_ERROR: LazyLock<Mutex<HashMap<String, (String, Instant)>>> =
    LazyLock::new(Default::default);

fn recent_bridge_error(entry: &ProxyEntry) -> Option<String> {
    LAST_BRIDGE_ERROR
        .lock()
        .get(&bridge_key(entry))
        .filter(|(_, at)| at.elapsed() < Duration::from_secs(30))
        .map(|(e, _)| e.clone())
}

/// Turn a low level connection error into something a person can act on.
pub fn explain_connection_error(err: &str, proxy: Option<&ProxyEntry>) -> String {
    if let Some(p) = proxy {
        let name = p.display_name();
        if matches!(p.kind, ProxyKind::Socks4 | ProxyKind::Http)
            && let Some(real) = recent_bridge_error(p)
        {
            return format!("Proxy {name}: {real}");
        }
        let lower = err.to_lowercase();
        if lower.contains("authentication") || lower.contains("auth method") {
            return format!("Proxy {name} rejected the username/password ({err})");
        }
        if lower.contains("connection refused") && !lower.contains("reply::") {
            return format!("Couldn't reach the proxy {name} ({err})");
        }
        if lower.contains("reply::") {
            return format!("Proxy {name} couldn't connect to the server ({err})");
        }
    }
    err.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_formats() {
        let p = parse_proxy_line("socks5://user:p%40ss@1.2.3.4:1080", ProxyKind::Http).unwrap();
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!((p.host.as_str(), p.port), ("1.2.3.4", 1080));
        assert_eq!((p.username.as_str(), p.password.as_str()), ("user", "p@ss"));

        let p = parse_proxy_line("proxy.example.com:8080", ProxyKind::Http).unwrap();
        assert_eq!(p.kind, ProxyKind::Http);
        assert_eq!(p.port, 8080);
        assert!(p.username.is_empty());

        let p = parse_proxy_line("10.0.0.1:9050:bob:secret", ProxyKind::Socks5).unwrap();
        assert_eq!((p.host.as_str(), p.port), ("10.0.0.1", 9050));
        assert_eq!(
            (p.username.as_str(), p.password.as_str()),
            ("bob", "secret")
        );

        let p = parse_proxy_line("bob:secret@10.0.0.1:9050", ProxyKind::Socks4).unwrap();
        assert_eq!(p.kind, ProxyKind::Socks4);
        assert_eq!(p.username, "bob");

        assert!(parse_proxy_line("nonsense", ProxyKind::Socks5).is_err());
        assert!(parse_proxy_line("ftp://a:1", ProxyKind::Socks5).is_err());
        assert!(parse_proxy_line("host:0", ProxyKind::Socks5).is_err());
    }

    #[test]
    fn encode_roundtrip() {
        assert_eq!(percent_decode(&percent_encode("a b@c:d%")), "a b@c:d%");
    }
}
