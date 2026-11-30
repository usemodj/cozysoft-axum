use std::{env, sync::Arc, time::Duration};

use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::cookie::{Cookie, CookieJar, SameSite};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::{RngCore, rngs::OsRng};
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, postgres::PgPoolOptions};
use time::Duration as CookieDuration;
use tokio::sync::OnceCell;

const SESSION_COOKIE: &str = "cozysoft_session";
const FLOW_AGE: i64 = 600;
const SESSION_AGE: i64 = 7 * 24 * 60 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Provider {
    Google,
    Naver,
}

impl Provider {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "google" => Some(Self::Google),
            "naver" => Some(Self::Naver),
            _ => None,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Naver => "naver",
        }
    }

    fn flow_cookie(self) -> &'static str {
        match self {
            Self::Google => "cozysoft_oauth_google",
            Self::Naver => "cozysoft_oauth_naver",
        }
    }

    fn authorize_url(self) -> &'static str {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Naver => "https://nid.naver.com/oauth2.0/authorize",
        }
    }

    fn token_url(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::Naver => "https://nid.naver.com/oauth2.0/token",
        }
    }
}

struct Credentials {
    id: String,
    secret: String,
}

pub struct Auth {
    pub(crate) pool: PgPool,
    initialized: OnceCell<()>,
    client: reqwest::Client,
    site_url: Url,
    secure: bool,
    google: Option<Credentials>,
    naver: Option<Credentials>,
    admins: Vec<(Provider, String)>,
    #[cfg(test)]
    mock_provider: Option<Url>,
}

#[derive(Debug)]
pub(crate) struct AuthError {
    status: StatusCode,
    message: &'static str,
}

impl AuthError {
    fn bad_request(message: &'static str) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            message,
        }
    }

    pub(crate) fn unavailable() -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            message: "로그인을 사용할 수 없습니다. 서버 설정과 데이터베이스 연결을 확인해 주세요.",
        }
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let body = format!(
            "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>로그인 오류</title><p>{}</p><a href=\"/\">홈으로 돌아가기</a></html>",
            self.message
        );
        (
            self.status,
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            Html(body),
        )
            .into_response()
    }
}

pub(crate) fn internal(context: &'static str, error: impl std::fmt::Display) -> AuthError {
    eprintln!("{context}: {error}");
    AuthError::unavailable()
}

fn parse_admins(value: &str) -> Result<Vec<(Provider, String)>, &'static str> {
    if value.trim().is_empty() {
        return Ok(Vec::new());
    }
    value
        .split(',')
        .map(|entry| {
            let (provider, subject) = entry
                .trim()
                .split_once(':')
                .ok_or("ADMIN_IDENTITIES must contain provider:subject pairs")?;
            let provider =
                Provider::parse(provider).ok_or("ADMIN_IDENTITIES has an unsupported provider")?;
            if subject.is_empty() || subject.trim() != subject || subject.len() > 1024 {
                return Err("ADMIN_IDENTITIES contains an invalid subject");
            }
            Ok((provider, subject.to_owned()))
        })
        .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct SessionUser {
    pub id: i64,
    pub name: String,
    pub csrf: String,
    pub is_admin: bool,
}

fn credentials(prefix: &str) -> Result<Option<Credentials>, Box<dyn std::error::Error>> {
    fn read(key: &str) -> Result<Option<String>, std::env::VarError> {
        match env::var(key) {
            Ok(value) if value.trim().is_empty() => Ok(None),
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(error) => Err(error),
        }
    }
    match (
        read(&format!("{prefix}_CLIENT_ID"))?,
        read(&format!("{prefix}_CLIENT_SECRET"))?,
    ) {
        (None, None) => Ok(None),
        (Some(id), Some(secret)) => Ok(Some(Credentials { id, secret })),
        _ => Err(format!("{prefix} client ID and secret must both be configured").into()),
    }
}

fn validate_site_url(value: &str) -> Result<Url, Box<dyn std::error::Error>> {
    let url = Url::parse(value)?;
    let loopback = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    if !((url.scheme() == "https") || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("SITE_URL must be an HTTPS origin or an HTTP loopback origin".into());
    }
    Ok(url)
}

impl Auth {
    pub fn from_env() -> Result<Self, Box<dyn std::error::Error>> {
        let database_url = env::var("DATABASE_URL")?;
        let site_url = validate_site_url(&env::var("SITE_URL")?)?;
        let admins = match env::var("ADMIN_IDENTITIES") {
            Ok(value) => parse_admins(&value)?,
            Err(env::VarError::NotPresent) => Vec::new(),
            Err(error) => return Err(error.into()),
        };
        let max_connections = match env::var("DATABASE_MAX_CONNECTIONS") {
            Ok(value) => value.parse::<u32>()?,
            Err(env::VarError::NotPresent) => 1,
            Err(error) => return Err(error.into()),
        };
        if max_connections == 0 {
            return Err("DATABASE_MAX_CONNECTIONS must be greater than zero".into());
        }
        let pool = PgPoolOptions::new()
            .max_connections(max_connections)
            .acquire_timeout(Duration::from_secs(5))
            .connect_lazy(&database_url)?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            pool,
            initialized: OnceCell::new(),
            client,
            secure: site_url.scheme() == "https",
            site_url,
            google: credentials("GOOGLE")?,
            naver: credentials("NAVER")?,
            admins,
            #[cfg(test)]
            mock_provider: None,
        })
    }

    fn credentials(&self, provider: Provider) -> Option<&Credentials> {
        match provider {
            Provider::Google => self.google.as_ref(),
            Provider::Naver => self.naver.as_ref(),
        }
    }

    pub(crate) async fn initialize(&self) -> Result<(), AuthError> {
        self.initialized.get_or_try_init(|| async {
            let mut tx = self.pool.begin().await?;
            for statement in [
                "CREATE TABLE IF NOT EXISTS cozysoft_users (id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, provider TEXT NOT NULL, provider_subject TEXT NOT NULL, display_name TEXT NOT NULL, UNIQUE (provider, provider_subject))",
                "ALTER TABLE cozysoft_users ADD COLUMN IF NOT EXISTS is_admin BOOLEAN NOT NULL DEFAULT FALSE",
                "CREATE TABLE IF NOT EXISTS cozysoft_sessions (token_hash TEXT PRIMARY KEY, user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE, csrf_token TEXT NOT NULL, expires_at TIMESTAMPTZ NOT NULL)",
                "CREATE TABLE IF NOT EXISTS cozysoft_oauth_flows (state_hash TEXT PRIMARY KEY, cookie_hash TEXT NOT NULL, provider TEXT NOT NULL, verifier TEXT NOT NULL, expires_at TIMESTAMPTZ NOT NULL)",
                "CREATE TABLE IF NOT EXISTS cozysoft_questions (id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, user_id BIGINT NOT NULL REFERENCES cozysoft_users(id) ON DELETE CASCADE, title TEXT NOT NULL, body TEXT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
                "CREATE TABLE IF NOT EXISTS cozysoft_answers (id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, question_id BIGINT NOT NULL REFERENCES cozysoft_questions(id) ON DELETE CASCADE, user_id BIGINT NOT NULL REFERENCES cozysoft_users(id), body TEXT NOT NULL, created_at TIMESTAMPTZ NOT NULL DEFAULT now())",
                "CREATE INDEX IF NOT EXISTS cozysoft_questions_user_id_id_idx ON cozysoft_questions (user_id, id DESC)",
                "CREATE INDEX IF NOT EXISTS cozysoft_answers_question_id_id_idx ON cozysoft_answers (question_id, id)",
            ] {
                sqlx::query(statement).execute(&mut *tx).await?;
            }
            let providers: Vec<&str> = self.admins.iter().map(|(provider, _)| provider.key()).collect();
            let subjects: Vec<&str> = self.admins.iter().map(|(_, subject)| subject.as_str()).collect();
            sqlx::query("UPDATE cozysoft_users u SET is_admin = EXISTS (SELECT 1 FROM unnest($1::text[], $2::text[]) AS a(provider, subject) WHERE a.provider = u.provider AND a.subject = u.provider_subject)")
                .bind(&providers).bind(&subjects).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok::<_, sqlx::Error>(())
        }).await.map_err(|error| internal("PostgreSQL initialization failed", error))?;
        Ok(())
    }

    fn is_configured_admin(&self, provider: &str, subject: &str) -> bool {
        self.admins
            .iter()
            .any(|(candidate, id)| candidate.key() == provider && id == subject)
    }

    fn cookie(&self, name: &'static str, value: String, seconds: i64) -> Cookie<'static> {
        Cookie::build((name, value))
            .path("/")
            .http_only(true)
            .same_site(SameSite::Lax)
            .secure(self.secure)
            .max_age(CookieDuration::seconds(seconds))
            .build()
    }

    fn clear_cookie(&self, name: &'static str) -> Cookie<'static> {
        self.cookie(name, String::new(), 0)
    }

    fn callback_url(&self, provider: Provider) -> String {
        self.site_url
            .join(&format!("/auth/{}/callback", provider.key()))
            .expect("fixed callback path")
            .to_string()
    }

    fn token_url(&self, provider: Provider) -> String {
        #[cfg(test)]
        if let Some(base) = &self.mock_provider {
            return base.join("/token").unwrap().to_string();
        }
        provider.token_url().to_owned()
    }

    fn profile_url(&self, provider: Provider) -> String {
        #[cfg(test)]
        if let Some(base) = &self.mock_provider {
            return base
                .join(&format!("/profile/{}", provider.key()))
                .unwrap()
                .to_string();
        }
        match provider {
            Provider::Google => "https://openidconnect.googleapis.com/v1/userinfo",
            Provider::Naver => "https://openapi.naver.com/v1/nid/me",
        }
        .to_owned()
    }

    pub async fn header(&self, jar: &CookieJar) -> String {
        let session = match self.session(jar).await {
            Ok(user) => user,
            Err(error) => {
                return format!("<span class=\"auth-message\">{}</span>", error.message);
            }
        };
        if let Some(user) = session {
            return format!(
                "<span class=\"auth-name\">{}님</span><form action=\"/auth/logout\" method=\"post\"><input type=\"hidden\" name=\"csrf\" value=\"{}\"><button class=\"auth-button\" type=\"submit\">로그아웃</button></form>",
                escape(&user.name),
                escape(&user.csrf)
            );
        }
        let mut html = String::new();
        for (provider, label) in [
            (Provider::Google, "Google 로그인"),
            (Provider::Naver, "네이버 로그인"),
        ] {
            if self.credentials(provider).is_some() {
                html.push_str(&format!(
                    "<a class=\"auth-button\" href=\"/auth/{}/start\">{label}</a>",
                    provider.key()
                ));
            } else {
                html.push_str(&format!("<span class=\"auth-button is-disabled\" aria-disabled=\"true\">{label} (설정 필요)</span>"));
            }
        }
        html
    }

    pub(crate) async fn session(&self, jar: &CookieJar) -> Result<Option<SessionUser>, AuthError> {
        match jar.get(SESSION_COOKIE) {
            Some(cookie) => self.lookup_session(cookie.value()).await,
            None => Ok(None),
        }
    }

    async fn lookup_session(&self, token: &str) -> Result<Option<SessionUser>, AuthError> {
        if !valid_token(token) {
            return Ok(None);
        }
        self.initialize().await?;
        let row = sqlx::query_as::<_, (i64, String, String, bool, String, String)>(
            "SELECT u.id, u.display_name, s.csrf_token, u.is_admin, u.provider, u.provider_subject FROM cozysoft_sessions s JOIN cozysoft_users u ON u.id = s.user_id WHERE s.token_hash = $1 AND s.expires_at > now()"
        ).bind(digest(token)).fetch_optional(&self.pool).await.map_err(|error| internal("Session lookup failed", error))?;
        Ok(row.map(
            |(id, name, csrf, is_admin, provider, subject)| SessionUser {
                id,
                name,
                csrf,
                is_admin: is_admin && self.is_configured_admin(&provider, &subject),
            },
        ))
    }
}

fn random_token() -> String {
    let mut bytes = [0_u8; 32];
    OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

fn digest(value: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(value.as_bytes()))
}

fn valid_token(value: &str) -> bool {
    value.len() == 43
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub(crate) fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub fn routes() -> Router<Arc<Auth>> {
    Router::new()
        .route("/auth/{provider}/start", get(start))
        .route("/auth/{provider}/callback", get(callback))
        .route("/auth/logout", post(logout))
}

async fn start(
    State(auth): State<Arc<Auth>>,
    Path(provider): Path<String>,
    jar: CookieJar,
) -> Result<impl IntoResponse, AuthError> {
    let provider = Provider::parse(&provider)
        .ok_or_else(|| AuthError::bad_request("지원하지 않는 로그인 제공자입니다."))?;
    let credentials = auth
        .credentials(provider)
        .ok_or_else(AuthError::unavailable)?;
    auth.initialize().await?;
    let state = random_token();
    let flow_cookie = random_token();
    let verifier = random_token();
    sqlx::query("DELETE FROM cozysoft_oauth_flows WHERE expires_at <= now()")
        .execute(&auth.pool)
        .await
        .map_err(|error| internal("OAuth flow cleanup failed", error))?;
    sqlx::query("INSERT INTO cozysoft_oauth_flows (state_hash, cookie_hash, provider, verifier, expires_at) VALUES ($1, $2, $3, $4, now() + interval '10 minutes')")
        .bind(digest(&state)).bind(digest(&flow_cookie)).bind(provider.key()).bind(&verifier)
        .execute(&auth.pool).await.map_err(|error| internal("OAuth flow creation failed", error))?;
    let mut url = Url::parse(provider.authorize_url()).expect("fixed authorization URL");
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &credentials.id)
            .append_pair("redirect_uri", &auth.callback_url(provider))
            .append_pair("state", &state);
        if provider == Provider::Google {
            query
                .append_pair("scope", "openid profile")
                .append_pair("code_challenge", &digest(&verifier))
                .append_pair("code_challenge_method", "S256");
        }
    }
    Ok((
        jar.add(auth.cookie(provider.flow_cookie(), flow_cookie, FLOW_AGE)),
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
        ],
        Redirect::to(url.as_str()),
    ))
}

#[derive(Deserialize)]
struct Callback {
    state: Option<String>,
    code: Option<String>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
}

#[derive(Deserialize)]
struct GoogleProfile {
    sub: String,
    name: Option<String>,
}

#[derive(Deserialize)]
struct NaverResponse {
    resultcode: String,
    response: Option<NaverProfile>,
}

#[derive(Deserialize)]
struct NaverProfile {
    id: String,
    name: Option<String>,
    nickname: Option<String>,
}

async fn callback(
    State(auth): State<Arc<Auth>>,
    Path(provider): Path<String>,
    jar: CookieJar,
    Query(query): Query<Callback>,
) -> Response {
    let Some(provider) = Provider::parse(&provider) else {
        return AuthError::bad_request("지원하지 않는 로그인 제공자입니다.").into_response();
    };
    let result = finish_login(&auth, provider, &jar, query).await;
    let jar = jar.add(auth.clear_cookie(provider.flow_cookie()));
    match result {
        Ok(session) => (
            jar.add(auth.cookie(SESSION_COOKIE, session, SESSION_AGE)),
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
            ],
            Redirect::to("/"),
        )
            .into_response(),
        Err(error) => (jar, error).into_response(),
    }
}

async fn finish_login(
    auth: &Auth,
    provider: Provider,
    jar: &CookieJar,
    query: Callback,
) -> Result<String, AuthError> {
    let credentials = auth
        .credentials(provider)
        .ok_or_else(AuthError::unavailable)?;
    let state = query
        .state
        .filter(|s| valid_token(s))
        .ok_or_else(|| AuthError::bad_request("잘못된 로그인 요청입니다."))?;
    let cookie = jar
        .get(provider.flow_cookie())
        .filter(|c| valid_token(c.value()))
        .ok_or_else(|| AuthError::bad_request("로그인 요청이 만료되었거나 브라우저가 다릅니다."))?;
    auth.initialize().await?;
    let verifier = sqlx::query_as::<_, (String,)>("DELETE FROM cozysoft_oauth_flows WHERE state_hash = $1 AND cookie_hash = $2 AND provider = $3 AND expires_at > now() RETURNING verifier")
        .bind(digest(&state)).bind(digest(cookie.value())).bind(provider.key())
        .fetch_optional(&auth.pool).await.map_err(|error| internal("OAuth state validation failed", error))?
        .ok_or_else(|| AuthError::bad_request("로그인 요청이 만료되었거나 이미 사용되었습니다."))?.0;
    if query.error.is_some() {
        return Err(AuthError::bad_request(
            "로그인이 취소되었거나 제공자 인증에 실패했습니다.",
        ));
    }
    let code = query
        .code
        .filter(|code| !code.is_empty() && code.len() <= 4096)
        .ok_or_else(|| AuthError::bad_request("인증 코드가 없습니다."))?;
    let callback_url = auth.callback_url(provider);
    let mut form = vec![
        ("grant_type", "authorization_code"),
        ("client_id", credentials.id.as_str()),
        ("client_secret", credentials.secret.as_str()),
        ("redirect_uri", callback_url.as_str()),
        ("code", code.as_str()),
    ];
    if provider == Provider::Google {
        form.push(("code_verifier", verifier.as_str()));
    } else {
        form.push(("state", state.as_str()));
    }
    let token = auth
        .client
        .post(auth.token_url(provider))
        .form(&form)
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| internal("OAuth token request failed", error))?
        .json::<TokenResponse>()
        .await
        .map_err(|error| internal("Invalid OAuth token response", error))?;
    let (subject, name) = match provider {
        Provider::Google => {
            let profile = auth
                .client
                .get(auth.profile_url(provider))
                .bearer_auth(&token.access_token)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|error| internal("Google profile request failed", error))?
                .json::<GoogleProfile>()
                .await
                .map_err(|error| internal("Invalid Google profile", error))?;
            (
                profile.sub,
                profile.name.unwrap_or_else(|| "Google 사용자".into()),
            )
        }
        Provider::Naver => {
            let profile = auth
                .client
                .get(auth.profile_url(provider))
                .bearer_auth(&token.access_token)
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(|error| internal("Naver profile request failed", error))?
                .json::<NaverResponse>()
                .await
                .map_err(|error| internal("Invalid Naver profile", error))?;
            if profile.resultcode != "00" {
                eprintln!("Naver profile API reported an error");
                return Err(AuthError::unavailable());
            }
            let profile = profile.response.ok_or_else(|| {
                eprintln!("Naver profile response is missing");
                AuthError::unavailable()
            })?;
            (
                profile.id,
                profile
                    .name
                    .or(profile.nickname)
                    .unwrap_or_else(|| "네이버 사용자".into()),
            )
        }
    };
    if subject.is_empty() || subject.len() > 1024 {
        eprintln!("Provider returned an invalid user identifier");
        return Err(AuthError::unavailable());
    }
    let name: String = name.chars().take(100).collect();
    let session = random_token();
    let csrf = random_token();
    let mut tx = auth
        .pool
        .begin()
        .await
        .map_err(|error| internal("Session transaction failed", error))?;
    let is_admin = auth.is_configured_admin(provider.key(), &subject);
    let (user_id,) = sqlx::query_as::<_, (i64,)>("INSERT INTO cozysoft_users (provider, provider_subject, display_name, is_admin) VALUES ($1, $2, $3, $4) ON CONFLICT (provider, provider_subject) DO UPDATE SET display_name = EXCLUDED.display_name, is_admin = EXCLUDED.is_admin RETURNING id")
        .bind(provider.key()).bind(subject).bind(name).bind(is_admin).fetch_one(&mut *tx).await.map_err(|error| internal("User update failed", error))?;
    if let Some(old) = jar.get(SESSION_COOKIE).filter(|c| valid_token(c.value())) {
        sqlx::query("DELETE FROM cozysoft_sessions WHERE token_hash = $1")
            .bind(digest(old.value()))
            .execute(&mut *tx)
            .await
            .map_err(|error| internal("Session rotation failed", error))?;
    }
    sqlx::query("DELETE FROM cozysoft_sessions WHERE expires_at <= now()")
        .execute(&mut *tx)
        .await
        .map_err(|error| internal("Session cleanup failed", error))?;
    sqlx::query("INSERT INTO cozysoft_sessions (token_hash, user_id, csrf_token, expires_at) VALUES ($1, $2, $3, now() + interval '7 days')")
        .bind(digest(&session)).bind(user_id).bind(csrf).execute(&mut *tx).await.map_err(|error| internal("Session creation failed", error))?;
    tx.commit()
        .await
        .map_err(|error| internal("Session commit failed", error))?;
    Ok(session)
}

#[derive(Deserialize)]
struct LogoutForm {
    csrf: String,
}

async fn logout(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Form(form): Form<LogoutForm>,
) -> Response {
    let Some(cookie) = jar.get(SESSION_COOKIE).filter(|c| valid_token(c.value())) else {
        return AuthError::bad_request("유효한 로그인 세션이 없습니다.").into_response();
    };
    if !valid_token(&form.csrf) {
        return AuthError::bad_request("유효하지 않은 로그아웃 요청입니다.").into_response();
    }
    if let Err(error) = auth.initialize().await {
        return error.into_response();
    }
    match sqlx::query("DELETE FROM cozysoft_sessions WHERE token_hash = $1 AND csrf_token = $2 AND expires_at > now()")
        .bind(digest(cookie.value())).bind(form.csrf).execute(&auth.pool).await {
        Ok(result) if result.rows_affected() == 1 => (jar.add(auth.clear_cookie(SESSION_COOKIE)), [(header::CACHE_CONTROL, "no-store")], Redirect::to("/")).into_response(),
        Ok(_) => AuthError::bad_request("로그아웃 요청이 만료되었거나 유효하지 않습니다.").into_response(),
        Err(error) => internal("Logout failed", error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_random_and_hashes_are_not_tokens() {
        let first = random_token();
        let second = random_token();
        assert!(valid_token(&first) && valid_token(&second));
        assert_ne!(first, second);
        assert_ne!(first, digest(&first));
    }

    #[test]
    fn site_url_requires_https_or_loopback_http() {
        assert!(validate_site_url("http://127.0.0.1:7087").is_ok());
        assert!(validate_site_url("https://cozysoft.kr").is_ok());
        assert!(validate_site_url("http://example.com").is_err());
        assert!(validate_site_url("https://user:pass@example.com").is_err());
        assert!(validate_site_url("https://example.com/path").is_err());
    }

    #[test]
    fn profile_names_are_escaped() {
        assert_eq!(escape("<script>\"'&"), "&lt;script&gt;&quot;&#39;&amp;");
    }

    #[test]
    fn administrator_configuration_is_strict_and_provider_specific() {
        assert!(parse_admins("").unwrap().is_empty());
        assert_eq!(
            parse_admins("google:123,naver:abc:def").unwrap(),
            vec![
                (Provider::Google, "123".into()),
                (Provider::Naver, "abc:def".into())
            ]
        );
        for value in [
            "google:",
            "other:123",
            "google:123,",
            "google",
            "google: 123",
        ] {
            assert!(parse_admins(value).is_err(), "{value}");
        }
    }

    #[tokio::test]
    #[ignore = "requires COZYSOFT_TEST_DATABASE_URL; uses temporary PostgreSQL tables"]
    async fn board_permissions_csrf_and_administrator_sync() {
        let url = env::var("COZYSOFT_TEST_DATABASE_URL").expect("set the test database URL");
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("CREATE TEMP TABLE cozysoft_test_probe (id int)")
                        .execute(&mut *connection)
                        .await?;
                    sqlx::query("SET search_path = pg_temp")
                        .execute(&mut *connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await
            .unwrap();

        sqlx::query("CREATE TEMP TABLE cozysoft_users (id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY, provider TEXT NOT NULL, provider_subject TEXT NOT NULL, display_name TEXT NOT NULL, is_admin BOOLEAN NOT NULL DEFAULT FALSE, UNIQUE (provider, provider_subject))").execute(&pool).await.unwrap();
        sqlx::query("INSERT INTO cozysoft_users (provider, provider_subject, display_name, is_admin) VALUES ('google', 'owner', 'Owner <name>', false), ('google', 'other', 'Other', true), ('naver', 'admin', 'Admin', false)").execute(&pool).await.unwrap();
        let make_auth = |admins| Auth {
            pool: pool.clone(),
            initialized: OnceCell::new(),
            client: reqwest::Client::new(),
            site_url: validate_site_url("http://127.0.0.1:7087").unwrap(),
            secure: false,
            google: None,
            naver: None,
            admins,
            mock_provider: None,
        };
        let auth = Arc::new(make_auth(vec![(Provider::Naver, "admin".into())]));
        auth.initialize().await.unwrap();
        let flags: Vec<(String, bool)> =
            sqlx::query_as("SELECT provider_subject, is_admin FROM cozysoft_users ORDER BY id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(
            flags,
            vec![
                ("owner".into(), false),
                ("other".into(), false),
                ("admin".into(), true)
            ]
        );
        let mut sessions = Vec::new();
        for id in 1..=3_i64 {
            let token = random_token();
            let csrf = random_token();
            sqlx::query("INSERT INTO cozysoft_sessions (token_hash, user_id, csrf_token, expires_at) VALUES ($1, $2, $3, now() + interval '1 day')")
                .bind(digest(&token)).bind(id).bind(&csrf).execute(&pool).await.unwrap();
            sessions.push((token, csrf));
        }

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::app(auth.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        async fn get(
            client: &reqwest::Client,
            base: &str,
            path: &str,
            token: Option<&str>,
        ) -> reqwest::Response {
            let mut request = client.get(format!("{base}{path}"));
            if let Some(token) = token {
                request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={token}"));
            }
            request.send().await.unwrap()
        }
        async fn post_form(
            client: &reqwest::Client,
            base: &str,
            path: &str,
            token: Option<&str>,
            fields: &[(&str, &str)],
        ) -> reqwest::Response {
            let mut request = client.post(format!("{base}{path}")).form(fields);
            if let Some(token) = token {
                request = request.header(header::COOKIE, format!("{SESSION_COOKIE}={token}"));
            }
            request.send().await.unwrap()
        }
        let (owner, owner_csrf) = (&sessions[0].0, &sessions[0].1);
        let (other, other_csrf) = (&sessions[1].0, &sessions[1].1);
        let (admin, admin_csrf) = (&sessions[2].0, &sessions[2].1);
        assert_eq!(
            get(&client, &base, "/questions", None).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            get(&client, &base, "/questions/mine", None).await.status(),
            StatusCode::UNAUTHORIZED
        );
        let fields = [
            ("csrf", owner_csrf.as_str()),
            ("title", "<script>title</script>"),
            ("body", "question <b>text</b>"),
        ];
        assert_eq!(
            post_form(&client, &base, "/questions/new", None, &fields)
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                "/questions/new",
                Some(owner),
                &[("csrf", "wrong"), ("title", "title"), ("body", "text")]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                "/questions/new",
                Some(owner),
                &[("csrf", owner_csrf), ("title", " "), ("body", "text")]
            )
            .await
            .status(),
            StatusCode::BAD_REQUEST
        );
        let created = post_form(&client, &base, "/questions/new", Some(owner), &fields).await;
        assert_eq!(created.status(), StatusCode::SEE_OTHER);
        let path = created.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .to_owned();
        let public = get(&client, &base, &path, None).await.text().await.unwrap();
        assert!(
            public.contains("&lt;script&gt;title&lt;/script&gt;")
                && public.contains("question &lt;b&gt;text&lt;/b&gt;")
        );
        assert!(!public.contains("<script>title</script>"));
        assert!(
            get(&client, &base, "/questions/mine", Some(owner))
                .await
                .text()
                .await
                .unwrap()
                .contains("&lt;script&gt;title")
        );
        assert!(
            !get(&client, &base, "/questions/mine", Some(other))
                .await
                .text()
                .await
                .unwrap()
                .contains("&lt;script&gt;title")
        );
        let edit = format!("{path}/edit");
        let delete = format!("{path}/delete");
        let answers = format!("{path}/answers");
        assert_eq!(
            get(&client, &base, &edit, Some(other)).await.status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &edit,
                Some(other),
                &[
                    ("csrf", other_csrf),
                    ("title", "changed"),
                    ("body", "changed")
                ]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &delete,
                Some(other),
                &[("csrf", other_csrf)]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answers,
                Some(owner),
                &[("csrf", owner_csrf), ("body", "answer")]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answers,
                Some(admin),
                &[("csrf", "wrong"), ("body", "answer")]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &edit,
                Some(owner),
                &[
                    ("csrf", owner_csrf),
                    ("title", "owner edit"),
                    ("body", "edited")
                ]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &edit,
                Some(admin),
                &[
                    ("csrf", admin_csrf),
                    ("title", "admin edit"),
                    ("body", "edited")
                ]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answers,
                Some(admin),
                &[("csrf", admin_csrf), ("body", "<answer>")]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert!(
            get(&client, &base, &path, None)
                .await
                .text()
                .await
                .unwrap()
                .contains("&lt;answer&gt;")
        );
        let (answer_id,): (i64,) = sqlx::query_as("SELECT id FROM cozysoft_answers")
            .fetch_one(&pool)
            .await
            .unwrap();
        let answer_edit = format!("{answers}/{answer_id}/edit");
        let answer_delete = format!("{answers}/{answer_id}/delete");
        assert_eq!(
            get(&client, &base, &answer_edit, Some(owner))
                .await
                .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answer_edit,
                Some(admin),
                &[("csrf", admin_csrf), ("body", "updated answer")]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answer_delete,
                Some(admin),
                &[("csrf", "wrong")]
            )
            .await
            .status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answer_delete,
                Some(admin),
                &[("csrf", admin_csrf)]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &answers,
                Some(admin),
                &[("csrf", admin_csrf), ("body", "another answer")]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            post_form(
                &client,
                &base,
                &delete,
                Some(admin),
                &[("csrf", admin_csrf)]
            )
            .await
            .status(),
            StatusCode::SEE_OTHER
        );
        assert_eq!(
            get(&client, &base, &path, None).await.status(),
            StatusCode::NOT_FOUND
        );
        let (count,): (i64,) = sqlx::query_as("SELECT count(*) FROM cozysoft_answers")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        let revoked = make_auth(Vec::new());
        revoked.initialize().await.unwrap();
        assert!(
            !revoked
                .lookup_session(admin)
                .await
                .unwrap()
                .unwrap()
                .is_admin
        );
        let (flag,): (bool,) =
            sqlx::query_as("SELECT is_admin FROM cozysoft_users WHERE provider_subject = 'admin'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert!(!flag);
        server.abort();
        pool.close().await;
    }

    #[tokio::test]
    #[ignore = "requires COZYSOFT_TEST_DATABASE_URL; uses temporary PostgreSQL tables"]
    async fn oauth_and_logout_use_single_use_state_and_database_sessions() {
        use std::collections::HashMap;

        async fn mock_token(Form(form): Form<HashMap<String, String>>) -> impl IntoResponse {
            let valid = form.get("grant_type").map(String::as_str) == Some("authorization_code")
                && form.get("client_secret").map(String::as_str) == Some("test-secret")
                && match form.get("code").map(String::as_str) {
                    Some("google-code") => {
                        form.get("code_verifier").is_some_and(|v| valid_token(v))
                    }
                    Some("naver-code") => form.get("state").is_some_and(|v| valid_token(v)),
                    _ => false,
                };
            if valid {
                (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"access_token":"test-token"}"#,
                )
            } else {
                (
                    StatusCode::BAD_REQUEST,
                    [(header::CONTENT_TYPE, "application/json")],
                    "{}",
                )
            }
        }

        async fn mock_profile(
            Path(provider): Path<String>,
            headers: axum::http::HeaderMap,
        ) -> impl IntoResponse {
            if headers
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                != Some("Bearer test-token")
            {
                return (
                    StatusCode::UNAUTHORIZED,
                    [(header::CONTENT_TYPE, "application/json")],
                    "{}",
                );
            }
            match provider.as_str() {
                "google" => (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"sub":"same-subject","name":"Google <user>"}"#,
                ),
                "naver" => (
                    StatusCode::OK,
                    [(header::CONTENT_TYPE, "application/json")],
                    r#"{"resultcode":"00","response":{"id":"same-subject","nickname":"Naver user"}}"#,
                ),
                _ => (
                    StatusCode::NOT_FOUND,
                    [(header::CONTENT_TYPE, "application/json")],
                    "{}",
                ),
            }
        }

        let url = env::var("COZYSOFT_TEST_DATABASE_URL").expect("set the test database URL");
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .after_connect(|connection, _| {
                Box::pin(async move {
                    sqlx::query("CREATE TEMP TABLE cozysoft_test_probe (id int)")
                        .execute(&mut *connection)
                        .await?;
                    sqlx::query("SET search_path = pg_temp")
                        .execute(&mut *connection)
                        .await?;
                    Ok(())
                })
            })
            .connect(&url)
            .await
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mock = Router::new()
            .route("/token", post(mock_token))
            .route("/profile/{provider}", get(mock_profile));
        let server = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let mut auth = Auth {
            pool,
            initialized: OnceCell::new(),
            client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            site_url: validate_site_url("http://127.0.0.1:7087").unwrap(),
            secure: false,
            google: Some(Credentials {
                id: "google-id".into(),
                secret: "test-secret".into(),
            }),
            naver: Some(Credentials {
                id: "naver-id".into(),
                secret: "test-secret".into(),
            }),
            admins: vec![(Provider::Google, "same-subject".into())],
            mock_provider: Some(Url::parse(&format!("http://{address}")).unwrap()),
        };
        assert_eq!(
            auth.cookie(SESSION_COOKIE, random_token(), SESSION_AGE)
                .secure(),
            Some(false)
        );
        auth.secure = true;
        assert_eq!(
            auth.cookie(SESSION_COOKIE, random_token(), SESSION_AGE)
                .secure(),
            Some(true)
        );
        auth.secure = false;
        let auth = Arc::new(auth);

        for provider in [Provider::Google, Provider::Naver] {
            let response = start(
                State(auth.clone()),
                Path(provider.key().into()),
                CookieJar::new(),
            )
            .await
            .unwrap()
            .into_response();
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let set_cookie = response.headers()[header::SET_COOKIE].to_str().unwrap();
            assert!(set_cookie.contains("HttpOnly") && set_cookie.contains("SameSite=Lax"));
            let flow = Cookie::parse(set_cookie.to_owned()).unwrap().into_owned();
            let jar = CookieJar::new().add(flow);
            let location =
                Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
            let state = location
                .query_pairs()
                .find(|(key, _)| key == "state")
                .unwrap()
                .1
                .into_owned();
            if provider == Provider::Google {
                assert!(
                    location
                        .query_pairs()
                        .any(|(key, value)| key == "code_challenge_method" && value == "S256")
                );
                let (verifier,): (String,) = sqlx::query_as(
                    "SELECT verifier FROM cozysoft_oauth_flows WHERE state_hash = $1",
                )
                .bind(digest(&state))
                .fetch_one(&auth.pool)
                .await
                .unwrap();
                assert!(
                    location.query_pairs().any(|(key, value)| {
                        key == "code_challenge" && value == digest(&verifier)
                    })
                );
            }
            let wrong_jar =
                CookieJar::new().add(auth.cookie(provider.flow_cookie(), random_token(), FLOW_AGE));
            let wrong = finish_login(
                &auth,
                provider,
                &wrong_jar,
                Callback {
                    state: Some(state.clone()),
                    code: None,
                    error: Some("denied".into()),
                },
            )
            .await;
            assert!(wrong.is_err());

            let response = callback(
                State(auth.clone()),
                Path(provider.key().into()),
                jar.clone(),
                Query(Callback {
                    state: Some(state.clone()),
                    code: Some(format!("{}-code", provider.key())),
                    error: None,
                }),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            let session_cookie = response
                .headers()
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|value| Cookie::parse(value.to_str().unwrap().to_owned()).ok())
                .find(|cookie| cookie.name() == SESSION_COOKIE && !cookie.value().is_empty())
                .unwrap()
                .into_owned();
            let user = auth
                .lookup_session(session_cookie.value())
                .await
                .unwrap()
                .unwrap();
            if provider == Provider::Google {
                assert_eq!(user.name, "Google <user>");
                assert!(user.is_admin);
                assert!(
                    auth.header(&CookieJar::new().add(session_cookie.clone()))
                        .await
                        .contains("Google &lt;user&gt;")
                );
            } else {
                assert_eq!(user.name, "Naver user");
                assert!(!user.is_admin);
            }
            let replay = finish_login(
                &auth,
                provider,
                &jar,
                Callback {
                    state: Some(state),
                    code: Some("replay".into()),
                    error: None,
                },
            )
            .await;
            assert!(replay.is_err());

            let session_jar = CookieJar::new().add(session_cookie.clone());
            let invalid = logout(
                State(auth.clone()),
                session_jar.clone(),
                Form(LogoutForm {
                    csrf: random_token(),
                }),
            )
            .await;
            assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
            assert!(
                auth.lookup_session(session_cookie.value())
                    .await
                    .unwrap()
                    .is_some()
            );
            let response = logout(
                State(auth.clone()),
                session_jar,
                Form(LogoutForm { csrf: user.csrf }),
            )
            .await;
            assert_eq!(response.status(), StatusCode::SEE_OTHER);
            assert!(
                auth.lookup_session(session_cookie.value())
                    .await
                    .unwrap()
                    .is_none()
            );
        }
        let response = start(State(auth.clone()), Path("google".into()), CookieJar::new())
            .await
            .unwrap()
            .into_response();
        let flow = Cookie::parse(
            response.headers()[header::SET_COOKIE]
                .to_str()
                .unwrap()
                .to_owned(),
        )
        .unwrap()
        .into_owned();
        let location = Url::parse(response.headers()[header::LOCATION].to_str().unwrap()).unwrap();
        let state = location
            .query_pairs()
            .find(|(key, _)| key == "state")
            .unwrap()
            .1
            .into_owned();
        sqlx::query("UPDATE cozysoft_oauth_flows SET expires_at = now() - interval '1 second' WHERE state_hash = $1")
            .bind(digest(&state))
            .execute(&auth.pool)
            .await
            .unwrap();
        let expired = finish_login(
            &auth,
            Provider::Google,
            &CookieJar::new().add(flow),
            Callback {
                state: Some(state),
                code: Some("google-code".into()),
                error: None,
            },
        )
        .await;
        assert!(expired.is_err());
        let (users,): (i64,) = sqlx::query_as("SELECT count(*) FROM cozysoft_users")
            .fetch_one(&auth.pool)
            .await
            .unwrap();
        assert_eq!(users, 2);
        auth.pool.close().await;
        server.abort();
    }
}
