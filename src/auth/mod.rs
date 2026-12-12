//! Accounts: logging in, refreshing tokens and adapting them for Azalea.

pub mod microsoft;

use std::{fmt, pin::Pin, sync::Arc};

use anyhow::{Context, bail};
use azalea::{
    account::{Account, AccountTrait},
    auth::{
        certs::Certificates,
        sessionserver::{self, ClientSessionServerError, SessionServerJoinOpts},
    },
};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::config::{AccountEntry, AccountKind, ConfigStore, MsClient};
use microsoft::{McProfile, MsTokens, http_client};

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Refresh Microsoft tokens this long before they expire.
const REFRESH_MARGIN_SECS: i64 = 10 * 60;

/// An account that Azalea can join servers with, backed by our own token
/// handling so it works with refresh tokens, session IDs and device logins.
pub struct BasaltAccount {
    username: String,
    uuid: Uuid,
    access_token: Mutex<String>,
    certs: Mutex<Option<Certificates>>,
    refresher: Option<Refresher>,
}

impl fmt::Debug for BasaltAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // never print tokens
        f.debug_struct("BasaltAccount")
            .field("username", &self.username)
            .field("uuid", &self.uuid)
            .finish_non_exhaustive()
    }
}

/// Lets Azalea renew a Microsoft account's token if the session server says
/// it's invalid while joining.
#[derive(Clone)]
struct Refresher {
    store: ConfigStore,
    account_id: Uuid,
    auth_proxy: Option<String>,
}

impl AccountTrait for BasaltAccount {
    fn username(&self) -> &str {
        &self.username
    }

    fn uuid(&self) -> Uuid {
        self.uuid
    }

    fn access_token(&self) -> Option<String> {
        Some(self.access_token.lock().clone())
    }

    fn refresh(&self) -> BoxFuture<'_, Result<(), azalea::auth::AuthError>> {
        Box::pin(async move {
            let Some(refresher) = self.refresher.clone() else {
                tracing::warn!(
                    "{}: the session token was rejected and can't be renewed",
                    self.username
                );
                return Ok(());
            };
            match refresh_microsoft(
                &refresher.store,
                refresher.account_id,
                refresher.auth_proxy.as_deref(),
            )
            .await
            {
                Ok(login) => {
                    *self.access_token.lock() = login.mc_token;
                    *self.certs.lock() = None;
                }
                Err(e) => tracing::error!(
                    "{}: refreshing the Microsoft login failed: {e:#}",
                    self.username
                ),
            }
            Ok(())
        })
    }

    fn certs(&self) -> Option<Certificates> {
        self.certs.lock().clone()
    }

    fn set_certs(&self, certs: Certificates) {
        *self.certs.lock() = Some(certs);
    }

    fn join<'a>(
        &'a self,
        public_key: &'a [u8],
        private_key: &'a [u8; 16],
        server_id: &'a str,
        proxy: Option<reqwest::Proxy>,
    ) -> BoxFuture<'a, Result<(), ClientSessionServerError>> {
        Box::pin(async move {
            let access_token = self.access_token.lock().clone();
            sessionserver::join(SessionServerJoinOpts {
                access_token: &access_token,
                public_key,
                private_key,
                uuid: &self.uuid,
                server_id,
                proxy,
            })
            .await
        })
    }
}

/// A ready-to-use account for joining a server.
pub struct PlayIdentity {
    pub account: Account,
    pub username: String,
    pub uuid: Uuid,
}

fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

/// Prepare an account for joining: reuse a cached Minecraft token if it is
/// still fresh, otherwise log in again with the refresh token.
pub async fn prepare_account(
    store: &ConfigStore,
    account_id: Uuid,
    auth_proxy: Option<&str>,
) -> anyhow::Result<PlayIdentity> {
    let entry = store
        .read()
        .account(account_id)
        .cloned()
        .context("the account no longer exists")?;

    match &entry.kind {
        AccountKind::Offline => {
            let account = Account::offline(&entry.username);
            let uuid = account.uuid();
            Ok(PlayIdentity {
                account,
                username: entry.username.clone(),
                uuid,
            })
        }
        AccountKind::Session { access_token } => {
            let info = microsoft::decode_mc_token(access_token);
            if let Some(exp) = info.expires_at
                && exp <= now()
            {
                bail!(
                    "This session token expired {}. Session tokens can't be renewed; add a fresh one or use a refresh token instead.",
                    crate::util::relative_time(exp)
                );
            }
            let (username, uuid) = match (entry.uuid, info.uuid) {
                (Some(u), _) => (entry.username.clone(), u),
                (None, Some(u)) => (info.name.clone().unwrap_or(entry.username.clone()), u),
                (None, None) => {
                    let http = http_client(auth_proxy)?;
                    let profile = microsoft::minecraft_profile(&http, access_token).await?;
                    (profile.name, profile.id)
                }
            };
            Ok(PlayIdentity {
                account: BasaltAccount {
                    username: username.clone(),
                    uuid,
                    access_token: Mutex::new(access_token.clone()),
                    certs: Mutex::new(None),
                    refresher: None,
                }
                .into(),
                username,
                uuid,
            })
        }
        AccountKind::Microsoft { .. } => {
            let cached = match (&entry.mc_token, entry.token_expires, entry.uuid) {
                (Some(token), Some(exp), Some(uuid)) if exp - REFRESH_MARGIN_SECS > now() => {
                    Some((token.clone(), entry.username.clone(), uuid))
                }
                _ => None,
            };
            let (token, username, uuid) = match cached {
                Some(c) => c,
                None => {
                    let login = refresh_microsoft(store, account_id, auth_proxy).await?;
                    (login.mc_token, login.profile.name, login.profile.id)
                }
            };
            Ok(PlayIdentity {
                account: BasaltAccount {
                    username: username.clone(),
                    uuid,
                    access_token: Mutex::new(token),
                    certs: Mutex::new(None),
                    refresher: Some(Refresher {
                        store: store.clone(),
                        account_id,
                        auth_proxy: auth_proxy.map(str::to_owned),
                    }),
                }
                .into(),
                username,
                uuid,
            })
        }
    }
}

/// Log a Microsoft account in again using its refresh token, and save the
/// new tokens (Microsoft rotates refresh tokens, so the new one must be
/// stored or the account will stop working).
pub async fn refresh_microsoft(
    store: &ConfigStore,
    account_id: Uuid,
    auth_proxy: Option<&str>,
) -> anyhow::Result<microsoft::MsLogin> {
    let (refresh_token, client) = {
        let cfg = store.read();
        let entry = cfg
            .account(account_id)
            .context("the account no longer exists")?;
        match &entry.kind {
            AccountKind::Microsoft {
                refresh_token,
                client,
            } => (refresh_token.clone(), client.clone()),
            _ => bail!("not a Microsoft account"),
        }
    };
    let http = http_client(auth_proxy)?;
    let result = microsoft::login_with_refresh_token(&http, &client, &refresh_token).await;
    match &result {
        Ok(login) => {
            store.update(|cfg| {
                if let Some(entry) = cfg.account_mut(account_id) {
                    entry.username = login.profile.name.clone();
                    entry.uuid = Some(login.profile.id);
                    entry.mc_token = Some(login.mc_token.clone());
                    entry.token_expires = Some(login.mc_expires_at);
                    entry.last_ok = Some(true);
                    entry.last_status =
                        Some(format!("Logged in {}", crate::util::local_time_now()));
                    if let (Some(new_rt), AccountKind::Microsoft { refresh_token, .. }) =
                        (&login.new_refresh_token, &mut entry.kind)
                    {
                        *refresh_token = new_rt.clone();
                    }
                }
            });
            if let Err(e) = store.save_now() {
                tracing::error!("saving the rotated refresh token failed: {e:#}");
            }
        }
        Err(e) => {
            let msg = format!("{e:#}");
            store.update(|cfg| {
                if let Some(entry) = cfg.account_mut(account_id) {
                    entry.last_ok = Some(false);
                    entry.last_status = Some(msg);
                    entry.mc_token = None;
                }
            });
        }
    }
    result
}

/// Check that an account works and refresh its details.
pub async fn validate(
    store: &ConfigStore,
    account_id: Uuid,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let entry = store
        .read()
        .account(account_id)
        .cloned()
        .context("the account no longer exists")?;
    match &entry.kind {
        AccountKind::Offline => {
            set_status(
                store,
                account_id,
                true,
                "Offline account (no login needed)".into(),
            );
            Ok("Offline accounts don't need a login.".into())
        }
        AccountKind::Microsoft { .. } => {
            let login = refresh_microsoft(store, account_id, auth_proxy).await?;
            Ok(format!("Logged in as {}", login.profile.name))
        }
        AccountKind::Session { access_token } => {
            let http = http_client(auth_proxy)?;
            let info = microsoft::decode_mc_token(access_token);
            match microsoft::minecraft_profile(&http, access_token).await {
                Ok(profile) => {
                    let expires = info.expires_at;
                    store.update(|cfg| {
                        if let Some(e) = cfg.account_mut(account_id) {
                            e.username = profile.name.clone();
                            e.uuid = Some(profile.id);
                            e.token_expires = expires;
                            e.last_ok = Some(true);
                            e.last_status =
                                Some(format!("Valid {}", crate::util::local_time_now()));
                        }
                    });
                    Ok(format!("Session token is valid for {}", profile.name))
                }
                Err(e) => {
                    set_status(store, account_id, false, format!("{e:#}"));
                    Err(e)
                }
            }
        }
    }
}

fn set_status(store: &ConfigStore, account_id: Uuid, ok: bool, msg: String) {
    store.update(|cfg| {
        if let Some(e) = cfg.account_mut(account_id) {
            e.last_ok = Some(ok);
            e.last_status = Some(msg);
        }
    });
}

/// Insert a new account, or update the existing one with the same Minecraft
/// UUID and the same kind (keeping its proxy and note). A session token never
/// replaces a saved refresh token for the same player, or vice versa.
/// Returns the account's id.
pub fn upsert_account(store: &ConfigStore, new: AccountEntry) -> Uuid {
    let same_kind =
        |a: &AccountKind, b: &AccountKind| std::mem::discriminant(a) == std::mem::discriminant(b);
    let id = store.update(|cfg| {
        if let Some(uuid) = new.uuid
            && !matches!(new.kind, AccountKind::Offline)
            && let Some(existing) = cfg
                .accounts
                .iter_mut()
                .find(|a| a.uuid == Some(uuid) && same_kind(&a.kind, &new.kind))
        {
            existing.username = new.username.clone();
            existing.kind = new.kind.clone();
            existing.mc_token = new.mc_token.clone();
            existing.token_expires = new.token_expires;
            existing.last_ok = new.last_ok;
            existing.last_status = new.last_status.clone();
            return existing.id;
        }
        let id = new.id;
        cfg.accounts.push(new);
        id
    });
    if let Err(e) = store.save_now() {
        tracing::error!("saving accounts failed: {e:#}");
    }
    id
}

fn ms_entry(
    profile: &McProfile,
    refresh_token: String,
    client: MsClient,
    mc_token: String,
    expires: i64,
) -> AccountEntry {
    let mut entry = AccountEntry::new(
        &profile.name,
        Some(profile.id),
        AccountKind::Microsoft {
            refresh_token,
            client,
        },
    );
    entry.mc_token = Some(mc_token);
    entry.token_expires = Some(expires);
    entry.last_ok = Some(true);
    entry.last_status = Some(format!("Added {}", crate::util::local_time_now()));
    entry
}

/// Finish adding an account from the Microsoft device login.
pub async fn add_from_device_login(
    store: &ConfigStore,
    client: &MsClient,
    tokens: MsTokens,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let refresh_token = tokens
        .refresh_token
        .clone()
        .context("Microsoft didn't return a refresh token, so the account couldn't be saved")?;
    let http = http_client(auth_proxy)?;
    let (profile, mc) =
        microsoft::login_with_ms_access_token(&http, &client.flavor, &tokens.access_token).await?;
    let name = profile.name.clone();
    upsert_account(
        store,
        ms_entry(
            &profile,
            refresh_token,
            client.clone(),
            mc.access_token,
            mc.expires_at,
        ),
    );
    Ok(name)
}

/// Add an account from a pasted Microsoft refresh token. With `client` set
/// to `None`, the common client IDs are tried automatically.
pub async fn add_from_refresh_token(
    store: &ConfigStore,
    refresh_token: &str,
    client: Option<MsClient>,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let refresh_token = refresh_token.trim();
    let http = http_client(auth_proxy)?;
    let (client, login) = match client {
        Some(c) => {
            let login = microsoft::login_with_refresh_token(&http, &c, refresh_token).await?;
            (c, login)
        }
        None => microsoft::detect_client_and_login(&http, refresh_token).await?,
    };
    let rt = login
        .new_refresh_token
        .clone()
        .unwrap_or_else(|| refresh_token.to_owned());
    let name = login.profile.name.clone();
    upsert_account(
        store,
        ms_entry(
            &login.profile,
            rt,
            client,
            login.mc_token,
            login.mc_expires_at,
        ),
    );
    Ok(name)
}

/// The Microsoft client used for the email/password and cookie sign-in flows
/// (the Minecraft launcher client, like other Minecraft auth tools use).
fn default_login_client() -> MsClient {
    MsClient::live("00000000402b5328")
}

/// After an interactive sign-in (email/password or cookies) yields Microsoft
/// tokens, finish the Minecraft login and save the account like any other
/// Microsoft account, so it refreshes itself from then on.
async fn finish_token_login(
    store: &ConfigStore,
    http: &reqwest::Client,
    client: &MsClient,
    tokens: MsTokens,
) -> anyhow::Result<String> {
    let refresh_token = tokens.refresh_token.clone().context(
        "Microsoft didn't return a refresh token for this sign-in, so the account can't be saved. \
         Try the browser or refresh-token sign-in instead.",
    )?;
    let (profile, mc) =
        microsoft::login_with_ms_access_token(http, &client.flavor, &tokens.access_token).await?;
    let name = profile.name.clone();
    upsert_account(
        store,
        ms_entry(
            &profile,
            refresh_token,
            client.clone(),
            mc.access_token,
            mc.expires_at,
        ),
    );
    Ok(name)
}

/// Add an account by signing in with a Microsoft email and password. The
/// credentials are sent only to Microsoft's own sign-in and are never stored;
/// only the resulting refresh token is kept.
pub async fn add_from_credentials(
    store: &ConfigStore,
    email: &str,
    password: &str,
    client: Option<MsClient>,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let client = client.unwrap_or_else(default_login_client);
    let http = microsoft::interactive_client(auth_proxy)?;
    let tokens = microsoft::login_with_credentials(&http, &client, email, password).await?;
    finish_token_login(store, &http, &client, tokens).await
}

/// Add an account from pasted login.live.com session cookies (your own
/// browser's Microsoft session).
pub async fn add_from_cookies(
    store: &ConfigStore,
    cookie_input: &str,
    client: Option<MsClient>,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let client = client.unwrap_or_else(default_login_client);
    let http = microsoft::interactive_client(auth_proxy)?;
    let tokens = microsoft::login_with_cookies(&http, &client, cookie_input).await?;
    finish_token_login(store, &http, &client, tokens).await
}

/// Add an account from a session ID / Minecraft access token.
pub async fn add_session(
    store: &ConfigStore,
    input: &str,
    skip_validation: bool,
    auth_proxy: Option<&str>,
) -> anyhow::Result<String> {
    let (token, given_name, given_uuid) = microsoft::parse_session_input(input).context(
        "That doesn't look like a Minecraft access token (it should start with \"eyJ\").",
    )?;
    let info = microsoft::decode_mc_token(&token);
    if let Some(exp) = info.expires_at
        && exp <= now()
    {
        bail!(
            "This session token already expired {}.",
            crate::util::relative_time(exp)
        );
    }
    let (name, uuid, status) = if skip_validation {
        let name = given_name
            .or(info.name.clone())
            .context("Enter the username too (name:uuid:token) to add it without checking.")?;
        let uuid = given_uuid
            .or(info.uuid)
            .context("Enter the UUID too (name:uuid:token) to add it without checking.")?;
        (name, uuid, "Added without validation".to_owned())
    } else {
        let http = http_client(auth_proxy)?;
        let profile = microsoft::minecraft_profile(&http, &token).await?;
        (
            profile.name,
            profile.id,
            format!("Valid {}", crate::util::local_time_now()),
        )
    };
    let mut entry = AccountEntry::new(
        &name,
        Some(uuid),
        AccountKind::Session {
            access_token: token,
        },
    );
    entry.token_expires = info.expires_at;
    entry.last_ok = Some(true);
    entry.last_status = Some(status);
    upsert_account(store, entry);
    Ok(name)
}

/// Add an offline-mode account.
pub fn add_offline(store: &ConfigStore, name: &str) -> anyhow::Result<String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 16 {
        bail!("Usernames must be 1-16 characters long.");
    }
    if name.chars().any(|c| c.is_whitespace()) {
        bail!("Usernames can't contain spaces.");
    }
    if store
        .read()
        .accounts
        .iter()
        .any(|a| matches!(a.kind, AccountKind::Offline) && a.username.eq_ignore_ascii_case(name))
    {
        bail!("An offline account named {name} already exists.");
    }
    let mut entry = AccountEntry::new(name, None, AccountKind::Offline);
    entry.last_ok = Some(true);
    entry.last_status = Some("Offline account".into());
    upsert_account(store, entry);
    Ok(name.to_owned())
}

/// Used by the UI to keep a device login cancellable.
pub type CancelFlag = Arc<std::sync::atomic::AtomicBool>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppPaths;

    fn temp_store(name: &str) -> ConfigStore {
        let dir = std::env::temp_dir().join(format!("basalt-test-{name}-{}", Uuid::new_v4()));
        ConfigStore::load(AppPaths::from_dir(dir)).unwrap()
    }

    #[tokio::test]
    async fn refresh_token_account_lifecycle() {
        microsoft::tests::mock();
        let store = temp_store("rt");
        // auto-detects the client, logs in, saves the *rotated* refresh token
        let name = add_from_refresh_token(&store, "  good-rt \n", None, None)
            .await
            .unwrap();
        assert_eq!(name, "Notch");
        let acc = store.read().accounts[0].clone();
        match &acc.kind {
            AccountKind::Microsoft {
                refresh_token,
                client,
            } => {
                assert_eq!(refresh_token, "rotated-rt");
                assert_eq!(client.client_id, "00000000402b5328");
            }
            other => panic!("wrong kind {other:?}"),
        }
        assert_eq!(acc.mc_token.as_deref(), Some("mc-token"));
        assert_eq!(
            acc.uuid.unwrap().simple().to_string(),
            "069a79f444e94726a5befca90e38aaf5"
        );

        // the cached token is reused for joining
        let id = acc.id;
        let ident = prepare_account(&store, id, None).await.unwrap();
        assert_eq!(ident.username, "Notch");
        assert_eq!(ident.account.access_token().as_deref(), Some("mc-token"));

        // an explicit refresh rotates the refresh token again and saves it
        refresh_microsoft(&store, id, None).await.unwrap();
        match &store.read().account(id).unwrap().kind {
            AccountKind::Microsoft { refresh_token, .. } => {
                assert_eq!(refresh_token, "rotated-rt-2")
            }
            _ => unreachable!(),
        }
        // and it was written to disk, encrypted on Windows / plain elsewhere
        let saved = std::fs::read_to_string(&store.paths.config_file).unwrap();
        assert!(saved.contains("Notch"));

        // adding the same player again updates instead of duplicating
        add_offline(&store, "Steve").unwrap();
        assert_eq!(store.read().accounts.len(), 2);
    }

    #[tokio::test]
    async fn session_token_is_validated() {
        microsoft::tests::mock();
        let store = temp_store("session");
        // a token Mojang rejects
        let jwt = "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ4In0.sig";
        assert!(add_session(&store, jwt, false, None).await.is_err());
        // without checking, the name and UUID must be given
        let err = add_session(&store, jwt, true, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("username") || err.contains("UUID"), "{err}");
        let name = add_session(
            &store,
            &format!("Bob:069a79f444e94726a5befca90e38aaf5:{jwt}"),
            true,
            None,
        )
        .await
        .unwrap();
        assert_eq!(name, "Bob");
        let id = store.read().accounts[0].id;
        let ident = prepare_account(&store, id, None).await.unwrap();
        assert_eq!(ident.username, "Bob");
        assert_eq!(ident.account.access_token().as_deref(), Some(jwt));
    }

    #[test]
    fn session_does_not_replace_refresh_token_account() {
        let store = temp_store("upsert");
        let uuid = Uuid::new_v4();
        let mut ms = AccountEntry::new(
            "A",
            Some(uuid),
            AccountKind::Microsoft {
                refresh_token: "rt".into(),
                client: MsClient::live("00000000402b5328"),
            },
        );
        ms.proxy = Some(Uuid::new_v4());
        upsert_account(&store, ms);
        upsert_account(
            &store,
            AccountEntry::new(
                "A",
                Some(uuid),
                AccountKind::Session {
                    access_token: "t".into(),
                },
            ),
        );
        assert_eq!(
            store.read().accounts.len(),
            2,
            "a session token must not overwrite the refresh token"
        );
        // same kind updates in place and keeps the proxy
        upsert_account(
            &store,
            AccountEntry::new(
                "A2",
                Some(uuid),
                AccountKind::Microsoft {
                    refresh_token: "rt2".into(),
                    client: MsClient::live("00000000402b5328"),
                },
            ),
        );
        let cfg = store.read();
        assert_eq!(cfg.accounts.len(), 2);
        let m = cfg
            .accounts
            .iter()
            .find(|a| matches!(a.kind, AccountKind::Microsoft { .. }))
            .unwrap();
        assert_eq!(m.username, "A2");
        assert!(m.proxy.is_some());
    }
}
