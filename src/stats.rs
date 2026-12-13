use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant},
};

use axum::{
    Router,
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use reqwest::Url;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;

use crate::auth::{Auth, escape, internal};

const RETENTION_DAYS: i32 = 400;
const RANGES: [i32; 3] = [7, 30, 90];
const DEFAULT_RANGE: i32 = 30;
const MAX_PATH: usize = 200;
const BEACON_LIMIT: usize = 2048;
const POPULAR_DAYS: i32 = 30;
const POPULAR_LIMIT: i64 = 50;
const MAX_TITLE: usize = 120;
const MAX_SUMMARY: usize = 200;
const BEACONS_PER_MINUTE: u32 = 120;
const DEFAULT_ALLOWED_HOSTS: &str = "cozysoft.kr,localhost,127.0.0.1";
// Statistics are shown by calendar day in Korea Standard Time.
const TODAY: &str = "((now() AT TIME ZONE 'Asia/Seoul')::date)";
const SINCE: &str = "((((now() AT TIME ZONE 'Asia/Seoul')::date - ($1::int - 1))::timestamp) AT TIME ZONE 'Asia/Seoul')";

static SALT: OnceLock<String> = OnceLock::new();
static TABLE: OnceCell<()> = OnceCell::const_new();
static ALLOWED_HOSTS: OnceLock<Vec<String>> = OnceLock::new();
static MAIN_SITE: OnceLock<String> = OnceLock::new();
static LIMITS: OnceLock<Mutex<HashMap<String, (Instant, u32)>>> = OnceLock::new();

pub fn routes() -> Router<Arc<Auth>> {
    Router::new()
        .route("/admin/stats", get(dashboard))
        .route("/admin/stats/popular", get(popular))
        .route("/popular", get(popular_public))
        .route(
            "/stats/collect",
            post(collect).layer(DefaultBodyLimit::max(BEACON_LIMIT)),
        )
}

fn salt() -> &'static str {
    SALT.get_or_init(|| {
        let mut bytes = [0_u8; 16];
        rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut bytes);
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    })
}

// The site name of this server's own pages, taken from SITE_URL.
fn main_site() -> &'static str {
    MAIN_SITE.get_or_init(|| {
        std::env::var("SITE_URL")
            .ok()
            .and_then(|value| site_of(&value))
            .unwrap_or_else(|| "cozysoft.kr".to_owned())
    })
}

// `host` or `host:port` of a URL or Origin header value.
fn site_of(origin: &str) -> Option<String> {
    let url = Url::parse(origin).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    Some(match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host,
    })
}

fn allowed_hosts() -> &'static [String] {
    ALLOWED_HOSTS.get_or_init(|| {
        parse_hosts(&std::env::var("STATS_ALLOWED_HOSTS").unwrap_or_else(|_| DEFAULT_ALLOWED_HOSTS.to_owned()))
    })
}

fn parse_hosts(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|host| host.trim().to_ascii_lowercase())
        .filter(|host| !host.is_empty())
        .collect()
}

// A site is accepted when its host equals an allowed host or is a subdomain of one.
fn host_allowed(site: &str, allowed: &[String]) -> bool {
    let host = site.split(':').next().unwrap_or(site);
    allowed
        .iter()
        .any(|entry| host == entry || host.ends_with(&format!(".{entry}")))
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && path.chars().count() <= MAX_PATH
        && !path.chars().any(char::is_control)
}

fn trackable(path: &str) -> bool {
    !(path.starts_with("/admin")
        || path.starts_with("/auth")
        || path.starts_with("/stats")
        || path.starts_with("/assets")
        || path == "/style.css"
        || path == "/editor.js")
}

fn is_bot(user_agent: &str) -> bool {
    let agent = user_agent.to_ascii_lowercase();
    agent.is_empty()
        || ["bot", "crawl", "spider", "slurp", "headless", "preview"]
            .iter()
            .any(|word| agent.contains(word))
}

fn visitor_hash(ip: &str, user_agent: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(salt().as_bytes());
    hasher.update(ip.as_bytes());
    hasher.update([0]);
    hasher.update(user_agent.as_bytes());
    hasher.finalize()[..12]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn client_address(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .map(|value| value.trim().to_owned())
        .or_else(|| peer.map(|peer| peer.ip().to_string()))
        .unwrap_or_default()
}

fn user_agent(headers: &HeaderMap) -> &str {
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
}

// Limits how many page views one visitor can add per minute.
fn within_limit(visitor: &str) -> bool {
    let mut limits = LIMITS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let now = Instant::now();
    if limits.len() > 10_000 {
        limits.retain(|_, (start, _)| now.duration_since(*start) < Duration::from_secs(60));
    }
    let entry = limits.entry(visitor.to_owned()).or_insert((now, 0));
    if now.duration_since(entry.0) >= Duration::from_secs(60) {
        *entry = (now, 0);
    }
    entry.1 += 1;
    entry.1 <= BEACONS_PER_MINUTE
}

async fn ensure_table(auth: &Auth) -> Result<(), sqlx::Error> {
    TABLE
        .get_or_try_init(|| async {
            sqlx::raw_sql(include_str!("../migrations/0002_page_views.sql"))
                .execute(&auth.pool)
                .await?;
            sqlx::query("DELETE FROM cozysoft_page_views WHERE created_at < now() - $1::int * interval '1 day'")
                .bind(RETENTION_DAYS)
                .execute(&auth.pool)
                .await?;
            Ok(())
        })
        .await
        .map(|_| ())
}

// Recording never delays or fails the request that caused it.
fn record(auth: Arc<Auth>, site: String, path: String, visitor: String, meta: Option<(String, String)>) {
    tokio::spawn(async move {
        let result = async {
            ensure_table(&auth).await?;
            sqlx::query("INSERT INTO cozysoft_page_views (site, path, visitor) VALUES ($1, $2, $3)")
                .bind(&site)
                .bind(&path)
                .bind(visitor)
                .execute(&auth.pool)
                .await?;
            if let Some((title, summary)) = meta {
                sqlx::query(
                    "INSERT INTO cozysoft_page_meta (site, path, title, summary) VALUES ($1, $2, $3, $4)
                     ON CONFLICT (site, path) DO UPDATE SET title = $3, summary = $4, updated_at = now()",
                )
                .bind(&site)
                .bind(&path)
                .bind(title)
                .bind(summary)
                .execute(&auth.pool)
                .await?;
            }
            Ok::<(), sqlx::Error>(())
        }
        .await;
        if let Err(error) = result {
            eprintln!("Page view recording failed: {error}");
        }
    });
}

// Counts successful HTML page loads served by this site.
pub async fn track(State(auth): State<Arc<Auth>>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let agent = user_agent(request.headers()).to_owned();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0);
    let ip = client_address(request.headers(), peer);
    let wanted = request.method() == Method::GET && trackable(&path) && !is_bot(&agent);

    let response = next.run(request).await;
    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/html"));
    if wanted && response.status() == StatusCode::OK && is_html && valid_path(&path) {
        record(auth, main_site().to_owned(), path, visitor_hash(&ip, &agent), None);
    }
    response
}

// Strips control characters, collapses whitespace and limits the length.
fn clean(value: &str, max: usize) -> String {
    value
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max)
        .collect::<String>()
        .trim()
        .to_owned()
}

// A beacon body is the page path, optionally followed by its title and summary on separate lines.
fn parse_beacon(text: &str) -> (&str, Option<(String, String)>) {
    let mut lines = text.splitn(3, '\n');
    let path = lines.next().unwrap_or("").trim();
    let title = clean(lines.next().unwrap_or(""), MAX_TITLE);
    let summary = clean(lines.next().unwrap_or(""), MAX_SUMMARY);
    (path, (!title.is_empty()).then_some((title, summary)))
}

// Receives page views from the other CozySoft sites. The body is the page path
// (and optionally its title and summary) as plain text, which keeps the
// cross-origin request free of CORS preflight.
// The site comes from the browser-set Origin header, not from the body.
async fn collect(
    State(auth): State<Arc<Auth>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> StatusCode {
    let site = headers
        .get(header::ORIGIN)
        .and_then(|value| value.to_str().ok())
        .and_then(site_of);
    let beacon = std::str::from_utf8(&body).ok().map(parse_beacon);
    let agent = user_agent(&headers);
    let (Some(site), Some((path, meta))) = (site, beacon) else {
        return StatusCode::NO_CONTENT;
    };
    if !host_allowed(&site, allowed_hosts()) || !valid_path(path) || is_bot(agent) {
        return StatusCode::NO_CONTENT;
    }
    let visitor = visitor_hash(&client_address(&headers, Some(peer)), agent);
    if within_limit(&visitor) {
        record(auth, site, path.to_owned(), visitor, meta);
    }
    StatusCode::NO_CONTENT
}

#[derive(Deserialize)]
struct Params {
    days: Option<i32>,
    site: Option<String>,
}

fn message(status: StatusCode, text: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Html(format!(
            "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>접속 통계</title><p>{}</p><a href=\"/\">홈으로</a></html>",
            escape(text)
        )),
    )
        .into_response()
}

struct Summary {
    today: TrafficCount,
    week: TrafficCount,
    range: TrafficCount,
}

#[derive(sqlx::FromRow)]
struct TrafficCount {
    views: i64,
    visitors: i64,
}

#[derive(sqlx::FromRow)]
struct TrafficTotals {
    today_views: i64,
    today_visitors: i64,
    week_views: i64,
    week_visitors: i64,
}

#[derive(sqlx::FromRow)]
struct DailyStat {
    date: String,
    views: i64,
    visitors: i64,
}

#[derive(sqlx::FromRow)]
struct PageStat {
    site: String,
    path: String,
    views: i64,
    visitors: i64,
}

#[derive(sqlx::FromRow)]
struct SiteStat {
    site: String,
    views: i64,
    visitors: i64,
}

#[derive(sqlx::FromRow)]
struct CommunityCounts {
    users: i64,
    questions: i64,
    answers: i64,
}

async fn require_admin(auth: &Auth, jar: &CookieJar) -> Option<Response> {
    match auth.session(jar).await {
        Ok(Some(user)) if user.is_admin => None,
        Ok(Some(_)) => Some(message(StatusCode::FORBIDDEN, "관리자만 사용할 수 있습니다.")),
        Ok(None) => Some(message(
            StatusCode::UNAUTHORIZED,
            "로그인이 필요합니다. 홈에서 관리자 계정으로 로그인해 주세요.",
        )),
        Err(error) => Some(error.into_response()),
    }
}

async fn dashboard(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(params): Query<Params>,
) -> Response {
    if let Some(denied) = require_admin(&auth, &jar).await {
        return denied;
    }
    let days = params
        .days
        .filter(|days| RANGES.contains(days))
        .unwrap_or(DEFAULT_RANGE);
    let site: String = params.site.unwrap_or_default().chars().take(100).collect();

    let body = match load(&auth, days, &site).await {
        Ok(body) => body,
        Err(error) => return internal("Statistics query failed", error).into_response(),
    };
    let header = auth.header(&jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(crate::render_layout("접속 통계 | CozySoft", &header, &body)),
    )
        .into_response()
}

async fn load(auth: &Auth, days: i32, site: &str) -> Result<String, sqlx::Error> {
    ensure_table(auth).await?;
    // The users, questions and answers tables are created on first database use.
    if auth.initialize().await.is_err() {
        return Err(sqlx::Error::PoolClosed);
    }

    // An empty site means all sites.
    let totals = sqlx::query_as::<_, TrafficTotals>(sqlx::AssertSqlSafe(format!(
        "SELECT
            count(*) FILTER (WHERE (created_at AT TIME ZONE 'Asia/Seoul')::date = {TODAY}) AS today_views,
            count(DISTINCT visitor) FILTER (WHERE (created_at AT TIME ZONE 'Asia/Seoul')::date = {TODAY}) AS today_visitors,
            count(*) FILTER (WHERE created_at >= now() - interval '7 days') AS week_views,
            count(DISTINCT visitor) FILTER (WHERE created_at >= now() - interval '7 days') AS week_visitors
         FROM cozysoft_page_views WHERE created_at >= now() - interval '8 days' AND ($1::text = '' OR site = $1)"
    )))
    .bind(site)
    .fetch_one(&auth.pool)
    .await?;
    let range = sqlx::query_as::<_, TrafficCount>(sqlx::AssertSqlSafe(format!(
        "SELECT count(*) AS views, count(DISTINCT visitor) AS visitors FROM cozysoft_page_views WHERE created_at >= {SINCE} AND ($2::text = '' OR site = $2)"
    )))
    .bind(days)
    .bind(site)
    .fetch_one(&auth.pool)
    .await?;
    let summary = Summary {
        today: TrafficCount {
            views: totals.today_views,
            visitors: totals.today_visitors,
        },
        week: TrafficCount {
            views: totals.week_views,
            visitors: totals.week_visitors,
        },
        range,
    };

    let daily = sqlx::query_as::<_, DailyStat>(sqlx::AssertSqlSafe(format!(
        "SELECT to_char(d::date, 'MM-DD') AS date, COALESCE(v.views, 0)::bigint AS views, COALESCE(v.visitors, 0)::bigint AS visitors
         FROM generate_series({TODAY} - ($1::int - 1), {TODAY}, interval '1 day') d
         LEFT JOIN (
            SELECT (created_at AT TIME ZONE 'Asia/Seoul')::date AS day, count(*) AS views, count(DISTINCT visitor) AS visitors
            FROM cozysoft_page_views WHERE created_at >= {SINCE} AND ($2::text = '' OR site = $2) GROUP BY 1
         ) v ON v.day = d::date
         ORDER BY d"
    )))
    .bind(days)
    .bind(site)
    .fetch_all(&auth.pool)
    .await?;

    let pages = sqlx::query_as::<_, PageStat>(sqlx::AssertSqlSafe(format!(
        "SELECT site, path, count(*) AS views, count(DISTINCT visitor) AS visitors FROM cozysoft_page_views
         WHERE created_at >= {SINCE} AND ($2::text = '' OR site = $2) GROUP BY site, path ORDER BY 3 DESC, site, path LIMIT 10"
    )))
    .bind(days)
    .bind(site)
    .fetch_all(&auth.pool)
    .await?;

    let sites = sqlx::query_as::<_, SiteStat>(sqlx::AssertSqlSafe(format!(
        "SELECT site, count(*) AS views, count(DISTINCT visitor) AS visitors FROM cozysoft_page_views
         WHERE created_at >= {SINCE} GROUP BY site ORDER BY 2 DESC, site"
    )))
    .bind(days)
    .fetch_all(&auth.pool)
    .await?;

    let community = sqlx::query_as::<_, CommunityCounts>(
        "SELECT (SELECT count(*) FROM cozysoft_users) AS users, (SELECT count(*) FROM cozysoft_questions) AS questions, (SELECT count(*) FROM cozysoft_answers) AS answers",
    )
    .fetch_one(&auth.pool)
    .await?;

    Ok(render(&View {
        days,
        site,
        summary: &summary,
        daily: &daily,
        pages: &pages,
        sites: &sites,
        community: &community,
    }))
}

// The scheme of linked pages follows this server's SITE_URL (http locally, https in production).
fn site_scheme() -> &'static str {
    static SCHEME: OnceLock<String> = OnceLock::new();
    SCHEME.get_or_init(|| {
        std::env::var("SITE_URL")
            .ok()
            .and_then(|value| Url::parse(&value).ok())
            .map(|url| url.scheme().to_owned())
            .unwrap_or_else(|| "https".to_owned())
    })
}

// Title and summary of this site's own fixed pages.
fn main_page_info(path: &str) -> Option<(&'static str, &'static str)> {
    match path {
        "/" => Some(("CozySoft 홈", "Rust 자료구조와 디자인 패턴을 배우는 CozySoft 학습 사이트 모음입니다.")),
        "/popular" => Some(("인기 페이지", "최근 30일 동안 조회가 많은 페이지 목록입니다.")),
        "/blog" => Some(("블로그", "CozySoft 사용자가 쓴 Rust 학습 글 모음입니다.")),
        "/questions" => Some(("Q&A 게시판", "질문과 답변을 누구나 볼 수 있는 공개 게시판입니다.")),
        "/questions/mine" => Some(("내 질문", "로그인한 사용자가 작성한 질문 목록입니다.")),
        "/questions/new" => Some(("질문 작성", "새 질문을 작성하는 화면입니다.")),
        _ => None,
    }
}

fn question_id(path: &str) -> Option<i64> {
    path.strip_prefix("/questions/")?.parse().ok()
}

struct PopularPage {
    site: String,
    path: String,
    title: String,
    summary: String,
    views: i64,
    visitors: i64,
}

#[derive(sqlx::FromRow)]
struct PopularPageRecord {
    site: String,
    path: String,
    views: i64,
    visitors: i64,
    title: Option<String>,
    summary: Option<String>,
}

#[derive(sqlx::FromRow)]
struct QuestionSummary {
    id: i64,
    title: String,
    body: String,
}

async fn popular(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(params): Query<Params>,
) -> Response {
    if let Some(denied) = require_admin(&auth, &jar).await {
        return denied;
    }
    popular_page(auth, jar, params, false).await
}

async fn popular_public(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(params): Query<Params>,
) -> Response {
    popular_page(auth, jar, params, true).await
}

async fn popular_page(auth: Arc<Auth>, jar: CookieJar, params: Params, public: bool) -> Response {
    let site: String = params.site.unwrap_or_default().chars().take(100).collect();
    let body = match load_popular(&auth, &site, public).await {
        Ok(body) => body,
        Err(error) => return internal("Popular pages query failed", error).into_response(),
    };
    let header = auth.header(&jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(crate::render_layout("인기 페이지 | CozySoft", &header, &body)),
    )
        .into_response()
}

async fn load_popular(auth: &Auth, site: &str, public: bool) -> Result<String, sqlx::Error> {
    ensure_table(auth).await?;
    if auth.initialize().await.is_err() {
        return Err(sqlx::Error::PoolClosed);
    }

    let rows = sqlx::query_as::<_, PopularPageRecord>(sqlx::AssertSqlSafe(format!(
        "SELECT v.site, v.path, v.views, v.visitors, m.title, m.summary
         FROM (
            SELECT site, path, count(*) AS views, count(DISTINCT visitor) AS visitors FROM cozysoft_page_views
            WHERE created_at >= {SINCE} AND ($2::text = '' OR site = $2)
            GROUP BY site, path ORDER BY 3 DESC, site, path LIMIT {POPULAR_LIMIT}
         ) v
         LEFT JOIN cozysoft_page_meta m ON m.site = v.site AND m.path = v.path
         ORDER BY v.views DESC, v.site, v.path"
    )))
    .bind(POPULAR_DAYS)
    .bind(site)
    .fetch_all(&auth.pool)
    .await?;

    // This site's question pages are summarized from the board itself.
    let ids: Vec<i64> = rows
        .iter()
        .filter(|row| row.site == main_site())
        .filter_map(|row| question_id(&row.path))
        .collect();
    let questions: HashMap<i64, QuestionSummary> = sqlx::query_as::<_, QuestionSummary>(
        "SELECT id, title, left(body, 600) AS body FROM cozysoft_questions WHERE id = ANY($1)",
    )
    .bind(&ids)
    .fetch_all(&auth.pool)
    .await?
    .into_iter()
    .map(|question| (question.id, question))
    .collect();

    let pages: Vec<PopularPage> = rows
        .into_iter()
        .map(|record| {
            let PopularPageRecord {
                site: page_site,
                path,
                views,
                visitors,
                title,
                summary,
            } = record;
            let (title, summary) = if page_site == main_site() {
                match (main_page_info(&path), question_id(&path)) {
                    (Some((title, summary)), _) => (title.to_owned(), summary.to_owned()),
                    (None, Some(id)) => questions
                        .get(&id)
                        .map(|question| {
                            (
                                question.title.clone(),
                                clean(&question.body, MAX_SUMMARY),
                            )
                        })
                        .unwrap_or_else(|| ("삭제되었거나 없는 질문".to_owned(), String::new())),
                    (None, None) => (title.unwrap_or_else(|| path.clone()), summary.unwrap_or_default()),
                }
            } else {
                (title.unwrap_or_else(|| path.clone()), summary.unwrap_or_default())
            };
            PopularPage { site: page_site, path, title, summary, views, visitors }
        })
        .collect();

    let sites = sqlx::query_as::<_, SiteStat>(sqlx::AssertSqlSafe(format!(
        "SELECT site, count(*) AS views, count(DISTINCT visitor) AS visitors FROM cozysoft_page_views
         WHERE created_at >= {SINCE} GROUP BY site ORDER BY 2 DESC, site"
    )))
    .bind(POPULAR_DAYS)
    .fetch_all(&auth.pool)
    .await?;

    Ok(render_popular(site, &pages, &sites, site_scheme(), public))
}

// The public page shows only view counts; visitor counts and the admin tabs stay admin-only.
fn render_popular(
    site: &str,
    pages: &[PopularPage],
    sites: &[SiteStat],
    scheme: &str,
    public: bool,
) -> String {
    let base = if public { "/popular" } else { "/admin/stats/popular" };
    let all_current = if site.is_empty() { " aria-current=\"page\"" } else { "" };
    let mut site_tabs = format!("<a href=\"{base}\"{all_current}>전체</a>");
    for stats in sites {
        let current = if stats.site == site { " aria-current=\"page\"" } else { "" };
        let hint = if public { format!("조회 {}회", stats.views) } else { format!("조회 {}회 · 방문자 {}명", stats.views, stats.visitors) };
        site_tabs.push_str(&format!(
            "<a href=\"{base}?site={}\"{current} title=\"{hint}\">{}</a>",
            query_value(&stats.site),
            escape(&stats.site)
        ));
    }
    let (eyebrow, screen_tabs) = if public {
        ("", String::new())
    } else {
        (
            "<span class=\"eyebrow muted\">ADMIN</span>",
            "<nav class=\"range-tabs\" aria-label=\"화면\"><a href=\"/admin/stats\">접속 통계</a><a aria-current=\"page\">인기 페이지</a></nav>".to_owned(),
        )
    };

    let items: String = if pages.is_empty() {
        "<li class=\"popular-empty\">아직 기록된 방문이 없습니다.</li>".to_owned()
    } else {
        pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let summary = if page.summary.is_empty() {
                    "<p class=\"popular-summary none\">요약이 아직 수집되지 않았습니다. 페이지를 한 번 열면 채워집니다.</p>".to_owned()
                } else {
                    format!("<p class=\"popular-summary\">{}</p>", escape(&page.summary))
                };
                format!(
                    "<li class=\"popular-item\"><span class=\"popular-rank\">{rank}</span>\
                     <div class=\"popular-body\"><a class=\"popular-title\" href=\"{scheme}://{host}{path}\" target=\"_blank\" rel=\"noopener noreferrer\">{title}</a>\
                     <div class=\"popular-url\"><span class=\"stat-site\">{host}</span><code>{path}</code></div>{summary}</div>\
                     <div class=\"popular-stats\"><strong>{views}</strong><small>조회{visitors}</small></div></li>",
                    rank = index + 1,
                    host = escape(&page.site),
                    path = escape(&page.path),
                    title = escape(&page.title),
                    views = page.views,
                    visitors = if public { String::new() } else { format!(" · 방문자 {}명", page.visitors) },
                )
            })
            .collect()
    };
    let scope = if site.is_empty() { "모든 사이트".to_owned() } else { escape(site) };

    format!(
        r#"<main class="board admin-stats">
  <div class="board-heading"><div>{eyebrow}<h1>인기 페이지</h1>
    <p>최근 {POPULAR_DAYS}일 동안 조회가 많은 페이지 상위 {POPULAR_LIMIT}개입니다. 제목을 누르면 해당 페이지가 새 창으로 열립니다.</p></div>
    {screen_tabs}</div>
  <nav class="range-tabs site-tabs" aria-label="사이트">{site_tabs}</nav>
  <p class="stat-scope">보는 범위: <strong>{scope}</strong></p>
  <ol class="popular-list">{items}</ol>
</main>"#
    )
}

struct View<'a> {
    days: i32,
    site: &'a str,
    summary: &'a Summary,
    daily: &'a [DailyStat],
    pages: &'a [PageStat],
    sites: &'a [SiteStat],
    community: &'a CommunityCounts,
}

fn query_value(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'_' => (byte as char).to_string(),
            _ => format!("%{byte:02X}"),
        })
        .collect()
}

fn render(view: &View) -> String {
    let View { days, site, summary, daily, pages, sites, community } = view;
    let days = *days;
    let site_param = query_value(site);

    let tabs: String = RANGES
        .iter()
        .map(|range| {
            let current = if *range == days { " aria-current=\"page\"" } else { "" };
            format!("<a href=\"/admin/stats?days={range}&amp;site={site_param}\"{current}>{range}일</a>")
        })
        .collect();

    let all_current = if site.is_empty() { " aria-current=\"page\"" } else { "" };
    let mut site_tabs = format!("<a href=\"/admin/stats?days={days}\"{all_current}>전체</a>");
    let mut known = false;
    for stats in sites.iter() {
        known |= stats.site.as_str() == *site;
        let current = if stats.site.as_str() == *site { " aria-current=\"page\"" } else { "" };
        site_tabs.push_str(&format!(
            "<a href=\"/admin/stats?days={days}&amp;site={}\"{current} title=\"조회 {}회 · 방문자 {}명\">{}</a>",
            query_value(&stats.site),
            stats.views,
            stats.visitors,
            escape(&stats.site)
        ));
    }
    if !site.is_empty() && !known {
        site_tabs.push_str(&format!("<a aria-current=\"page\">{}</a>", escape(site)));
    }

    let site_rows: String = if sites.is_empty() {
        "<tr><td colspan=\"3\" class=\"empty\">아직 기록된 방문이 없습니다.</td></tr>".to_owned()
    } else {
        sites
            .iter()
            .map(|stats| {
                format!(
                    "<tr><td><a href=\"/admin/stats?days={days}&amp;site={}\">{}</a></td><td>{}</td><td>{}</td></tr>",
                    query_value(&stats.site),
                    escape(&stats.site),
                    stats.views,
                    stats.visitors
                )
            })
            .collect()
    };

    let max = daily.iter().map(|day| day.views).max().unwrap_or(0).max(1);
    let bars: String = daily
        .iter()
        .map(|day| {
            let height = if day.views == 0 {
                1
            } else {
                (day.views * 100 / max).max(3)
            };
            format!(
                "<div class=\"bar\" title=\"{}: 조회 {}회 · 방문자 {}명\" style=\"height:{height}%\"></div>",
                day.date, day.views, day.visitors
            )
        })
        .collect();
    let first = daily.first().map(|day| day.date.as_str()).unwrap_or("");
    let last = daily.last().map(|day| day.date.as_str()).unwrap_or("");

    let rows: String = if pages.is_empty() {
        "<tr><td colspan=\"4\" class=\"empty\">아직 기록된 방문이 없습니다.</td></tr>".to_owned()
    } else {
        pages
            .iter()
            .enumerate()
            .map(|(index, page)| {
                let label = if site.is_empty() {
                    format!(
                        "<span class=\"stat-site\">{}</span><code>{}</code>",
                        escape(&page.site),
                        escape(&page.path)
                    )
                } else {
                    format!("<code>{}</code>", escape(&page.path))
                };
                format!(
                    "<tr><td>{}</td><td>{label}</td><td>{}</td><td>{}</td></tr>",
                    index + 1,
                    page.views,
                    page.visitors
                )
            })
            .collect()
    };

    let card = |label: &str, value: &TrafficCount| {
        format!(
            "<div class=\"stat-card\"><span>{label}</span><strong>{}</strong><small>방문자 {}명</small></div>",
            value.views, value.visitors
        )
    };
    let scope = if site.is_empty() { "모든 사이트".to_owned() } else { escape(site) };

    format!(
        r#"<main class="board admin-stats">
  <div class="board-heading"><div><span class="eyebrow muted">ADMIN</span><h1>접속 통계</h1>
    <p>CozySoft 사이트들의 페이지 조회 수입니다. 방문자는 IP와 브라우저 정보를 해시한 값으로 구분하며, 서버를 다시 시작하면 새 방문자로 집계됩니다. 날짜는 한국 시간 기준입니다.</p></div>
    <nav class="range-tabs" aria-label="기간">{tabs}</nav>
    <nav class="range-tabs" aria-label="화면"><a aria-current="page">접속 통계</a><a href="/admin/stats/popular">인기 페이지</a></nav></div>
  <nav class="range-tabs site-tabs" aria-label="사이트">{site_tabs}</nav>
  <p class="stat-scope">보는 범위: <strong>{scope}</strong></p>
  <div class="stat-grid">{today}{week}{range}
    <div class="stat-card"><span>회원 · 질문 · 답변</span><strong>{members}</strong><small>질문 {questions}개 · 답변 {answers}개</small></div></div>
  <section class="board-card"><h2>일별 조회 수</h2>
    <div class="chart" role="img" aria-label="일별 조회 수 막대 그래프">{bars}</div>
    <div class="chart-axis"><span>{first}</span><span>{last}</span></div></section>
  <section class="board-card"><h2>사이트별 (최근 {days}일)</h2>
    <table class="stat-table"><thead><tr><th>사이트</th><th>조회</th><th>방문자</th></tr></thead><tbody>{site_rows}</tbody></table></section>
  <section class="board-card"><h2>인기 페이지 (최근 {days}일) <a class="more-link" href="/admin/stats/popular">요약과 링크 보기 →</a></h2>
    <table class="stat-table"><thead><tr><th>#</th><th>경로</th><th>조회</th><th>방문자</th></tr></thead><tbody>{rows}</tbody></table></section>
</main>"#,
        today = card("오늘", &summary.today),
        week = card("최근 7일", &summary.week),
        range = card(&format!("최근 {days}일"), &summary.range),
        members = community.users,
        questions = community.questions,
        answers = community.answers,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn beacon_parses_path_title_and_summary() {
        let (path, meta) = parse_beacon("/docs/a\n  제목\u{7} 입니다 \n요약   문장");
        assert_eq!(path, "/docs/a");
        assert_eq!(meta, Some(("제목 입니다".to_owned(), "요약 문장".to_owned())));
        assert_eq!(parse_beacon("/docs/a"), ("/docs/a", None));
        let long = format!("/p\n{}\n", "가".repeat(500));
        assert_eq!(parse_beacon(&long).1.unwrap().0.chars().count(), MAX_TITLE);
    }

    #[test]
    fn popular_page_is_escaped_and_linked() {
        let pages = vec![PopularPage {
            site: "rust.cozysoft.kr".into(),
            path: "/docs/a".into(),
            title: "<b>제목</b>".into(),
            summary: "요약 & 설명".into(),
            views: 7,
            visitors: 3,
        }];
        let sites = [SiteStat {
            site: "rust.cozysoft.kr".into(),
            views: 7,
            visitors: 3,
        }];
        let html = render_popular("", &pages, &sites, "https", false);
        assert!(html.contains("방문자 3명"));
        let public = render_popular("", &pages, &sites, "https", true);
        assert!(!public.contains("방문자") && !public.contains("ADMIN") && !public.contains("/admin"));
        assert!(html.contains("href=\"https://rust.cozysoft.kr/docs/a\""));
        assert!(html.contains("&lt;b&gt;제목"));
        assert!(html.contains("요약 &amp; 설명"));
        assert!(!html.contains("<b>제목"));
    }

    #[test]
    fn only_public_pages_and_real_browsers_are_counted() {
        assert!(trackable("/"));
        assert!(trackable("/questions/3"));
        for path in ["/admin/stats", "/auth/logout", "/stats/collect", "/assets/cozysoft-logo.svg", "/style.css", "/editor.js"] {
            assert!(!trackable(path), "{path}");
        }
        assert!(is_bot("Googlebot/2.1"));
        assert!(is_bot(""));
        assert!(!is_bot("Mozilla/5.0 (Windows NT 10.0) Chrome/120"));
    }

    #[test]
    fn visitor_hash_is_stable_and_hides_the_address() {
        let hash = visitor_hash("203.0.113.9", "Mozilla/5.0");
        assert_eq!(hash, visitor_hash("203.0.113.9", "Mozilla/5.0"));
        assert_ne!(hash, visitor_hash("203.0.113.10", "Mozilla/5.0"));
        assert!(!hash.contains("203"));
    }

    #[test]
    fn beacons_are_accepted_only_from_allowed_origins_and_clean_paths() {
        let allowed = parse_hosts(DEFAULT_ALLOWED_HOSTS);
        assert_eq!(site_of("https://rust.cozysoft.kr").as_deref(), Some("rust.cozysoft.kr"));
        assert_eq!(site_of("http://localhost:7000").as_deref(), Some("localhost:7000"));
        assert_eq!(site_of("null"), None);
        assert_eq!(site_of("ftp://cozysoft.kr"), None);
        for site in ["cozysoft.kr", "algo.cozysoft.kr", "localhost:7000", "127.0.0.1:5000"] {
            assert!(host_allowed(site, &allowed), "{site}");
        }
        for site in ["evilcozysoft.kr", "cozysoft.kr.evil.com", "example.com"] {
            assert!(!host_allowed(site, &allowed), "{site}");
        }
        assert!(valid_path("/docs/types"));
        for path in ["", "docs", "//evil.com", "/a\nb", &format!("/{}", "a".repeat(MAX_PATH))] {
            assert!(!valid_path(path), "{path:?}");
        }
    }

    #[test]
    fn one_visitor_cannot_flood_the_beacon() {
        let visitor = "flood-test-visitor";
        let accepted = (0..BEACONS_PER_MINUTE + 5).filter(|_| within_limit(visitor)).count();
        assert_eq!(accepted as u32, BEACONS_PER_MINUTE);
    }

    #[test]
    fn dashboard_escapes_input_and_scales_bars() {
        let summary = Summary {
            today: TrafficCount {
                views: 1,
                visitors: 1,
            },
            week: TrafficCount {
                views: 2,
                visitors: 2,
            },
            range: TrafficCount {
                views: 3,
                visitors: 3,
            },
        };
        let daily = vec![
            DailyStat {
                date: "12-01".to_owned(),
                views: 0,
                visitors: 0,
            },
            DailyStat {
                date: "12-02".to_owned(),
                views: 4,
                visitors: 2,
            },
        ];
        let pages = vec![PageStat {
            site: "algo.cozysoft.kr".to_owned(),
            path: "/q/<script>".to_owned(),
            views: 4,
            visitors: 2,
        }];
        let sites = vec![SiteStat {
            site: "algo.cozysoft.kr".to_owned(),
            views: 4,
            visitors: 2,
        }];
        let community = CommunityCounts {
            users: 5,
            questions: 6,
            answers: 7,
        };
        let all = render(&View { days: 30, site: "", summary: &summary, daily: &daily, pages: &pages, sites: &sites, community: &community });
        assert!(all.contains("&lt;script&gt;") && !all.contains("<script>"));
        assert!(all.contains("height:100%") && all.contains("height:1%"));
        assert!(all.contains("aria-current=\"page\">30일"));
        assert!(all.contains("<span class=\"stat-site\">algo.cozysoft.kr</span>"));
        let one = render(&View { days: 7, site: "algo.cozysoft.kr", summary: &summary, daily: &daily, pages: &pages, sites: &sites, community: &community });
        assert!(one.contains("site=algo.cozysoft.kr\" aria-current=\"page\""));
        assert!(!one.contains("stat-site"));
    }
}
