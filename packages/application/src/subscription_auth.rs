use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use velune_conversation::authentication::{
    AuthenticationEvent, AuthenticationNotification, LoginProgress,
};
use velune_gateway::{CredentialResolutionError, ResolvedCredential};

mod account_data;
mod login;

pub(crate) use account_data::{
    AccountAnalyticsKind, AccountDataEndpoint, account_identity, read_provider_account_data,
    read_usage,
};
pub(crate) use login::Login;

pub(crate) const ENDPOINT: &str = crate::CODEX_SUBSCRIPTION_ENDPOINT;
const ISSUER: &str = "https://auth.openai.com";
const CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
const CALLBACK: &str = "http://localhost:1455/auth/callback";
const LIMIT: u64 = 64 * 1024;

#[derive(Serialize, Deserialize)]
struct Session {
    generation: u64,
    access_token: String,
    refresh_token: String,
    id_token: String,
    account_id: String,
    expires_at: u64,
    invalidated: bool,
}
#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    refresh_token: Option<String>,
    id_token: Option<String>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |v| v.as_secs())
}
fn failure() -> CredentialResolutionError {
    CredentialResolutionError::Unavailable
}
fn directory(home: &Path) -> Result<PathBuf, CredentialResolutionError> {
    let path = home.join("subscription-auth");
    fs::create_dir_all(&path).map_err(|_| failure())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).map_err(|_| failure())?;
    }
    Ok(path)
}
pub(crate) fn credential_path(home: &Path, id: &str) -> Result<PathBuf, CredentialResolutionError> {
    if id.is_empty()
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(CredentialResolutionError::InvalidContract);
    }
    Ok(home.join("subscription-auth").join(format!("{id}.json")))
}
fn path(home: &Path, id: &str) -> Result<PathBuf, CredentialResolutionError> {
    let path = credential_path(home, id)?;
    directory(home)?;
    Ok(path)
}
fn lock(home: &Path, id: &str) -> Result<(PathBuf, File), CredentialResolutionError> {
    let path = path(home, id)?;
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options
        .open(path.with_extension("lock"))
        .map_err(|_| failure())?;
    let deadline = std::time::Instant::now() + Duration::from_secs(35);
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(25))
            }
            _ => return Err(CredentialResolutionError::Timeout),
        }
    }
    Ok((path, file))
}
fn read(path: &Path) -> Result<Session, CredentialResolutionError> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| failure())?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| failure())?;
    if bytes.len() as u64 > LIMIT {
        return Err(CredentialResolutionError::InvalidContract);
    }
    serde_json::from_slice(&bytes).map_err(|_| CredentialResolutionError::InvalidContract)
}
fn write(path: &Path, session: &Session) -> Result<(), CredentialResolutionError> {
    crate::repository::commit(
        path,
        &serde_json::to_vec(session).map_err(|_| CredentialResolutionError::InvalidContract)?,
    )
    .map_err(|_| failure())
}
fn claims(token: &str) -> Option<Value> {
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token.split('.').nth(1)?).ok()?).ok()
}
fn nonempty(value: &str) -> bool {
    !value.is_empty() && !value.chars().any(char::is_control)
}
fn merge(
    tokens: Tokens,
    previous: Option<&Session>,
    generation: u64,
) -> Result<Session, CredentialResolutionError> {
    if !nonempty(&tokens.access_token) {
        return Err(CredentialResolutionError::InvalidContract);
    }
    let refresh_token = tokens
        .refresh_token
        .or_else(|| previous.map(|p| p.refresh_token.clone()))
        .filter(|v| nonempty(v))
        .ok_or(CredentialResolutionError::InvalidContract)?;
    let id_token = tokens
        .id_token
        .or_else(|| previous.map(|p| p.id_token.clone()))
        .ok_or(CredentialResolutionError::InvalidContract)?;
    let access = claims(&tokens.access_token).ok_or(CredentialResolutionError::InvalidContract)?;
    let identity = claims(&id_token).ok_or(CredentialResolutionError::InvalidContract)?;
    let subject = identity["sub"]
        .as_str()
        .filter(|v| nonempty(v))
        .ok_or(CredentialResolutionError::InvalidContract)?;
    if previous.is_some_and(|old| {
        claims(&old.id_token)
            .and_then(|v| v["sub"].as_str().map(str::to_owned))
            .as_deref()
            != Some(subject)
    }) {
        return Err(CredentialResolutionError::StaleBinding);
    }
    let account_id = identity["https://api.openai.com/auth"]["chatgpt_account_id"]
        .as_str()
        .or_else(|| access["https://api.openai.com/auth"]["chatgpt_account_id"].as_str())
        .filter(|v| nonempty(v))
        .ok_or(CredentialResolutionError::InvalidContract)?
        .to_owned();
    if previous.is_some_and(|p| p.account_id != account_id) {
        return Err(CredentialResolutionError::StaleBinding);
    }
    let expires_at = access["exp"]
        .as_u64()
        .filter(|expiry| *expiry > now())
        .ok_or(CredentialResolutionError::InvalidContract)?;
    Ok(Session {
        generation,
        access_token: tokens.access_token,
        refresh_token,
        id_token,
        account_id,
        expires_at,
        invalidated: false,
    })
}
fn credential(session: Session) -> ResolvedCredential {
    ResolvedCredential {
        material: velune_gateway::CredentialMaterial::Http {
            authorization: velune_gateway::HttpAuthorization::Bearer(session.access_token),
            account_id: Some(session.account_id.clone()),
        },
        recovery: velune_gateway::CredentialRecovery::Refreshable {
            identity: format!("{}:{}", session.generation, session.account_id),
        },
        request_capabilities: Default::default(),
    }
}
async fn exchange(form: &[(&str, &str)]) -> Result<Tokens, CredentialResolutionError> {
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .retry(reqwest::retry::never())
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| failure())?
        .post(format!("{ISSUER}/oauth/token"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(
            url::form_urlencoded::Serializer::new(String::new())
                .extend_pairs(form.iter().copied())
                .finish(),
        )
        .send()
        .await
        .map_err(|_| failure())?;
    let status = response.status();
    let mut response = response;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure())? {
        if bytes.len() + chunk.len() > LIMIT as usize {
            return Err(CredentialResolutionError::InvalidContract);
        }
        bytes.extend_from_slice(&chunk);
    }
    if !status.is_success() {
        let code = serde_json::from_slice::<Value>(&bytes).ok().and_then(|v| {
            v["error"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| v["error"]["code"].as_str().map(str::to_owned))
        });
        return Err(
            if status == reqwest::StatusCode::UNAUTHORIZED
                || code.as_deref().is_some_and(|v| {
                    matches!(
                        v,
                        "invalid_grant"
                            | "refresh_token_reused"
                            | "refresh_token_expired"
                            | "refresh_token_invalidated"
                    )
                })
            {
                CredentialResolutionError::AuthenticationExpired
            } else {
                failure()
            },
        );
    }
    serde_json::from_slice(&bytes).map_err(|_| CredentialResolutionError::InvalidContract)
}
fn runtime() -> Result<tokio::runtime::Runtime, CredentialResolutionError> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| failure())
}

pub(crate) async fn resolve(
    home: PathBuf,
    id: String,
    generation: u64,
    rejected: Option<String>,
) -> Result<ResolvedCredential, CredentialResolutionError> {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let (path, _lock) = lock(&home, &id)?;
            let mut session = read(&path)?;
            if session.generation != generation {
                return Err(CredentialResolutionError::StaleBinding);
            }
            if session.invalidated {
                return Err(CredentialResolutionError::AuthenticationExpired);
            }
            let refresh = rejected
                .as_ref()
                .is_some_and(|token| *token == session.access_token)
                || session.expires_at <= now().saturating_add(60);
            if !refresh {
                return Ok(credential(session));
            }
            let result = runtime()?.block_on(exchange(&[
                ("grant_type", "refresh_token"),
                ("client_id", CLIENT_ID),
                ("refresh_token", &session.refresh_token),
            ]));
            let tokens = match result {
                Ok(tokens) => tokens,
                Err(CredentialResolutionError::AuthenticationExpired) => {
                    session.invalidated = true;
                    write(&path, &session)?;
                    return Err(CredentialResolutionError::AuthenticationExpired);
                }
                Err(error) => return Err(error),
            };
            let rotated = tokens.refresh_token.clone();
            let replacement = match merge(tokens, Some(&session), generation) {
                Ok(value) => value,
                Err(error) => {
                    if let Some(refresh) = rotated.filter(|v| nonempty(v)) {
                        session.refresh_token = refresh;
                    }
                    session.invalidated = true;
                    write(&path, &session)?;
                    return Err(error);
                }
            };
            write(&path, &replacement)?;
            Ok(credential(replacement))
        })();
        let _ = send.send(result);
    });
    receive.await.map_err(|_| failure())?
}
pub(crate) async fn invalidate(home: PathBuf, id: String, generation: u64, rejected: String) {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let result = (|| {
            let (path, _lock) = lock(&home, &id)?;
            let mut session = read(&path)?;
            if session.generation == generation && session.access_token == rejected {
                session.invalidated = true;
                write(&path, &session)?;
            }
            Ok::<_, CredentialResolutionError>(())
        })();
        if result.is_err() {
            tracing::warn!(event = "subscription_invalidation_persist_failed");
        }
        let _ = send.send(());
    });
    let _ = receive.await;
}
pub(crate) fn status(home: &Path, id: &str, generation: u64) -> (bool, Option<String>) {
    let Some(session) = credential_path(home, id)
        .ok()
        .and_then(|p| read(&p).ok())
        .filter(|s| s.generation == generation)
    else {
        return (false, None);
    };
    let suffix: String = session
        .account_id
        .chars()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    (!session.invalidated, Some(format!("账户 {suffix}")))
}
pub(crate) fn remove(home: &Path, id: &str) -> Result<(), crate::Error> {
    let (path, _lock) = lock(home, id).map_err(|_| crate::Error::invalid("无法锁定订阅认证"))?;
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(crate::Error::invalid("无法删除订阅认证")),
    }
}

pub(crate) fn same_subscription(home: &Path, left: &str, right: &str) -> bool {
    let identity = |id: &str| -> Option<(String, String)> {
        let session = read(&path(home, id).ok()?).ok()?;
        let subject = claims(&session.id_token)?["sub"]
            .as_str()
            .filter(|v| nonempty(v))?
            .to_owned();
        Some((subject, session.account_id))
    };
    match (identity(left), identity(right)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Compare the local Codex login with the currently configured subscription.
/// Only the result of the comparison leaves this module.
pub(crate) fn matches_codex_login(home: &Path, id: &str, generation: u64, login: &[u8]) -> bool {
    fn identity(login: &[u8]) -> Option<(String, String)> {
        let auth: Value = serde_json::from_slice(login).ok()?;
        if auth
            .get("auth_mode")
            .is_some_and(|mode| mode.as_str() != Some("chatgpt"))
            || auth["OPENAI_API_KEY"].as_str().is_some_and(nonempty)
        {
            return None;
        }
        let tokens = &auth["tokens"];
        let claims = claims(tokens["id_token"].as_str()?)?;
        let subject = claims["sub"].as_str().filter(|value| nonempty(value))?;
        let account = tokens["account_id"]
            .as_str()
            .filter(|value| nonempty(value))?;
        Some((subject.to_owned(), account.to_owned()))
    }

    let Some((subject, account)) = identity(login) else {
        return false;
    };
    let Ok(session) = credential_path(home, id).and_then(|path| read(&path)) else {
        return false;
    };
    session.generation == generation
        && !session.invalidated
        && session.account_id == account
        && claims(&session.id_token)
            .and_then(|claims| claims["sub"].as_str().map(str::to_owned))
            .is_some_and(|saved| saved == subject)
}
