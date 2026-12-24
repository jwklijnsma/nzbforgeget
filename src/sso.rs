//! Optional single sign-on with authentik or any OpenID Connect provider: authorization code flow
//! with PKCE, `state` and `nonce`.
//!
//! The ID token comes straight from the provider's token endpoint over TLS with the client secret, so
//! its signature is not checked again (OpenID Connect Core 3.1.3.7, rule 6); issuer, audience, expiry
//! and nonce are. Sessions live in the cache.
//!
//! A signed-in browser uses the web page on its session cookie; with single sign-on on, the page
//! no longer asks for an API key. API keys stay what programs (Sonarr, Radarr) sign in with.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use laravel::cache;
use laravel::config::Section;
use laravel::db::{self, col, values};
use laravel::http::{IntoResponse, Redirect, Request, Response, StatusCode, client};
use laravel::prelude::*;
use laravel::time::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::jobs;

const SESSION_COOKIE: &str = "nzbforgeget_session";
/// Holds state, nonce and PKCE verifier between /auth/login and /auth/callback, so only the browser
/// that started a login can finish it and nothing is stored here for one that doesn't.
const LOGIN_COOKIE: &str = "nzbforgeget_login";
const LOGIN_SECONDS: u64 = 600;

#[derive(Clone, Section)]
pub struct Sso {
    #[env("NZBFORGEGET_OIDC_ISSUER")]
    pub issuer: Option<String>,
    #[env("NZBFORGEGET_OIDC_CLIENT_ID")]
    pub client_id: Option<String>,
    #[env("NZBFORGEGET_OIDC_CLIENT_SECRET")]
    pub client_secret: Option<String>,
    #[env("NZBFORGEGET_OIDC_CLIENT_SECRET_FILE")]
    pub client_secret_file: Option<String>,
    /// The address users open.
    #[env("NZBFORGEGET_PUBLIC_URL")]
    pub public_url: Option<String>,
    #[env("NZBFORGEGET_OIDC_ALLOWED_GROUPS")]
    pub allowed_groups: Option<String>,
    #[env("NZBFORGEGET_OIDC_ADMIN_GROUPS")]
    pub admin_groups: Option<String>,
    #[env("NZBFORGEGET_OIDC_SESSION_HOURS")]
    pub session_hours: Option<String>,
    /// With single sign-on on: also let people sign in to the web page with an API key.
    #[env("NZBFORGEGET_LOCAL_LOGIN")]
    pub local_login: Option<String>,
}

fn set(value: &Option<String>) -> Option<&str> {
    value.as_deref().map(str::trim).filter(|v| !v.is_empty())
}

fn list(value: &Option<String>) -> Vec<&str> {
    set(value)
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect()
}

struct Provider<'a> {
    issuer: &'a str,
    client_id: &'a str,
    client_secret: String,
    public_url: &'a str,
}

impl Sso {
    pub fn enabled(&self) -> bool {
        set(&self.issuer).is_some()
    }

    /// Whether the web page takes API keys: always without single sign-on, with it only on request.
    pub fn local_login(&self) -> bool {
        !self.enabled()
            || set(&self.local_login).is_some_and(|v| {
                matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on")
            })
    }

    fn provider(&self) -> Result<Provider<'_>, String> {
        let secret = set(&self.client_secret).map(str::to_string).or_else(|| {
            let path = set(&self.client_secret_file)?;
            std::fs::read_to_string(path)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        });
        match (
            set(&self.issuer),
            set(&self.client_id),
            secret,
            set(&self.public_url),
        ) {
            (Some(issuer), Some(client_id), Some(client_secret), Some(public_url)) => {
                Ok(Provider {
                    issuer: issuer.trim_end_matches('/'),
                    client_id,
                    client_secret,
                    public_url: public_url.trim_end_matches('/'),
                })
            }
            _ => Err(
                "NZBFORGEGET_OIDC_ISSUER is set, but not all of NZBFORGEGET_OIDC_CLIENT_ID, \
                      NZBFORGEGET_OIDC_CLIENT_SECRET and NZBFORGEGET_PUBLIC_URL"
                    .into(),
            ),
        }
    }

    fn session_seconds(&self) -> u64 {
        let hours: f64 = set(&self.session_hours)
            .and_then(|h| h.parse().ok())
            .unwrap_or(12.0);
        (hours.clamp(0.1, 24.0 * 365.0) * 3600.0) as u64
    }

    fn cookie(&self, name: &str, value: &str, max_age: u64) -> String {
        let secure = if set(&self.public_url).is_some_and(|u| u.starts_with("https://")) {
            "; Secure"
        } else {
            ""
        };
        // Lax, not Strict: the browser comes back from the provider on a cross-site redirect.
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
    }
}

/// A path on this site, or "/". "//host" and "/\host" are read by browsers as another site.
pub fn safe_next(path: &str) -> &str {
    let bad = !path.starts_with('/')
        || path.starts_with("//")
        || path.contains('\\')
        || path.len() > 1024
        || path.chars().any(|c| c.is_control());
    if bad { "/" } else { path }
}

fn base64(data: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(data)
}

fn base64_decode(value: &str) -> Vec<u8> {
    URL_SAFE_NO_PAD
        .decode(value.trim_end_matches('='))
        .unwrap_or_default()
}

pub fn random(bytes: usize) -> laravel::Result<Vec<u8>> {
    let mut out = vec![0; bytes];
    aws_lc_rs::rand::fill(&mut out).map_err(|_| std::io::Error::other("no random numbers"))?;
    Ok(out)
}

fn token() -> laravel::Result<String> {
    Ok(base64(&random(32)?))
}

fn read_cookie<'a>(request: &'a Request, name: &str) -> Option<&'a str> {
    request
        .header("cookie")?
        .split(';')
        .filter_map(|pair| pair.trim().split_once('='))
        .find(|(key, _)| *key == name)
        .map(|(_, value)| value)
}

fn refuse(status: StatusCode, message: &'static str) -> Response {
    (status, message).into_response()
}

fn off() -> Response {
    refuse(StatusCode::NOT_FOUND, "single sign-on is not configured")
}

const NO_ANSWER: &str = "login failed: the identity provider did not answer";

fn redirect(to: String, cookies: &[String]) -> laravel::Result<Response> {
    let mut response = Redirect::to(to).into_response();
    for cookie in cookies {
        response.headers_mut().append("set-cookie", cookie.parse()?);
    }
    Ok(response)
}

/// The provider's discovery document.
async fn discovery(issuer: &str) -> Result<Value, String> {
    let url = format!("{issuer}/.well-known/openid-configuration");
    let response = client::get(url)
        .timeout(10.seconds())
        .await
        .map_err(|e| e.to_string())?;
    let found: Value = response.json().map_err(|e| e.to_string())?;
    if found["issuer"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
        != issuer
    {
        return Err("issuer in the discovery document does not match".into());
    }
    Ok(found)
}

pub async fn info(sso: Section<Sso>) -> Json<Value> {
    Json(json!({ "enabled": sso.enabled(), "local": sso.local_login() }))
}

#[laravel::query]
struct LoginQuery {
    next: Option<String>,
}

pub async fn login(sso: Section<Sso>, request: Request) -> laravel::Result<Response> {
    if !sso.enabled() {
        return Ok(off());
    }
    let next: LoginQuery = request.query().await?;
    let found = match sso.provider() {
        Ok(provider) => discovery(provider.issuer).await.map(|d| (provider, d)),
        Err(error) => Err(error),
    };
    let (provider, document) = match found {
        Ok(found) => found,
        Err(error) => {
            tracing::warn!("single sign-on: {error}");
            return Ok(refuse(StatusCode::BAD_GATEWAY, NO_ANSWER));
        }
    };
    let (state, nonce, verifier) = (token()?, token()?, token()?);
    let challenge =
        base64(aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, verifier.as_bytes()).as_ref());
    let Some(endpoint) = document["authorization_endpoint"].as_str() else {
        return Ok(refuse(StatusCode::BAD_GATEWAY, NO_ANSWER));
    };
    let mut url = client::reqwest::Url::parse(endpoint).map_err(std::io::Error::other)?;
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", provider.client_id)
        .append_pair(
            "redirect_uri",
            &format!("{}/auth/callback", provider.public_url),
        )
        .append_pair("scope", "openid profile email")
        .append_pair("state", &state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &challenge)
        .append_pair("code_challenge_method", "S256");
    let next = safe_next(next.next.as_deref().unwrap_or("/"));
    let pending = format!("{state}.{nonce}.{verifier}.{}", base64(next.as_bytes()));
    redirect(
        url.to_string(),
        &[sso.cookie(LOGIN_COOKIE, &pending, LOGIN_SECONDS)],
    )
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Session {
    pub user: String,
    pub groups: Vec<String>,
    expires: i64,
}

fn cache_key(id: &str) -> String {
    let digest = aws_lc_rs::digest::digest(&aws_lc_rs::digest::SHA256, id.as_bytes());
    format!("sso:{}", base64(digest.as_ref()))
}

/// The live session of this browser.
pub async fn session(sso: &Sso, request: &Request) -> laravel::Result<Option<Session>> {
    let Some(id) =
        read_cookie(request, SESSION_COOKIE).filter(|id| sso.enabled() && !id.is_empty())
    else {
        return Ok(None);
    };
    let found: Option<Session> = cache::get(&cache_key(id)).await?;
    Ok(found.filter(|s| s.expires > Timestamp::now().as_second()))
}

async fn user_id(name: &str) -> laravel::Result<Option<i64>> {
    #[derive(db::FromRow)]
    struct Id {
        id: i64,
    }
    let found: Option<Id> = db::table("users")
        .filter(col("username").eq(name.to_string()))
        .first()
        .await?;
    Ok(found.map(|found| found.id))
}

/// Whether single sign-on made this user.
pub async fn is_sso_user(id: i64) -> laravel::Result<bool> {
    Ok(db::table("sso_users")
        .filter(col("user_id").eq(id))
        .count()
        .await?
        > 0)
}

#[laravel::query]
struct Callback {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

/// The claims of the ID token, when they are for this login.
fn claims(token: &str, issuer: &str, client_id: &str, nonce: &str) -> Result<Value, &'static str> {
    let payload = token.split('.').nth(1).ok_or("malformed ID token")?;
    let claims: Value =
        serde_json::from_slice(&base64_decode(payload)).map_err(|_| "malformed ID token")?;
    if claims["iss"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
        != issuer
    {
        return Err("ID token from another issuer");
    }
    let audience = &claims["aud"];
    let ours = audience.as_str() == Some(client_id)
        || audience
            .as_array()
            .is_some_and(|all| all.iter().any(|a| a.as_str() == Some(client_id)));
    if !ours {
        return Err("ID token for another client");
    }
    if claims["exp"].as_f64().unwrap_or(0.0) < Timestamp::now().as_second() as f64 {
        return Err("ID token expired");
    }
    if claims["nonce"].as_str() != Some(nonce) {
        return Err("nonce mismatch");
    }
    Ok(claims)
}

pub async fn callback(sso: Section<Sso>, request: Request) -> laravel::Result<Response> {
    if !sso.enabled() {
        return Ok(off());
    }
    let query: Callback = request.query().await?;
    let pending: Vec<String> = read_cookie(&request, LOGIN_COOKIE)
        .unwrap_or_default()
        .split('.')
        .map(str::to_string)
        .collect();
    let failed = |why: &str| {
        tracing::info!("single sign-on refused: {why}");
        Ok(refuse(StatusCode::FORBIDDEN, "login failed"))
    };
    let [state, nonce, verifier, next] = pending.as_slice() else {
        return failed("login expired or not started here");
    };
    if query.error.is_some() || state.is_empty() || query.state.as_deref() != Some(state) {
        return failed("refused by the provider, or another state");
    }
    let Some(code) = query.code.filter(|c| !c.is_empty()) else {
        return failed("no authorization code");
    };
    let provider = match sso.provider() {
        Ok(provider) => provider,
        Err(error) => return failed(&error),
    };
    let document = match discovery(provider.issuer).await {
        Ok(document) => document,
        Err(error) => {
            tracing::warn!("single sign-on: {error}");
            return Ok(refuse(StatusCode::BAD_GATEWAY, NO_ANSWER));
        }
    };
    let Some(endpoint) = document["token_endpoint"].as_str() else {
        return Ok(refuse(StatusCode::BAD_GATEWAY, NO_ANSWER));
    };
    let form = [
        ("grant_type", "authorization_code".to_string()),
        ("code", code),
        (
            "redirect_uri",
            format!("{}/auth/callback", provider.public_url),
        ),
        ("code_verifier", verifier.clone()),
    ];
    // A redirect would carry the client secret to whatever host it names.
    let answer = client::post(endpoint)
        .basic_auth(provider.client_id, provider.client_secret.as_str())
        .form(form)
        .configure_transport(|t| t.redirect(client::reqwest::redirect::Policy::none()))
        .timeout(10.seconds())
        .await;
    let answer: Value = match answer {
        Ok(response) if response.successful() => response.json().unwrap_or_default(),
        Ok(response) => return failed(&format!("token endpoint answered {}", response.status())),
        Err(error) => {
            tracing::warn!("single sign-on: {error}");
            return Ok(refuse(StatusCode::BAD_GATEWAY, NO_ANSWER));
        }
    };
    let id_token = answer["id_token"].as_str().unwrap_or_default();
    let claims = match claims(id_token, provider.issuer, provider.client_id, nonce) {
        Ok(claims) => claims,
        Err(why) => return failed(why),
    };
    let groups: Vec<String> = claims["groups"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .take(100)
        .map(str::to_string)
        .collect();
    let allowed = list(&sso.allowed_groups);
    if !allowed.is_empty() && !groups.iter().any(|g| allowed.contains(&g.as_str())) {
        return failed("the account is not in a group that may use this app");
    }
    let user: String = ["preferred_username", "email", "sub"]
        .iter()
        .find_map(|name| claims[*name].as_str().filter(|v| !v.is_empty()))
        .unwrap_or_default()
        .chars()
        .take(64)
        .collect();
    if user.is_empty() {
        return failed("no user name");
    }
    // The user of this account: made on the first login, admin when in an admin group. A name
    // that a user with an API key already has is refused, or an account called `admin` or
    // `sonarr` at the provider would become that user.
    let admins = list(&sso.admin_groups);
    let admin = groups.iter().any(|g| admins.contains(&g.as_str()));
    match user_id(&user).await? {
        None => {
            // A key nobody knows; `rotate-key` gives this user a real one for Sonarr or Radarr.
            let unknown = jobs::key_hash(&jobs::random_hex(32)?);
            db::table("users")
                .insert(values! { username: user.clone(), key_hash: unknown, is_admin: admin })
                .await?;
            let Some(id) = user_id(&user).await? else {
                return failed("the user could not be made");
            };
            db::table("sso_users")
                .insert(values! { user_id: id })
                .await?;
        }
        Some(id) if !is_sso_user(id).await? => {
            return failed("a user with an API key already has this name");
        }
        Some(id) if !admins.is_empty() => {
            db::table("users")
                .filter(col("id").eq(id))
                .update(values! { is_admin: admin })
                .await?;
        }
        Some(_) => {}
    }
    let seconds = sso.session_seconds();
    let id = token()?;
    let session = Session {
        user,
        groups,
        expires: Timestamp::now().as_second() + seconds as i64,
    };
    cache::put(&cache_key(&id), session, (seconds as i64).seconds()).await?;
    let next = String::from_utf8(base64_decode(next)).unwrap_or_default();
    redirect(
        safe_next(&next).to_string(),
        &[
            sso.cookie(SESSION_COOKIE, &id, seconds),
            sso.cookie(LOGIN_COOKIE, "", 0),
        ],
    )
}

pub async fn logout(sso: Section<Sso>, request: Request) -> laravel::Result<Response> {
    if !sso.enabled() {
        return Ok(off());
    }
    if let Some(id) = read_cookie(&request, SESSION_COOKIE) {
        cache::forget(&cache_key(id)).await?;
    }
    let end = match sso.provider() {
        Ok(provider) => discovery(provider.issuer)
            .await
            .ok()
            .and_then(|d| d["end_session_endpoint"].as_str().map(str::to_string)),
        Err(_) => None,
    };
    redirect(
        end.unwrap_or_else(|| "/".into()),
        &[sso.cookie(SESSION_COOKIE, "", 0)],
    )
}
