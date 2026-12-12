//! Microsoft → Xbox Live → Minecraft authentication.
//!
//! Supports both login.live.com clients (official launcher, Xbox app,
//! Nintendo Switch) and Azure app registrations (login.microsoftonline.com).

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, anyhow, bail};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::Deserialize;
use serde_json::json;
use uuid::Uuid;

use crate::config::{MsClient, MsFlavor};

const USER_AGENT: &str = concat!("Basalt/", env!("CARGO_PKG_VERSION"));

/// The web endpoints used for logging in. They only change in tests, which
/// point them at a local mock server.
#[derive(Clone, Debug)]
pub struct Endpoints {
    pub live_connect: String,
    pub live_token: String,
    /// The OAuth authorize page (used by the email/password and cookie
    /// sign-in flows, which drive the same page a browser would).
    pub live_authorize: String,
    /// Where a successful authorize redirects, carrying the `code`.
    pub live_redirect: String,
    pub azure_devicecode: String,
    pub azure_token: String,
    pub xbox_user: String,
    pub xsts: String,
    pub mc_login: String,
    pub mc_profile: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            live_connect: "https://login.live.com/oauth20_connect.srf".into(),
            live_token: "https://login.live.com/oauth20_token.srf".into(),
            live_authorize: "https://login.live.com/oauth20_authorize.srf".into(),
            live_redirect: "https://login.live.com/oauth20_desktop.srf".into(),
            azure_devicecode: "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode"
                .into(),
            azure_token: "https://login.microsoftonline.com/consumers/oauth2/v2.0/token".into(),
            xbox_user: "https://user.auth.xboxlive.com/user/authenticate".into(),
            xsts: "https://xsts.auth.xboxlive.com/xsts/authorize".into(),
            mc_login: "https://api.minecraftservices.com/authentication/login_with_xbox".into(),
            mc_profile: "https://api.minecraftservices.com/minecraft/profile".into(),
        }
    }
}

static ENDPOINTS: std::sync::LazyLock<parking_lot::RwLock<Endpoints>> =
    std::sync::LazyLock::new(Default::default);

fn ep() -> Endpoints {
    ENDPOINTS.read().clone()
}

#[cfg(test)]
pub fn set_test_endpoints(base: &str) {
    *ENDPOINTS.write() = Endpoints {
        live_connect: format!("{base}/live/connect"),
        live_token: format!("{base}/live/token"),
        live_authorize: format!("{base}/live/authorize"),
        live_redirect: format!("{base}/live/desktop"),
        azure_devicecode: format!("{base}/azure/devicecode"),
        azure_token: format!("{base}/azure/token"),
        xbox_user: format!("{base}/xbl"),
        xsts: format!("{base}/xsts"),
        mc_login: format!("{base}/mc/login"),
        mc_profile: format!("{base}/mc/profile"),
    };
}

/// Build an HTTP client, optionally routed through a proxy URL such as
/// `socks5h://user:pass@host:port` or `http://host:port`.
pub fn http_client(proxy_url: Option<&str>) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(40));
    if let Some(url) = proxy_url {
        builder =
            builder.proxy(reqwest::Proxy::all(url).context("invalid proxy for auth requests")?);
    }
    builder.build().context("creating HTTP client")
}

// ---------------------------------------------------------------------------
// Microsoft OAuth
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct MsTokens {
    pub access_token: String,
    /// Microsoft rotates refresh tokens; when a new one is returned it must
    /// replace the old one.
    pub refresh_token: Option<String>,
    pub expires_in: u64,
}

#[derive(Deserialize)]
struct RawTokenResponse {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    error: Option<String>,
    error_description: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

impl DeviceCode {
    /// A link that pre-fills the code on Microsoft's page.
    pub fn link_with_code(&self) -> String {
        format!("{}?otc={}", self.verification_uri, self.user_code)
    }
}

fn token_endpoint(client: &MsClient) -> String {
    match client.flavor {
        MsFlavor::Live => ep().live_token,
        MsFlavor::Azure => ep().azure_token,
    }
}

fn describe_oauth_error(error: &str, description: Option<&str>) -> String {
    let hint = match error {
        "invalid_grant" => {
            " The refresh token is invalid, expired or was revoked (e.g. the password was changed). Sign in again."
        }
        "unauthorized_client" | "invalid_client" => {
            " This token belongs to a different client ID. Try another client in the account settings (or Auto-detect)."
        }
        "expired_token" => " The login code expired. Start the Microsoft login again.",
        "authorization_declined" | "access_denied" => " The login was declined.",
        _ => "",
    };
    // Azure appends trace/correlation ids on later lines; keep the message
    let description = description.map(|d| {
        d.lines()
            .next()
            .unwrap_or_default()
            .trim()
            .trim_end_matches('.')
            .to_owned()
    });
    match description {
        Some(d) if !d.is_empty() => format!("Microsoft login error `{error}`: {d}.{hint}"),
        _ => format!("Microsoft login error `{error}`.{hint}"),
    }
}

/// Start the device code ("enter this code at microsoft.com/link") flow.
pub async fn start_device_code(
    http: &reqwest::Client,
    client: &MsClient,
) -> anyhow::Result<DeviceCode> {
    let req = match client.flavor {
        MsFlavor::Live => http.post(ep().live_connect).form(&[
            ("client_id", client.client_id.as_str()),
            ("scope", client.scope.as_str()),
            ("response_type", "device_code"),
        ]),
        MsFlavor::Azure => http.post(ep().azure_devicecode).form(&[
            ("client_id", client.client_id.as_str()),
            ("scope", client.scope.as_str()),
        ]),
    };
    let res = req.send().await.context("contacting Microsoft")?;
    let status = res.status();
    let text = res.text().await.context("reading Microsoft response")?;
    if !status.is_success() {
        if let Ok(raw) = serde_json::from_str::<RawTokenResponse>(&text)
            && let Some(err) = raw.error
        {
            bail!(describe_oauth_error(&err, raw.error_description.as_deref()));
        }
        bail!(
            "Microsoft refused to start a login ({})",
            http_detail(status, &text)
        );
    }
    serde_json::from_str::<DeviceCode>(&text)
        .with_context(|| format!("unexpected device code response: {}", truncate(&text, 300)))
}

/// Poll until the user finished the device code login.
pub async fn poll_device_code(
    http: &reqwest::Client,
    client: &MsClient,
    code: &DeviceCode,
    cancel: Arc<AtomicBool>,
) -> anyhow::Result<MsTokens> {
    let deadline = Instant::now() + Duration::from_secs(code.expires_in.max(30));
    let mut interval = code.interval.max(1);
    loop {
        // sleep in small steps so cancelling is responsive
        let wake = Instant::now() + Duration::from_secs(interval);
        while Instant::now() < wake {
            if cancel.load(Ordering::Relaxed) {
                bail!("Login cancelled.");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if Instant::now() > deadline {
            bail!("The login code expired before the login was completed.");
        }

        let mut form = vec![
            ("client_id", client.client_id.as_str()),
            ("device_code", code.device_code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];
        if client.flavor == MsFlavor::Azure {
            form.push(("scope", client.scope.as_str()));
        }
        let res = match http.post(token_endpoint(client)).form(&form).send().await {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!("polling Microsoft failed, retrying: {e}");
                continue;
            }
        };
        let text = res.text().await.unwrap_or_default();
        let raw: RawTokenResponse = match serde_json::from_str(&text) {
            Ok(r) => r,
            Err(_) => {
                tracing::warn!(
                    "unexpected Microsoft poll response: {}",
                    truncate(&text, 200)
                );
                continue;
            }
        };
        if let Some(access_token) = raw.access_token {
            return Ok(MsTokens {
                access_token,
                refresh_token: raw.refresh_token,
                expires_in: raw.expires_in.unwrap_or(3600),
            });
        }
        match raw.error.as_deref() {
            Some("authorization_pending") | None => {}
            Some("slow_down") => interval += 5,
            Some(err) => bail!(describe_oauth_error(err, raw.error_description.as_deref())),
        }
    }
}

/// Redeem a refresh token for a new Microsoft access token.
pub async fn refresh_ms_token(
    http: &reqwest::Client,
    client: &MsClient,
    refresh_token: &str,
) -> anyhow::Result<MsTokens> {
    let refresh_token = refresh_token.trim();
    if refresh_token.is_empty() {
        bail!("The refresh token is empty.");
    }
    let res = http
        .post(token_endpoint(client))
        .form(&[
            ("client_id", client.client_id.as_str()),
            ("scope", client.scope.as_str()),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ])
        .send()
        .await
        .context("contacting Microsoft")?;
    let status = res.status();
    let text = res.text().await.context("reading Microsoft response")?;
    let raw: RawTokenResponse = serde_json::from_str(&text).with_context(|| {
        format!(
            "unexpected Microsoft response ({})",
            http_detail(status, &text)
        )
    })?;
    if let Some(access_token) = raw.access_token {
        return Ok(MsTokens {
            access_token,
            refresh_token: raw.refresh_token,
            expires_in: raw.expires_in.unwrap_or(3600),
        });
    }
    let err = raw
        .error
        .unwrap_or_else(|| format!("http_{}", status.as_u16()));
    bail!(describe_oauth_error(&err, raw.error_description.as_deref()))
}

// ---------------------------------------------------------------------------
// Email / password and cookie sign-in
//
// These drive login.live.com's OAuth authorize page the way a browser would,
// to sign into the user's own Microsoft account without opening a browser:
//   - email/password: load the sign-in page, submit the credentials, read the
//     `code` from the redirect, and exchange it for tokens.
//   - cookies: load the authorize page with `prompt=none` and the user's
//     login.live.com cookies, which returns a `code` silently when the cookies
//     are a valid session.
// Both yield a normal Microsoft refresh token, so the account is stored and
// refreshed exactly like any other Microsoft account afterwards.
// ---------------------------------------------------------------------------

const DESKTOP_MAX_REDIRECTS: usize = 25;

/// A client for the interactive sign-in pages: it keeps cookies across the
/// requests and does **not** follow redirects automatically, so we can read
/// the `code` out of the redirect to the desktop URL ourselves.
pub fn interactive_client(proxy_url: Option<&str>) -> anyhow::Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .cookie_store(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(40));
    if let Some(url) = proxy_url {
        builder =
            builder.proxy(reqwest::Proxy::all(url).context("invalid proxy for auth requests")?);
    }
    builder.build().context("creating HTTP client")
}

/// The authorize URL for a Live client, asking for an authorization `code`
/// delivered to the desktop redirect.
fn authorize_url(client: &MsClient) -> String {
    let ep = ep();
    let q = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    format!(
        "{}?client_id={}&scope={}&response_type=code&redirect_uri={}&response_mode=query",
        ep.live_authorize,
        q(&client.client_id),
        q(&client.scope),
        q(&ep.live_redirect),
    )
}

/// Resolve a `Location` header against the URL it came from.
fn resolve_location(current: &str, location: &str) -> Option<String> {
    url::Url::parse(current)
        .ok()?
        .join(location)
        .ok()
        .map(|u| u.to_string())
}

/// If `target` is the desktop redirect, pull the `code` out of it, or turn an
/// `error` into a readable message.
fn code_from_redirect(target: &str) -> Option<anyhow::Result<String>> {
    let redirect = ep().live_redirect;
    if !target.starts_with(&redirect) {
        return None;
    }
    let parsed = url::Url::parse(target).ok()?;
    let mut code = None;
    let mut error = None;
    let mut description = None;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "error" => error = Some(v.into_owned()),
            "error_description" => description = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(code) = code {
        return Some(Ok(code));
    }
    if let Some(error) = error {
        return Some(Err(anyhow!(describe_oauth_error(
            &error,
            description.as_deref()
        ))));
    }
    None
}

fn location_header(res: &reqwest::Response) -> Option<String> {
    res.headers()
        .get(reqwest::header::LOCATION)?
        .to_str()
        .ok()
        .map(str::to_owned)
}

/// The result of loading the authorize page: either it returned a `code`
/// directly (the cookie flow when the session is valid), or it returned the
/// sign-in HTML page (the email/password flow).
enum Authorize {
    Code(String),
    LoginPage(String),
}

/// GET the authorize page, following redirects manually, until it either
/// redirects to the desktop URL with a `code`/`error` or returns a page.
async fn get_authorize(
    http: &reqwest::Client,
    start_url: &str,
    cookie_header: Option<&str>,
) -> anyhow::Result<Authorize> {
    let mut current = start_url.to_owned();
    for _ in 0..DESKTOP_MAX_REDIRECTS {
        let mut req = http.get(&current).header("Accept", "text/html");
        if let Some(cookies) = cookie_header {
            req = req.header("Cookie", cookies);
        }
        let res = req.send().await.context("contacting Microsoft sign-in")?;
        let status = res.status();
        if status.is_redirection() {
            let location =
                location_header(&res).context("Microsoft sign-in redirect had no location")?;
            let target = resolve_location(&current, &location).unwrap_or(location);
            if let Some(result) = code_from_redirect(&target) {
                return Ok(Authorize::Code(result?));
            }
            current = target;
            continue;
        }
        let text = res.text().await.context("reading Microsoft sign-in page")?;
        return Ok(Authorize::LoginPage(text));
    }
    bail!("Microsoft sign-in redirected too many times")
}

/// The `urlPost` and the PPFT token scraped from the sign-in page's
/// `ServerData` block, needed to submit the credentials.
struct LoginForm {
    url_post: String,
    ppft_name: String,
    ppft_value: String,
}

fn extract_between<'a>(haystack: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let i = haystack.find(start)? + start.len();
    let rest = &haystack[i..];
    let j = rest.find(end)?;
    Some(&rest[..j])
}

/// Pull `urlPost` and the PPFT hidden field out of the sign-in page.
fn extract_login_form(html: &str) -> anyhow::Result<LoginForm> {
    // `urlPost:'https://...'` or `urlPost:"https://..."`
    let url_post = extract_between(html, "urlPost:'", "'")
        .or_else(|| extract_between(html, "urlPost:\"", "\""))
        .map(str::to_owned)
        .context(
            "Microsoft's sign-in page wasn't in the expected format (it may have changed, or an \
             extra verification step is required). Use the browser sign-in instead.",
        )?;
    // The PPFT hidden input, e.g.
    // `<input type="hidden" name="PPFT" id="i0327" value="..."/>`
    let ppft_value = extract_between(html, "name=\"PPFT\"", "/>")
        .and_then(|tag| extract_between(tag, "value=\"", "\""))
        .or_else(|| extract_between(html, "sFTTag:'", "'").and_then(|t| extract_between(t, "value=\"", "\"")))
        .map(str::to_owned)
        .context("couldn't read the sign-in form token (PPFT) from Microsoft's page")?;
    Ok(LoginForm {
        url_post,
        ppft_name: "PPFT".to_owned(),
        ppft_value,
    })
}

/// Look for an error message baked into the sign-in page (wrong password,
/// locked account, ...).
fn extract_login_error(html: &str) -> Option<String> {
    let text = extract_between(html, "sErrTxt:'", "'")
        .or_else(|| extract_between(html, "sErrorTxt:'", "'"))?;
    let text = text.replace("\\u003c", "<").replace("\\u003e", ">");
    // strip any HTML tags for a clean message
    let mut clean = String::new();
    let mut in_tag = false;
    for c in text.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => clean.push(c),
            _ => {}
        }
    }
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

/// Exchange an authorization `code` for Microsoft tokens.
async fn exchange_code(
    http: &reqwest::Client,
    client: &MsClient,
    code: &str,
) -> anyhow::Result<MsTokens> {
    let redirect = ep().live_redirect;
    let res = http
        .post(token_endpoint(client))
        .form(&[
            ("client_id", client.client_id.as_str()),
            ("scope", client.scope.as_str()),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect.as_str()),
        ])
        .send()
        .await
        .context("contacting Microsoft")?;
    let status = res.status();
    let text = res.text().await.context("reading Microsoft response")?;
    let raw: RawTokenResponse = serde_json::from_str(&text).with_context(|| {
        format!(
            "unexpected Microsoft response ({})",
            http_detail(status, &text)
        )
    })?;
    if let Some(access_token) = raw.access_token {
        return Ok(MsTokens {
            access_token,
            refresh_token: raw.refresh_token,
            expires_in: raw.expires_in.unwrap_or(3600),
        });
    }
    let err = raw
        .error
        .unwrap_or_else(|| format!("http_{}", status.as_u16()));
    bail!(describe_oauth_error(&err, raw.error_description.as_deref()))
}

/// Sign in with a Microsoft email and password, returning Microsoft tokens
/// (including a refresh token). Only the Live flavor is supported.
pub async fn login_with_credentials(
    http: &reqwest::Client,
    client: &MsClient,
    email: &str,
    password: &str,
) -> anyhow::Result<MsTokens> {
    let email = email.trim();
    if email.is_empty() || password.is_empty() {
        bail!("Enter both an email and a password.");
    }
    if client.flavor != MsFlavor::Live {
        bail!("Email and password sign-in only works with a login.live.com client.");
    }
    let page = match get_authorize(http, &authorize_url(client), None).await? {
        // some accounts go straight through without a password prompt
        Authorize::Code(code) => return exchange_code(http, client, &code).await,
        Authorize::LoginPage(html) => html,
    };
    let form = extract_login_form(&page)?;
    let res = http
        .post(&form.url_post)
        .header("Accept", "text/html")
        .form(&[
            ("login", email),
            ("loginfmt", email),
            ("passwd", password),
            (form.ppft_name.as_str(), form.ppft_value.as_str()),
        ])
        .send()
        .await
        .context("submitting the Microsoft sign-in")?;
    let status = res.status();
    if status.is_redirection() {
        let location = location_header(&res).context("Microsoft sign-in redirect had no location")?;
        let target = resolve_location(&form.url_post, &location).unwrap_or(location);
        match code_from_redirect(&target) {
            Some(result) => return exchange_code(http, client, &result?).await,
            None => bail!("Microsoft sign-in didn't return a login code."),
        }
    }
    let text = res.text().await.unwrap_or_default();
    if let Some(msg) = extract_login_error(&text) {
        bail!("Microsoft rejected the sign-in: {msg}");
    }
    bail!(
        "Microsoft didn't accept the email/password sign-in. The account may need a browser \
         sign-in (two-step verification, a security prompt, or a non-password account)."
    )
}

/// Sign in using login.live.com session cookies (the `prompt=none` flow),
/// returning Microsoft tokens. The cookies belong to the user's own account.
pub async fn login_with_cookies(
    http: &reqwest::Client,
    client: &MsClient,
    cookie_input: &str,
) -> anyhow::Result<MsTokens> {
    if client.flavor != MsFlavor::Live {
        bail!("Cookie sign-in only works with a login.live.com client.");
    }
    let cookie_header = parse_cookie_header(cookie_input)?;
    // First the strict silent flow (prompt=none): it returns a code cleanly
    // when the session was already consented. Microsoft often answers
    // `login_required` here even for a valid session, so on that we fall back
    // to the normal authorize, which lets login.live.com use the cookies to
    // sign in (SSO) without showing a page.
    match cookie_authorize(http, client, &cookie_header, true).await? {
        CookieOutcome::Code(code) => return exchange_code(http, client, &code).await,
        CookieOutcome::NeedsInteraction(_) => {}
    }
    match cookie_authorize(http, client, &cookie_header, false).await? {
        CookieOutcome::Code(code) => exchange_code(http, client, &code).await,
        CookieOutcome::NeedsInteraction(reason) => bail!(
            "These cookies couldn't sign in to Minecraft without an interactive step ({reason}). \
             Usually that means they're expired or incomplete: export the full set while signed \
             in at https://login.live.com (include the __Host-MSAAUTHP / MSPAuth / MSPProf \
             cookies), making sure \"Keep me signed in\" was ticked. Otherwise use the browser \
             Microsoft login or a refresh token."
        ),
    }
}

/// The result of driving the authorize endpoint with cookies.
enum CookieOutcome {
    /// Got an authorization `code`.
    Code(String),
    /// Microsoft wouldn't complete it silently (the reason, for the message).
    NeedsInteraction(String),
}

/// GET the authorize endpoint with the cookies and read what comes back.
/// `silent` adds `prompt=none` and reads only the first redirect; otherwise
/// redirects are followed so login.live.com can single-sign-on from the
/// cookies. A `code` means success; a recoverable `error` or an interactive
/// HTML page means "needs interaction"; a hard error is returned as `Err`.
async fn cookie_authorize(
    http: &reqwest::Client,
    client: &MsClient,
    cookie_header: &str,
    silent: bool,
) -> anyhow::Result<CookieOutcome> {
    let base = authorize_url(client);
    let mut current = if silent {
        format!("{base}&prompt=none")
    } else {
        base
    };
    let redirect = ep().live_redirect;
    for _ in 0..DESKTOP_MAX_REDIRECTS {
        let res = http
            .get(&current)
            .header("Accept", "text/html")
            .header("Cookie", cookie_header)
            .send()
            .await
            .context("contacting Microsoft sign-in")?;
        if !res.status().is_redirection() {
            // a 200 HTML page: Microsoft wants an interactive sign-in
            let _ = res.text().await;
            return Ok(CookieOutcome::NeedsInteraction(
                "Microsoft asked for an interactive sign-in".to_owned(),
            ));
        }
        let location =
            location_header(&res).context("Microsoft sign-in redirect had no location")?;
        let target = resolve_location(&current, &location).unwrap_or(location);
        if !target.starts_with(&redirect) {
            current = target;
            continue;
        }
        // reached the desktop redirect: read the code or error from it
        let parsed = url::Url::parse(&target).ok();
        let (mut code, mut error, mut desc) = (None, None, None);
        if let Some(p) = &parsed {
            for (k, v) in p.query_pairs() {
                match k.as_ref() {
                    "code" => code = Some(v.into_owned()),
                    "error" => error = Some(v.into_owned()),
                    "error_description" => desc = Some(v.into_owned()),
                    _ => {}
                }
            }
        }
        if let Some(code) = code {
            return Ok(CookieOutcome::Code(code));
        }
        return match error.as_deref() {
            // errors that a non-silent retry can get past
            Some(
                e @ ("login_required" | "interaction_required" | "consent_required"
                | "account_selection_required"),
            ) => Ok(CookieOutcome::NeedsInteraction(format!("`{e}`"))),
            Some(e) => Err(anyhow!(describe_oauth_error(e, desc.as_deref()))),
            None => Ok(CookieOutcome::NeedsInteraction(
                "the sign-in didn't return a code".to_owned(),
            )),
        };
    }
    bail!("Microsoft sign-in redirected too many times")
}

/// Turn pasted cookies into a `Cookie:` header value. Accepts a raw cookie
/// header, a Netscape cookie jar, or a Cookie-Editor JSON export, keeping only
/// the login.live.com / live.com cookies.
pub fn parse_cookie_header(input: &str) -> anyhow::Result<String> {
    let input = input.trim().trim_matches('"').trim();
    if input.is_empty() {
        bail!("No cookies were given.");
    }
    let header = if input.starts_with('[') && input.contains("\"name\"") {
        cookies_from_json(input)
    } else if input.contains('\t') {
        cookies_from_jar(input)
    } else {
        cookies_from_raw_header(input)
    };
    if header.is_empty() {
        bail!("No usable login.live.com cookies were found in what you pasted.");
    }
    Ok(header)
}

/// Split pasted cookie text into one block per account, for bulk import.
///
/// Accepts, in order of preference: blocks separated by a delimiter line
/// (`---`/`===`, 3+ characters, optionally after a `#`); several Cookie-Editor
/// JSON arrays run together (`[...][...]`); a single cookie jar (kept whole);
/// or several raw `Cookie:` headers, one per line.
pub fn split_cookie_blocks(input: &str) -> Vec<String> {
    let input = input.trim();
    if input.is_empty() {
        return Vec::new();
    }
    if input.lines().any(is_delimiter_line) {
        return input
            .lines()
            .collect::<Vec<_>>()
            .split(|l| is_delimiter_line(l))
            .map(|block| block.join("\n").trim().to_owned())
            .filter(|b| !b.is_empty())
            .collect();
    }
    if input.starts_with('[') {
        return split_json_arrays(input);
    }
    if input.contains('\t') {
        // a Netscape cookie jar is one account's worth of lines
        return vec![input.to_owned()];
    }
    // otherwise treat each non-empty "name=value; …" line as its own account
    let lines: Vec<String> = input
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && l.contains('='))
        .map(str::to_owned)
        .collect();
    if lines.len() > 1 {
        lines
    } else {
        vec![input.to_owned()]
    }
}

fn is_delimiter_line(line: &str) -> bool {
    let l = line.trim().trim_start_matches('#').trim();
    l.len() >= 3 && (l.chars().all(|c| c == '-') || l.chars().all(|c| c == '='))
}

fn split_json_arrays(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut in_str = false;
    let mut esc = false;
    let mut start = 0;
    for (i, c) in input.char_indices() {
        if in_str {
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        match c {
            '"' => in_str = true,
            '[' => {
                if depth == 0 {
                    start = i;
                }
                depth += 1;
            }
            ']' => {
                depth -= 1;
                if depth == 0 {
                    out.push(input[start..=i].to_owned());
                }
            }
            _ => {}
        }
    }
    if out.is_empty() {
        vec![input.to_owned()]
    } else {
        out
    }
}

fn domain_is_live(domain: &str) -> bool {
    let d = domain.trim().trim_start_matches('.').to_ascii_lowercase();
    d == "login.live.com" || d == "live.com" || d.ends_with(".live.com")
}

fn push_cookie(out: &mut String, name: &str, value: &str) {
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || value.is_empty() {
        return;
    }
    if !out.is_empty() {
        out.push_str("; ");
    }
    out.push_str(name);
    out.push('=');
    out.push_str(value);
}

fn cookies_from_raw_header(input: &str) -> String {
    let input = input
        .trim()
        .strip_prefix("Cookie:")
        .or_else(|| input.strip_prefix("cookie:"))
        .unwrap_or(input)
        .replace(['\r', '\n'], "; ");
    let mut out = String::new();
    for piece in input.split(';') {
        if let Some((name, value)) = piece.split_once('=') {
            push_cookie(&mut out, name, value);
        }
    }
    out
}

fn cookies_from_jar(input: &str) -> String {
    let mut out = String::new();
    for line in input.lines() {
        let mut line = line.trim();
        if let Some(rest) = line.strip_prefix("#HttpOnly_") {
            line = rest;
        } else if line.starts_with('#') || line.is_empty() {
            continue;
        }
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() < 7 {
            continue;
        }
        if !domain_is_live(cols[0]) {
            continue;
        }
        push_cookie(&mut out, cols[5], cols[6]);
    }
    out
}

fn cookies_from_json(input: &str) -> String {
    let mut out = String::new();
    let Ok(value) = serde_json::from_str::<serde_json::Value>(input) else {
        return out;
    };
    let Some(array) = value.as_array() else {
        return out;
    };
    for item in array {
        let name = item.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        let val = item.get("value").and_then(|v| v.as_str()).unwrap_or_default();
        if let Some(domain) = item.get("domain").and_then(|v| v.as_str())
            && !domain_is_live(domain)
        {
            continue;
        }
        push_cookie(&mut out, name, val);
    }
    out
}

// ---------------------------------------------------------------------------
// Xbox Live
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct XboxResponse {
    token: String,
    display_claims: XboxClaims,
}

#[derive(Deserialize)]
struct XboxClaims {
    xui: Vec<XboxXui>,
}

#[derive(Deserialize)]
struct XboxXui {
    uhs: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct XboxError {
    #[serde(rename = "XErr")]
    xerr: Option<u64>,
    message: Option<String>,
}

pub struct XboxToken {
    pub token: String,
    pub user_hash: String,
}

fn parse_xbox_response(text: &str) -> anyhow::Result<XboxToken> {
    let res: XboxResponse = serde_json::from_str(text)
        .with_context(|| format!("unexpected Xbox Live response: {}", truncate(text, 300)))?;
    let user_hash = res
        .display_claims
        .xui
        .first()
        .map(|x| x.uhs.clone())
        .ok_or_else(|| anyhow!("Xbox Live response had no user hash"))?;
    Ok(XboxToken {
        token: res.token,
        user_hash,
    })
}

async fn xbox_user_authenticate_with_ticket(
    http: &reqwest::Client,
    ticket: &str,
) -> anyhow::Result<Result<XboxToken, (reqwest::StatusCode, String)>> {
    let body = json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": ticket,
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT",
    });
    let res = http
        .post(ep().xbox_user)
        .header("Accept", "application/json")
        .header("x-xbl-contract-version", "1")
        .json(&body)
        .send()
        .await
        .context("contacting Xbox Live")?;
    let status = res.status();
    let text = res.text().await.context("reading Xbox Live response")?;
    if status.is_success() {
        Ok(Ok(parse_xbox_response(&text)?))
    } else {
        Ok(Err((status, text)))
    }
}

/// Exchange a Microsoft access token for an Xbox Live user token.
pub async fn xbox_user_authenticate(
    http: &reqwest::Client,
    flavor: &MsFlavor,
    ms_access_token: &str,
) -> anyhow::Result<XboxToken> {
    // Azure tokens need the "d=" prefix. Tokens from login.live.com are
    // accepted both bare and with "t=", so try both.
    let tickets: Vec<String> = match flavor {
        MsFlavor::Azure => vec![format!("d={ms_access_token}")],
        MsFlavor::Live => vec![ms_access_token.to_owned(), format!("t={ms_access_token}")],
    };
    let mut last_err = String::new();
    for ticket in &tickets {
        match xbox_user_authenticate_with_ticket(http, ticket).await? {
            Ok(token) => return Ok(token),
            Err((status, text)) => {
                last_err = http_detail(status, &text);
            }
        }
    }
    bail!("Xbox Live rejected the Microsoft token ({last_err}).")
}

fn describe_xerr(code: u64) -> &'static str {
    match code {
        2148916233 => {
            "This Microsoft account has no Xbox profile. Sign in once at minecraft.net or xbox.com to create one."
        }
        2148916235 => "Xbox Live is not available in this account's country/region.",
        2148916236 | 2148916237 => {
            "This account needs adult verification on xbox.com (South Korea)."
        }
        2148916238 => {
            "This is a child account. An adult must add it to a Microsoft Family group before it can play."
        }
        2148916262 => "This account is banned from Xbox Live.",
        _ => "Xbox Live denied access to this account.",
    }
}

/// Get an XSTS token for Minecraft services.
pub async fn xsts_authorize(http: &reqwest::Client, xbl_token: &str) -> anyhow::Result<XboxToken> {
    let body = json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [xbl_token],
        },
        "RelyingParty": "rp://api.minecraftservices.com/",
        "TokenType": "JWT",
    });
    let res = http
        .post(ep().xsts)
        .header("Accept", "application/json")
        .json(&body)
        .send()
        .await
        .context("contacting Xbox Live (XSTS)")?;
    let status = res.status();
    let text = res.text().await.context("reading XSTS response")?;
    if status.is_success() {
        return parse_xbox_response(&text);
    }
    if let Ok(err) = serde_json::from_str::<XboxError>(&text)
        && let Some(code) = err.xerr
    {
        bail!(
            "{} (XErr {code}{})",
            describe_xerr(code),
            err.message.map(|m| format!(": {m}")).unwrap_or_default()
        );
    }
    bail!("XSTS authorization failed ({})", http_detail(status, &text))
}

// ---------------------------------------------------------------------------
// Minecraft services
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct McLoginResponse {
    access_token: String,
    expires_in: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct McProfile {
    pub id: Uuid,
    pub name: String,
}

pub struct McToken {
    pub access_token: String,
    /// Unix timestamp in seconds.
    pub expires_at: i64,
}

pub async fn minecraft_login(http: &reqwest::Client, xsts: &XboxToken) -> anyhow::Result<McToken> {
    let res = http
        .post(ep().mc_login)
        .header("Accept", "application/json")
        .json(&json!({ "identityToken": format!("XBL3.0 x={};{}", xsts.user_hash, xsts.token) }))
        .send()
        .await
        .context("contacting Minecraft services")?;
    let status = res.status();
    let text = res
        .text()
        .await
        .context("reading Minecraft login response")?;
    if status.as_u16() == 429 {
        bail!(
            "Minecraft services are rate limiting logins (HTTP 429). Wait a minute and try again."
        );
    }
    if !status.is_success() {
        bail!("Minecraft login failed ({})", http_detail(status, &text));
    }
    let r: McLoginResponse = serde_json::from_str(&text).with_context(|| {
        format!(
            "unexpected Minecraft login response: {}",
            truncate(&text, 300)
        )
    })?;
    Ok(McToken {
        access_token: r.access_token,
        expires_at: chrono::Utc::now().timestamp() + r.expires_in as i64,
    })
}

/// Fetch the Minecraft profile (username and UUID) for an access token. This
/// also validates the token.
pub async fn minecraft_profile(
    http: &reqwest::Client,
    mc_access_token: &str,
) -> anyhow::Result<McProfile> {
    let res = http
        .get(ep().mc_profile)
        .bearer_auth(mc_access_token)
        .send()
        .await
        .context("contacting Minecraft services")?;
    let status = res.status();
    let text = res.text().await.context("reading Minecraft profile")?;
    match status.as_u16() {
        200 => serde_json::from_str::<McProfile>(&text)
            .with_context(|| format!("unexpected profile response: {}", truncate(&text, 300))),
        401 => bail!("The Minecraft access token is invalid or expired (HTTP 401)."),
        404 => bail!(
            "This account doesn't own Minecraft: Java Edition, or hasn't created a Java profile yet (HTTP 404)."
        ),
        429 => bail!(
            "Minecraft services are rate limiting requests (HTTP 429). Wait a minute and try again."
        ),
        _ => bail!(
            "Fetching the Minecraft profile failed ({})",
            http_detail(status, &text)
        ),
    }
}

/// Everything needed to join servers with a Microsoft account.
#[derive(Clone, Debug)]
pub struct MsLogin {
    pub profile: McProfile,
    pub mc_token: String,
    pub mc_expires_at: i64,
    /// The rotated refresh token, if Microsoft returned a new one.
    pub new_refresh_token: Option<String>,
}

/// Microsoft access token → Minecraft token + profile.
pub async fn login_with_ms_access_token(
    http: &reqwest::Client,
    flavor: &MsFlavor,
    ms_access_token: &str,
) -> anyhow::Result<(McProfile, McToken)> {
    let xbl = xbox_user_authenticate(http, flavor, ms_access_token).await?;
    let xsts = xsts_authorize(http, &xbl.token).await?;
    let mc = minecraft_login(http, &xsts).await?;
    let profile = minecraft_profile(http, &mc.access_token).await?;
    Ok((profile, mc))
}

/// Full login from a refresh token.
pub async fn login_with_refresh_token(
    http: &reqwest::Client,
    client: &MsClient,
    refresh_token: &str,
) -> anyhow::Result<MsLogin> {
    let ms = refresh_ms_token(http, client, refresh_token).await?;
    let (profile, mc) = login_with_ms_access_token(http, &client.flavor, &ms.access_token).await?;
    Ok(MsLogin {
        profile,
        mc_token: mc.access_token,
        mc_expires_at: mc.expires_at,
        new_refresh_token: ms.refresh_token,
    })
}

/// Try the well known Live client IDs until one accepts the refresh token.
/// Returns the client that worked.
pub async fn detect_client_and_login(
    http: &reqwest::Client,
    refresh_token: &str,
) -> anyhow::Result<(MsClient, MsLogin)> {
    let mut errors = Vec::new();
    for (name, id) in crate::config::MS_CLIENT_PRESETS {
        let client = MsClient::live(id);
        match refresh_ms_token(http, &client, refresh_token).await {
            Ok(ms) => {
                let (profile, mc) =
                    login_with_ms_access_token(http, &client.flavor, &ms.access_token).await?;
                return Ok((
                    client,
                    MsLogin {
                        profile,
                        mc_token: mc.access_token,
                        mc_expires_at: mc.expires_at,
                        new_refresh_token: ms.refresh_token,
                    },
                ));
            }
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    bail!(
        "None of the known client IDs accepted this refresh token. If it came from another launcher, enter that launcher's client ID manually.\n{}",
        errors.join("\n")
    )
}

// ---------------------------------------------------------------------------
// Session tokens (raw Minecraft access tokens)
// ---------------------------------------------------------------------------

/// Information decoded from a Minecraft access token (it is a JWT).
#[derive(Clone, Debug, Default)]
pub struct TokenInfo {
    pub expires_at: Option<i64>,
    pub uuid: Option<Uuid>,
    pub name: Option<String>,
}

pub fn decode_mc_token(token: &str) -> TokenInfo {
    let mut info = TokenInfo::default();
    let Some(payload) = token.split('.').nth(1) else {
        return info;
    };
    let Ok(bytes) = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')) else {
        return info;
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return info;
    };
    info.expires_at = value.get("exp").and_then(|v| v.as_i64());
    if let Some(pfd) = value
        .get("pfd")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
    {
        info.uuid = pfd
            .get("id")
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok());
        info.name = pfd.get("name").and_then(|v| v.as_str()).map(str::to_owned);
    }
    if info.uuid.is_none() {
        info.uuid = value
            .get("profiles")
            .and_then(|p| p.get("mc"))
            .and_then(|v| v.as_str())
            .and_then(|s| Uuid::parse_str(s).ok());
    }
    info
}

/// Parse what a user pasted as a "session ID". Accepts a bare token,
/// `token:uuid`, `name:uuid:token` and similar colon separated combos, and
/// the legacy `token:<accessToken>:<uuid>` session format.
pub fn parse_session_input(input: &str) -> Option<(String, Option<String>, Option<Uuid>)> {
    let input = input.trim().trim_matches('"');
    if input.is_empty() {
        return None;
    }
    let mut token = None;
    let mut name = None;
    let mut uuid = None;
    for part in input.split(':').map(str::trim).filter(|p| !p.is_empty()) {
        if part.eq_ignore_ascii_case("token") {
            continue;
        }
        if part.starts_with("eyJ") && part.contains('.') {
            token = Some(part.to_owned());
        } else if let Ok(u) = Uuid::parse_str(part) {
            uuid = Some(u);
        } else if part.len() <= 16 && part.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            name = Some(part.to_owned());
        } else if token.is_none() && part.len() > 32 {
            token = Some(part.to_owned());
        }
    }
    token.map(|t| (t, name, uuid))
}

/// "HTTP 401 Unauthorized: <message>" with the message pulled out of a JSON
/// error body when there is one.
fn http_detail(status: reqwest::StatusCode, body: &str) -> String {
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            [
                "errorMessage",
                "error_description",
                "developerMessage",
                "Message",
                "message",
                "error",
            ]
            .iter()
            .find_map(|k| v.get(*k).and_then(|m| m.as_str()).map(str::to_owned))
        })
        .unwrap_or_else(|| body.split_whitespace().collect::<Vec<_>>().join(" "));
    let msg = truncate(&msg, 200);
    if msg.is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {msg}")
    }
}

fn truncate(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        format!("{}…", s.chars().take(max).collect::<String>())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn session_input_parsing() {
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.sig";
        let (t, n, u) = parse_session_input(jwt).unwrap();
        assert_eq!(t, jwt);
        assert!(n.is_none() && u.is_none());

        let combo = format!("Notch:069a79f444e94726a5befca90e38aaf5:{jwt}");
        let (t, n, u) = parse_session_input(&combo).unwrap();
        assert_eq!(t, jwt);
        assert_eq!(n.as_deref(), Some("Notch"));
        assert_eq!(
            u.unwrap().simple().to_string(),
            "069a79f444e94726a5befca90e38aaf5"
        );

        let legacy = format!("token:{jwt}:069a79f444e94726a5befca90e38aaf5");
        let (t, _, u) = parse_session_input(&legacy).unwrap();
        assert_eq!(t, jwt);
        assert!(u.is_some());

        assert!(parse_session_input("   ").is_none());
    }

    #[test]
    fn jwt_decode() {
        // {"exp":1700000000,"pfd":[{"type":"mc","id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}]}
        let payload = URL_SAFE_NO_PAD.encode(
            br#"{"exp":1700000000,"pfd":[{"type":"mc","id":"069a79f444e94726a5befca90e38aaf5","name":"Notch"}]}"#,
        );
        let token = format!("eyJhbGciOiJIUzI1NiJ9.{payload}.sig");
        let info = decode_mc_token(&token);
        assert_eq!(info.expires_at, Some(1700000000));
        assert_eq!(info.name.as_deref(), Some("Notch"));
        assert!(info.uuid.is_some());
    }

    // ------------------------------------------------------------------
    // A mock of the Microsoft / Xbox / Minecraft endpoints
    // ------------------------------------------------------------------

    use std::{collections::HashMap, sync::OnceLock};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Req {
        method: String,
        path: String,
        query: String,
        headers: HashMap<String, String>,
        body: String,
    }

    fn form(body: &str) -> HashMap<String, String> {
        body.split('&')
            .filter_map(|kv| kv.split_once('='))
            .map(|(k, v)| {
                let dec = |s: &str| {
                    let s = s.replace('+', " ");
                    let bytes = s.as_bytes();
                    let mut out = Vec::new();
                    let mut i = 0;
                    while i < bytes.len() {
                        if bytes[i] == b'%' && i + 2 < bytes.len() {
                            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
                            i += 3;
                        } else {
                            out.push(bytes[i]);
                            i += 1;
                        }
                    }
                    String::from_utf8(out).unwrap()
                };
                (dec(k), dec(v))
            })
            .collect()
    }

    static PENDING_POLLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    fn respond(req: &Req) -> (u16, String) {
        let ok_tokens = |access: &str, refresh: &str| {
            (
                200,
                serde_json::json!({
                    "token_type": "bearer", "expires_in": 86400, "scope": LIVE_SCOPE_TEST,
                    "access_token": access, "refresh_token": refresh, "user_id": "u1"
                })
                .to_string(),
            )
        };
        match (req.method.as_str(), req.path.as_str()) {
            ("POST", "/live/connect") => {
                let f = form(&req.body);
                assert_eq!(f.get("response_type").map(String::as_str), Some("device_code"));
                assert!(f.contains_key("client_id") && f.contains_key("scope"));
                (
                    200,
                    serde_json::json!({
                        "user_code": "ABCD-EFGH", "device_code": "dc-1",
                        "verification_uri": "https://www.microsoft.com/link", "expires_in": 900, "interval": 1
                    })
                    .to_string(),
                )
            }
            ("POST", "/live/token") => {
                let f = form(&req.body);
                let client = f.get("client_id").cloned().unwrap_or_default();
                match f.get("grant_type").map(String::as_str) {
                    Some("refresh_token") => {
                        assert_eq!(f.get("scope").map(String::as_str), Some(LIVE_SCOPE_TEST));
                        match f.get("refresh_token").map(String::as_str) {
                            Some("good-rt") if client == "00000000402b5328" => ok_tokens("ms-access", "rotated-rt"),
                            Some("good-rt") => (
                                400,
                                r#"{"error":"unauthorized_client","error_description":"The client does not exist or is not enabled for consumers."}"#.into(),
                            ),
                            Some("rotated-rt") if client == "00000000402b5328" => ok_tokens("ms-access", "rotated-rt-2"),
                            Some("child-rt") => ok_tokens("ms-child", "child-rt"),
                            Some("nogame-rt") => ok_tokens("ms-nogame", "nogame-rt"),
                            _ => (
                                400,
                                r#"{"error":"invalid_grant","error_description":"The provided value for the 'refresh_token' is not valid."}"#.into(),
                            ),
                        }
                    }
                    Some("urn:ietf:params:oauth:grant-type:device_code") => {
                        assert_eq!(f.get("device_code").map(String::as_str), Some("dc-1"));
                        if PENDING_POLLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                            (400, r#"{"error":"authorization_pending","error_description":"waiting"}"#.into())
                        } else {
                            ok_tokens("ms-access", "device-rt")
                        }
                    }
                    Some("authorization_code") => {
                        assert_eq!(f.get("scope").map(String::as_str), Some(LIVE_SCOPE_TEST));
                        assert!(f.contains_key("redirect_uri"));
                        match f.get("code").map(String::as_str) {
                            Some("cred-code") => ok_tokens("ms-access", "cred-rt"),
                            Some("cookie-code") => ok_tokens("ms-access", "cookie-rt"),
                            _ => (400, r#"{"error":"invalid_grant","error_description":"bad code"}"#.into()),
                        }
                    }
                    other => panic!("unexpected grant {other:?}"),
                }
            }
            ("POST", "/xbl") => {
                assert_eq!(req.headers.get("x-xbl-contract-version").map(String::as_str), Some("1"));
                let v: serde_json::Value = serde_json::from_str(&req.body).unwrap();
                assert_eq!(v["RelyingParty"], "http://auth.xboxlive.com");
                let ticket = v["Properties"]["RpsTicket"].as_str().unwrap().to_owned();
                // like the real service for MBI_SSL tokens in this mock: the
                // bare token is rejected and "t=" works, to exercise the fallback
                let token = match ticket.as_str() {
                    "t=ms-access" => "xbl-token",
                    "t=ms-child" => "xbl-child",
                    "t=ms-nogame" => "xbl-nogame",
                    "d=ms-azure" => "xbl-token",
                    _ => return (400, String::new()),
                };
                (
                    200,
                    serde_json::json!({
                        "IssueInstant": "2026-01-01T00:00:00.0000000Z", "NotAfter": "2026-01-15T00:00:00.0000000Z",
                        "Token": token, "DisplayClaims": {"xui": [{"uhs": "uhs123"}]}
                    })
                    .to_string(),
                )
            }
            ("POST", "/xsts") => {
                let v: serde_json::Value = serde_json::from_str(&req.body).unwrap();
                assert_eq!(v["RelyingParty"], "rp://api.minecraftservices.com/");
                assert_eq!(v["Properties"]["SandboxId"], "RETAIL");
                match v["Properties"]["UserTokens"][0].as_str().unwrap() {
                    "xbl-token" => (
                        200,
                        r#"{"IssueInstant":"x","NotAfter":"y","Token":"xsts-token","DisplayClaims":{"xui":[{"uhs":"uhs123"}]}}"#.into(),
                    ),
                    "xbl-nogame" => (
                        200,
                        r#"{"IssueInstant":"x","NotAfter":"y","Token":"xsts-nogame","DisplayClaims":{"xui":[{"uhs":"uhs123"}]}}"#.into(),
                    ),
                    _ => (
                        401,
                        r#"{"Identity":"0","XErr":2148916238,"Message":"","Redirect":"https://start.ui.xboxlive.com/AddChildToFamily"}"#.into(),
                    ),
                }
            }
            ("POST", "/mc/login") => {
                let v: serde_json::Value = serde_json::from_str(&req.body).unwrap();
                match v["identityToken"].as_str().unwrap() {
                    "XBL3.0 x=uhs123;xsts-token" => (
                        200,
                        r#"{"username":"0d6e0d4b-0000","roles":[],"access_token":"mc-token","token_type":"Bearer","expires_in":86400}"#.into(),
                    ),
                    "XBL3.0 x=uhs123;xsts-nogame" => (
                        200,
                        r#"{"username":"x","roles":[],"access_token":"mc-nogame","token_type":"Bearer","expires_in":86400}"#.into(),
                    ),
                    _ => (401, String::new()),
                }
            }
            ("GET", "/mc/profile") => match req.headers.get("authorization").map(String::as_str) {
                Some("Bearer mc-token") => (
                    200,
                    r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Notch","skins":[],"capes":[]}"#.into(),
                ),
                Some("Bearer mc-nogame") => (
                    404,
                    r#"{"path":"/minecraft/profile","errorType":"NOT_FOUND","error":"NOT_FOUND","errorMessage":"The server has not found anything matching the request URI"}"#.into(),
                ),
                _ => (401, String::new()),
            },
            ("GET", "/live/authorize") => {
                // Cookies drive the silent/SSO flow; without them it's the
                // email/password sign-in page.
                if req.headers.get("cookie").is_some_and(|c| c.contains("invalid")) {
                    // cookies that can't sign in: prompt=none is denied, and
                    // the plain authorize shows an interactive page
                    if req.query.contains("prompt=none") {
                        (302, format!("{}/live/desktop?error=login_required", mock_base()))
                    } else {
                        (200, "<html>sign in</html>".into())
                    }
                } else if req.headers.contains_key("cookie") {
                    // like the real service: prompt=none is denied even for a
                    // valid session, but the plain authorize SSOs to a code
                    if req.query.contains("prompt=none") {
                        (
                            302,
                            format!(
                                "{}/live/desktop?error=login_required&error_description=Silent+authentication+was+denied",
                                mock_base()
                            ),
                        )
                    } else {
                        (302, format!("{}/live/desktop?code=cookie-code", mock_base()))
                    }
                } else {
                    let html = format!(
                        "<html><body><script>var ServerData = {{urlPost:'{}/live/login',sFTTag:'<input type=\"hidden\" name=\"PPFT\" id=\"i0327\" value=\"PPFT-TOKEN\"/>'}};</script></body></html>",
                        mock_base()
                    );
                    (200, html)
                }
            }
            ("POST", "/live/login") => {
                let f = form(&req.body);
                assert_eq!(f.get("PPFT").map(String::as_str), Some("PPFT-TOKEN"));
                assert!(f.contains_key("login") && f.contains_key("passwd"));
                match f.get("passwd").map(String::as_str) {
                    Some("correct-password") => {
                        (302, format!("{}/live/desktop?code=cred-code", mock_base()))
                    }
                    _ => (
                        200,
                        "<html><body><script>var ServerData = {sErrTxt:'Your account or password is incorrect.'};</script></body></html>".into(),
                    ),
                }
            }
            (m, p) => panic!("unexpected request {m} {p}"),
        }
    }

    const LIVE_SCOPE_TEST: &str = "service::user.auth.xboxlive.com::MBI_SSL";

    async fn serve(mut stream: tokio::net::TcpStream) {
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            let n = stream.read(&mut tmp).await.unwrap();
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let mut lines = head.split("\r\n");
        let mut first = lines.next().unwrap().split(' ');
        let method = first.next().unwrap().to_owned();
        let target = first.next().unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let (path, query) = (path.to_owned(), query.to_owned());
        let headers: HashMap<String, String> = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        let len: usize = headers
            .get("content-length")
            .and_then(|l| l.parse().ok())
            .unwrap_or(0);
        while buf.len() < head_end + len {
            let n = stream.read(&mut tmp).await.unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
        }
        let body = String::from_utf8_lossy(&buf[head_end..head_end + len]).to_string();
        let req = Req {
            method,
            path,
            query,
            headers,
            body,
        };
        let (status, body) = respond(&req);
        let resp = if (300..400).contains(&status) {
            // `body` carries the redirect target.
            format!(
                "HTTP/1.1 {status} X\r\nLocation: {body}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
        } else {
            format!(
                "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        let _ = stream.write_all(resp.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    static TEST_BASE: OnceLock<String> = OnceLock::new();

    fn mock_base() -> String {
        TEST_BASE.get().cloned().unwrap_or_default()
    }

    /// Start the mock once and point the endpoints at it.
    pub(crate) fn mock() {
        static BASE: OnceLock<String> = OnceLock::new();
        let base = BASE.get_or_init(|| {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                rt.block_on(async move {
                    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
                    loop {
                        let (s, _) = listener.accept().await.unwrap();
                        tokio::spawn(serve(s));
                    }
                });
            });
            format!("http://{addr}")
        });
        set_test_endpoints(base);
        let _ = TEST_BASE.set(base.clone());
    }

    fn http() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().build().unwrap()
    }

    /// Like [`interactive_client`] but never using a system proxy, for the
    /// local mock.
    fn interactive_http() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .cookie_store(true)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn refresh_token_full_login() {
        mock();
        let login =
            login_with_refresh_token(&http(), &MsClient::live("00000000402b5328"), "good-rt")
                .await
                .unwrap();
        assert_eq!(login.profile.name, "Notch");
        assert_eq!(login.mc_token, "mc-token");
        assert_eq!(login.new_refresh_token.as_deref(), Some("rotated-rt"));
        assert!(login.mc_expires_at > chrono::Utc::now().timestamp());
    }

    #[tokio::test]
    async fn client_auto_detection() {
        mock();
        let (client, login) = detect_client_and_login(&http(), "good-rt").await.unwrap();
        assert_eq!(client.client_id, "00000000402b5328");
        assert_eq!(login.profile.name, "Notch");
    }

    #[tokio::test]
    async fn bad_refresh_token_message() {
        mock();
        let err = login_with_refresh_token(&http(), &MsClient::live("00000000402b5328"), "nope")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("invalid_grant"), "{err}");
        assert!(err.contains("Sign in again"), "{err}");
    }

    #[tokio::test]
    async fn child_account_message() {
        mock();
        let err =
            login_with_refresh_token(&http(), &MsClient::live("00000000402b5328"), "child-rt")
                .await
                .unwrap_err()
                .to_string();
        assert!(err.contains("child account"), "{err}");
        assert!(err.contains("2148916238"), "{err}");
    }

    #[tokio::test]
    async fn no_game_message() {
        mock();
        let err =
            login_with_refresh_token(&http(), &MsClient::live("00000000402b5328"), "nogame-rt")
                .await
                .unwrap_err()
                .to_string();
        assert!(err.contains("doesn't own Minecraft"), "{err}");
    }

    #[tokio::test]
    async fn device_code_flow() {
        mock();
        let client = MsClient::live("00000000441cc96b");
        let code = start_device_code(&http(), &client).await.unwrap();
        assert_eq!(code.user_code, "ABCD-EFGH");
        assert_eq!(
            code.link_with_code(),
            "https://www.microsoft.com/link?otc=ABCD-EFGH"
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let tokens = poll_device_code(&http(), &client, &code, cancel)
            .await
            .unwrap();
        assert_eq!(tokens.access_token, "ms-access");
        assert_eq!(tokens.refresh_token.as_deref(), Some("device-rt"));
        let (profile, mc) =
            login_with_ms_access_token(&http(), &client.flavor, &tokens.access_token)
                .await
                .unwrap();
        assert_eq!(profile.name, "Notch");
        assert_eq!(mc.access_token, "mc-token");
    }

    #[tokio::test]
    async fn credentials_login_flow() {
        mock();
        let client = MsClient::live("00000000402b5328");
        let tokens =
            login_with_credentials(&interactive_http(), &client, "me@example.com", "correct-password")
                .await
                .unwrap();
        assert_eq!(tokens.access_token, "ms-access");
        assert_eq!(tokens.refresh_token.as_deref(), Some("cred-rt"));
        // the access token then completes a normal Minecraft login
        let (profile, mc) =
            login_with_ms_access_token(&interactive_http(), &client.flavor, &tokens.access_token)
                .await
                .unwrap();
        assert_eq!(profile.name, "Notch");
        assert_eq!(mc.access_token, "mc-token");
    }

    #[tokio::test]
    async fn credentials_wrong_password() {
        mock();
        let client = MsClient::live("00000000402b5328");
        let err = login_with_credentials(&interactive_http(), &client, "me@example.com", "nope")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("incorrect"), "{err}");
    }

    #[tokio::test]
    async fn cookie_login_flow() {
        mock();
        let client = MsClient::live("00000000402b5328");
        let tokens = login_with_cookies(
            &interactive_http(),
            &client,
            "__Host-MSAAUTHP=abc; MSPAuth=def",
        )
        .await
        .unwrap();
        // prompt=none is denied; it recovers through the plain SSO authorize
        assert_eq!(tokens.access_token, "ms-access");
        assert_eq!(tokens.refresh_token.as_deref(), Some("cookie-rt"));
    }

    #[tokio::test]
    async fn cookie_login_insufficient_cookies() {
        mock();
        let client = MsClient::live("00000000402b5328");
        let err = login_with_cookies(&interactive_http(), &client, "MSPAuth=invalid")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("interactive"), "{err}");
        assert!(err.contains("login.live.com"), "{err}");
    }

    #[test]
    fn cookie_header_parsing() {
        // raw header, keeps order
        let raw = parse_cookie_header("__Host-MSAAUTHP=a; MSPAuth=b").unwrap();
        assert_eq!(raw, "__Host-MSAAUTHP=a; MSPAuth=b");

        // Netscape cookie jar, filtered to login.live.com
        let jar = "# Netscape HTTP Cookie File\n\
            .live.com\tTRUE\t/\tTRUE\t0\tMSPAuth\tjarval\n\
            #HttpOnly_login.live.com\tFALSE\t/\tTRUE\t0\t__Host-MSAAUTHP\thostval\n\
            .example.com\tTRUE\t/\tFALSE\t0\tOTHER\tnope\n";
        let parsed = parse_cookie_header(jar).unwrap();
        assert!(parsed.contains("MSPAuth=jarval"), "{parsed}");
        assert!(parsed.contains("__Host-MSAAUTHP=hostval"), "{parsed}");
        assert!(!parsed.contains("OTHER"), "{parsed}");

        // Cookie-Editor JSON export
        let json = r#"[{"domain":".live.com","name":"MSPAuth","value":"jsonval"},
            {"domain":".other.com","name":"X","value":"no"}]"#;
        let parsed = parse_cookie_header(json).unwrap();
        assert_eq!(parsed, "MSPAuth=jsonval");

        assert!(parse_cookie_header("   ").is_err());
    }

    #[test]
    fn cookie_bulk_splitting() {
        // delimiter-separated blocks
        let blocks = split_cookie_blocks("MSPAuth=a\n---\nMSPAuth=b\n===\nMSPAuth=c");
        assert_eq!(blocks.len(), 3);
        assert_eq!(blocks[1], "MSPAuth=b");

        // several raw headers, one per line
        let blocks = split_cookie_blocks("__Host-MSAAUTHP=a; MSPAuth=b\n__Host-MSAAUTHP=c; MSPAuth=d");
        assert_eq!(blocks.len(), 2);

        // two Cookie-Editor JSON arrays run together
        let blocks = split_cookie_blocks(
            r#"[{"name":"a","value":"1"}][{"name":"b","value":"2"}]"#,
        );
        assert_eq!(blocks.len(), 2);
        assert!(blocks[0].contains("\"a\""));
        assert!(blocks[1].contains("\"b\""));

        // a single cookie jar stays one block
        let jar = ".live.com\tTRUE\t/\tTRUE\t0\tMSPAuth\tx\n.live.com\tTRUE\t/\tTRUE\t0\tMSPProf\ty";
        assert_eq!(split_cookie_blocks(jar).len(), 1);

        // a single raw header stays one block
        assert_eq!(split_cookie_blocks("MSPAuth=only").len(), 1);
        assert!(split_cookie_blocks("   ").is_empty());
    }

    #[tokio::test]
    async fn device_code_cancel() {
        mock();
        let client = MsClient::live("00000000441cc96b");
        let code = DeviceCode {
            user_code: "X".into(),
            device_code: "dc-1".into(),
            verification_uri: "https://www.microsoft.com/link".into(),
            expires_in: 900,
            interval: 5,
        };
        let cancel = Arc::new(AtomicBool::new(true));
        let err = poll_device_code(&http(), &client, &code, cancel)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("cancelled"));
    }

    #[tokio::test]
    async fn azure_tokens_use_d_prefix() {
        mock();
        let xbl = xbox_user_authenticate(&http(), &MsFlavor::Azure, "ms-azure")
            .await
            .unwrap();
        assert_eq!(xbl.token, "xbl-token");
        assert_eq!(xbl.user_hash, "uhs123");
    }
}

/// Checks against the real services (needs internet): run with
/// `cargo test --lib live_ -- --ignored --nocapture`.
#[cfg(test)]
mod live_tests {
    use super::*;

    fn run<F: Future>(f: F) -> F::Output {
        crate::runtime::block_on(f)
    }

    fn fail<T>(r: anyhow::Result<T>) -> anyhow::Error {
        match r {
            Ok(_) => panic!("expected an error"),
            Err(e) => e,
        }
    }

    #[test]
    #[ignore]
    fn live_endpoints_reject_bogus_tokens_cleanly() {
        let http = http_client(None).unwrap();
        let live = MsClient::live(crate::config::MS_CLIENT_PRESETS[0].1);
        let dc = run(start_device_code(&http, &live)).unwrap();
        println!("device code: {} at {}", dc.user_code, dc.link_with_code());
        let e = fail(run(refresh_ms_token(&http, &live, "M.C123_BAY.bogus")));
        println!("refresh: {e:#}");
        let e = fail(run(xbox_user_authenticate(&http, &live.flavor, "EwBogus")));
        println!("xbox: {e:#}");
        let e = fail(run(xsts_authorize(&http, "bogus")));
        println!("xsts: {e:#}");
        let fake = XboxToken {
            token: "bogus".into(),
            user_hash: "123".into(),
        };
        let e = fail(run(minecraft_login(&http, &fake)));
        println!("mc login: {e:#}");
        let e = fail(run(minecraft_profile(&http, "bogus")));
        println!("profile: {e:#}");
    }
}
