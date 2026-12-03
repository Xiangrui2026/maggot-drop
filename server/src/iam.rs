use std::{
    collections::HashMap,
    env,
    sync::Mutex,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, header};
use openidconnect::{
    AuthorizationCode, ClientId, ClientSecret, CsrfToken, IssuerUrl, Nonce, PkceCodeChallenge,
    PkceCodeVerifier, RedirectUrl, TokenResponse,
    core::{CoreAuthenticationFlow, CoreClient, CoreProviderMetadata},
    reqwest::{self, Url},
};

use crate::devices::{AccountId, Actor, digest, random_token};

pub const CALLBACK_PATH: &str = "/api/auth/callback";
const LOGIN_TTL: Duration = Duration::from_secs(300);
const SESSION_TTL: Duration = Duration::from_secs(2 * 3600);

struct PendingLogin {
    state: CsrfToken,
    nonce: Nonce,
    verifier: PkceCodeVerifier,
    expires: Instant,
}

struct Session {
    actor: Actor,
    expires: Instant,
}

pub struct Iam {
    issuer: IssuerUrl,
    id: ClientId,
    secret: ClientSecret,
    callback: RedirectUrl,
    http: reqwest::Client,
    origin: String,
    secure: bool,
    logins: Mutex<HashMap<[u8; 32], PendingLogin>>,
    sessions: Mutex<HashMap<[u8; 32], Session>>,
}

impl Iam {
    pub fn from_env() -> Result<Self> {
        let required = |name: &str| -> Result<String> {
            let value = env::var(name).with_context(|| format!("set {name}"))?;
            ensure!(!value.is_empty(), "set {name}");
            Ok(value)
        };
        let issuer = IssuerUrl::new(required("MAGGOTDROP_OIDC_ISSUER")?)?;
        let site = Url::parse(&required("MAGGOTDROP_WEB_ORIGIN")?)?;
        let origin = site.origin().ascii_serialization();
        ensure!(trusted_url(issuer.url()), "invalid OIDC issuer");
        ensure!(
            trusted_url(&site) && site.as_str() == format!("{origin}/"),
            "invalid web origin"
        );
        Ok(Self {
            issuer,
            id: ClientId::new(required("MAGGOTDROP_OIDC_CLIENT_ID")?),
            secret: ClientSecret::new(required("MAGGOTDROP_OIDC_CLIENT_SECRET")?),
            callback: RedirectUrl::new(format!("{origin}{CALLBACK_PATH}"))?,
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(10))
                .build()?,
            origin,
            secure: site.scheme() == "https",
            logins: Mutex::default(),
            sessions: Mutex::default(),
        })
    }

    async fn metadata(&self) -> Result<CoreProviderMetadata> {
        let metadata =
            CoreProviderMetadata::discover_async(self.issuer.clone(), &self.http).await?;
        let expected = self.issuer.url().origin();
        let same_origin = |url: &Url| trusted_url(url) && url.origin() == expected;
        ensure!(
            same_origin(metadata.authorization_endpoint().url())
                && metadata
                    .token_endpoint()
                    .is_some_and(|url| same_origin(url.url())),
            "invalid OIDC endpoints"
        );
        Ok(metadata)
    }

    pub async fn begin(&self, prior_login: Option<&str>) -> Result<(Url, String)> {
        let client = CoreClient::from_provider_metadata(
            self.metadata().await?,
            self.id.clone(),
            Some(self.secret.clone()),
        )
        .set_redirect_uri(self.callback.clone());
        let (challenge, verifier) = PkceCodeChallenge::new_random_sha256();
        let (url, state, nonce) = client
            .authorize_url(
                CoreAuthenticationFlow::AuthorizationCode,
                CsrfToken::new_random,
                Nonce::new_random,
            )
            .set_pkce_challenge(challenge)
            .url();
        let cookie = random_token()?;
        let mut logins = self.logins.lock().unwrap();
        let now = Instant::now();
        logins.retain(|_, pending| pending.expires > now);
        if let Some(prior) = prior_login {
            logins.remove(&digest(prior));
        }
        ensure!(logins.len() < 4096, "too many pending sign-ins");
        logins.insert(
            digest(&cookie),
            PendingLogin {
                state,
                nonce,
                verifier,
                expires: now + LOGIN_TTL,
            },
        );
        Ok((url, cookie))
    }

    pub async fn account(&self, browser: &str, state: &str, code: String) -> Result<AccountId> {
        let attempt = {
            let mut logins = self.logins.lock().unwrap();
            let key = digest(browser);
            let pending = logins.get(&key).context("missing login attempt")?;
            ensure!(
                Instant::now() < pending.expires && digest(pending.state.secret()) == digest(state),
                "invalid login state"
            );
            logins.remove(&key).unwrap()
        };
        let client = CoreClient::from_provider_metadata(
            self.metadata().await?,
            self.id.clone(),
            Some(self.secret.clone()),
        )
        .set_redirect_uri(self.callback.clone());
        let response = client
            .exchange_code(AuthorizationCode::new(code))?
            .set_pkce_verifier(attempt.verifier)
            .request_async(&self.http)
            .await?;
        let claims = response
            .id_token()
            .context("missing ID token")?
            .claims(&client.id_token_verifier(), &attempt.nonce)?;
        let subject = claims.subject().as_str();
        ensure!(
            !subject.is_empty()
                && !subject.chars().any(char::is_control)
                && claims
                    .authorized_party()
                    .is_none_or(|party| party == &self.id),
            "invalid OIDC subject or authorized party"
        );
        Ok(digest(&format!("{}\0{subject}", self.issuer.as_str())))
    }

    pub fn sign_in(&self, actor: Actor, previous: Option<&str>) -> Result<String> {
        let token = random_token()?;
        let mut sessions = self.sessions.lock().unwrap();
        let now = Instant::now();
        sessions.retain(|_, session| session.expires > now);
        if let Some(previous) = previous {
            sessions.remove(&digest(previous));
        }
        sessions.insert(
            digest(&token),
            Session {
                actor,
                expires: now + SESSION_TTL,
            },
        );
        Ok(token)
    }

    pub fn session(&self, token: &str) -> Option<Actor> {
        self.sessions
            .lock()
            .unwrap()
            .get(&digest(token))
            .filter(|session| session.expires > Instant::now())
            .map(|session| session.actor.clone())
    }

    pub fn sign_out(&self, token: &str) {
        self.sessions.lock().unwrap().remove(&digest(token));
    }

    pub fn same_origin(&self, headers: &HeaderMap) -> bool {
        headers
            .get(header::ORIGIN)
            .is_some_and(|origin| origin == self.origin.as_str())
    }

    pub fn content_security_policy(&self) -> String {
        let authority = self.origin.split_once("://").unwrap().1;
        let scheme = if self.secure { "wss" } else { "ws" };
        format!(
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self' {scheme}://{authority}; base-uri 'none'; frame-ancestors 'none'; form-action 'self'"
        )
    }

    pub fn login_cookie(&self, value: &str) -> String {
        self.cookie(self.login_name(), value, LOGIN_TTL)
    }

    pub fn session_cookie(&self, value: &str) -> String {
        self.cookie(self.session_name(), value, SESSION_TTL)
    }

    pub fn login_value<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie_value(headers, self.login_name())
    }

    pub fn session_value<'a>(&self, headers: &'a HeaderMap) -> Option<&'a str> {
        cookie_value(headers, self.session_name())
    }

    fn login_name(&self) -> &'static str {
        if self.secure {
            "__Host-maggotdrop_login"
        } else {
            "maggotdrop_login"
        }
    }

    fn session_name(&self) -> &'static str {
        if self.secure {
            "__Host-maggotdrop_session"
        } else {
            "maggotdrop_session"
        }
    }

    fn cookie(&self, name: &str, value: &str, ttl: Duration) -> String {
        let max_age = if value.is_empty() { 0 } else { ttl.as_secs() };
        let secure = if self.secure { "; Secure" } else { "" };
        format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={max_age}{secure}")
    }
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(key, value)| (key == name).then_some(value))
}

fn trusted_url(url: &Url) -> bool {
    url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && (url.scheme() == "https"
            || url.scheme() == "http"
                && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]")))
}
