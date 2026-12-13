use std::{path::PathBuf, sync::Arc};

use axum::{
    Form, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use serde::Deserialize;
use subtle::ConstantTimeEq;
use tokio::io::AsyncWriteExt;
use tokio_util::io::ReaderStream;

use crate::auth::{Auth, SessionUser, escape, internal};
use crate::board::{hidden_csrf, markdown};

type SoftResult<T> = Result<T, Response>;

#[derive(sqlx::FromRow)]
struct SoftwareSummary {
    id: i64,
    name: String,
    version: String,
    platform: String,
    size_bytes: i64,
    download_count: i64,
    author_name: String,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct SoftwareEdit {
    user_id: i64,
    name: String,
    version: String,
    platform: String,
    description: String,
    file_name: String,
}

#[derive(sqlx::FromRow)]
struct SoftwareFile {
    user_id: i64,
    stored_name: String,
}

#[derive(sqlx::FromRow)]
struct SoftwareDetail {
    user_id: i64,
    name: String,
    version: String,
    platform: String,
    description: String,
    file_name: String,
    size_bytes: i64,
    download_count: i64,
    author_name: String,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct DownloadFile {
    stored_name: String,
    file_name: String,
}

const MAX_FILE_BYTES: u64 = 500 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const UPLOAD_DIR: &str = "uploads";
const IMAGE_DIR: &str = "uploads/images";
const IMAGE_URL_PREFIX: &str = "/software/images/";
const ATTACHMENT_DIR: &str = "uploads/attachments";
const ATTACHMENT_URL_PREFIX: &str = "/software/attachments/";
const MAX_ATTACHMENT_BYTES: u64 = 100 * 1024 * 1024;
const ATTACHMENT_EXTENSIONS: [&str; 22] = [
    "pdf", "zip", "7z", "txt", "md", "csv", "json", "log", "doc", "docx", "xls", "xlsx", "ppt", "pptx",
    "hwp", "hwpx", "odt", "ods", "odp", "rtf", "tar", "gz",
];
const PLATFORMS: [&str; 5] = ["Windows", "macOS", "Linux", "Android/iOS", "기타"];

pub fn routes() -> Router<Arc<Auth>> {
    Router::new()
        .route("/software", get(list))
        .route(
            "/software/new",
            get(new_form)
                .post(create)
                .layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize + 1024 * 1024)),
        )
        .route(
            "/software/images",
            post(upload_image).layer(DefaultBodyLimit::max(MAX_IMAGE_BYTES + 64 * 1024)),
        )
        .route("/software/images/{name}", get(show_image))
        .route(
            "/software/attachments",
            post(upload_attachment).layer(DefaultBodyLimit::max(MAX_ATTACHMENT_BYTES as usize + 64 * 1024)),
        )
        .route("/software/attachments/{id}/{name}", get(download_attachment))
        .route("/software/{id}", get(detail))
        .route(
            "/software/{id}/edit",
            get(edit_form)
                .post(update)
                .layer(DefaultBodyLimit::max(MAX_FILE_BYTES as usize + 1024 * 1024)),
        )
        .route("/software/{id}/download", get(download))
        .route("/software/{id}/delete", post(delete))
        .layer(DefaultBodyLimit::max(16 * 1024))
}

// Only images uploaded through this module may be embedded: a fixed prefix,
// a 32-hex random name and an allow-listed extension. Shared with the Q&A board.
pub(crate) fn is_local_image(url: &str) -> bool {
    let Some(name) = url.strip_prefix(IMAGE_URL_PREFIX) else {
        return false;
    };
    image_mime(name).is_some()
}

fn image_mime(name: &str) -> Option<&'static str> {
    let (stem, ext) = name.split_once('.')?;
    if stem.len() != 32 || !stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    match ext {
        "png" => Some("image/png"),
        "jpg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "svg" => Some("image/svg+xml"),
        _ => None,
    }
}

// The extension comes from the file signature, never from the client's name or type.
fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Some("gif")
    } else if bytes.len() > 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("webp")
    } else if safe_svg(bytes) {
        Some("svg")
    } else {
        None
    }
}

fn safe_svg(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Ok(document) = roxmltree::Document::parse(text) else {
        return false;
    };
    let root = document.root_element();
    root.tag_name().name() == "svg"
        && root.tag_name().namespace() == Some("http://www.w3.org/2000/svg")
        && document.descendants().filter(|node| node.is_element()).all(|node| {
            node.tag_name().namespace() == Some("http://www.w3.org/2000/svg")
                && !matches!(node.tag_name().name(), "script" | "foreignObject")
                && node.attributes().all(|attribute| {
                    !attribute.name().to_ascii_lowercase().starts_with("on")
                        && (attribute.name() != "href" || attribute.value().starts_with('#'))
                })
        })
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Html(format!(
            "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>소프트웨어 오류</title><p>{}</p><a href=\"/software\">소프트웨어 목록으로</a></html>",
            escape(message)
        )),
    )
        .into_response()
}

fn database(error: sqlx::Error) -> Response {
    internal("software database error", error).into_response()
}

async fn user(auth: &Auth, jar: &CookieJar) -> SoftResult<SessionUser> {
    auth.session(jar)
        .await
        .map_err(IntoResponse::into_response)?
        .ok_or_else(|| {
            error(
                StatusCode::UNAUTHORIZED,
                "로그인이 필요합니다. 홈에서 로그인해 주세요.",
            )
        })
}

fn check_csrf(user: &SessionUser, token: &str) -> SoftResult<()> {
    if token.len() == user.csrf.len() && bool::from(token.as_bytes().ct_eq(user.csrf.as_bytes())) {
        Ok(())
    } else {
        Err(error(
            StatusCode::FORBIDDEN,
            "요청을 확인할 수 없습니다. 페이지를 새로고침해 주세요.",
        ))
    }
}

async fn page(auth: &Auth, jar: &CookieJar, title: &str, body: String) -> Response {
    let header = auth.header(jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(crate::render_layout(
            title,
            &header,
            &format!("<main class=\"board\">{body}</main><script src=\"/editor.js\" defer></script>"),
        )),
    )
        .into_response()
}

fn human_size(bytes: i64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

// Keeps only the last path component and drops control characters and quotes.
fn sanitize_file_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut name: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '"' | '<' | '>' | ':' | '|' | '?' | '*'))
        .collect();
    while name.len() > 200 {
        name.pop();
    }
    let name = name.trim().trim_matches('.').to_owned();
    if name.is_empty() {
        "download".to_owned()
    } else {
        name
    }
}

fn content_disposition(file_name: &str) -> String {
    let fallback: String = file_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' })
        .collect();
    let mut encoded = String::new();
    for byte in file_name.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn valid_text(value: &str, max_chars: usize, max_bytes: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_bytes
        && value.chars().count() <= max_chars
        && !value.contains('\0')
}

fn upload_path(stored: &str) -> PathBuf {
    PathBuf::from(UPLOAD_DIR).join(stored)
}

#[derive(Deserialize)]
struct Filter {
    q: Option<String>,
    platform: Option<String>,
    sort: Option<String>,
}

async fn list(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(filter): Query<Filter>,
) -> SoftResult<Response> {
    let current = auth.session(&jar).await.map_err(IntoResponse::into_response)?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let q = filter.q.unwrap_or_default().trim().chars().take(100).collect::<String>();
    let platform = filter.platform.filter(|p| PLATFORMS.contains(&p.as_str())).unwrap_or_default();
    let popular = filter.sort.as_deref() == Some("downloads");
    let pattern = format!(
        "%{}%",
        q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
    );
    let rows = sqlx::query_as::<_, SoftwareSummary>(
        "SELECT s.id, s.name, s.version, s.platform, s.size_bytes, s.download_count, u.display_name AS author_name, to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD') AS created_at FROM cozysoft_software s JOIN cozysoft_users u ON u.id = s.user_id WHERE ($1 = '' OR s.name ILIKE $2 OR s.description ILIKE $2) AND ($3 = '' OR s.platform = $3) ORDER BY CASE WHEN $4 THEN s.download_count END DESC NULLS LAST, s.id DESC LIMIT 200",
    )
    .bind(&q)
    .bind(&pattern)
    .bind(&platform)
    .bind(popular)
    .fetch_all(&auth.pool)
    .await
    .map_err(database)?;
    let options: String = std::iter::once("")
        .chain(PLATFORMS)
        .map(|p| {
            let label = if p.is_empty() { "모든 플랫폼" } else { p };
            let selected = if p == platform { " selected" } else { "" };
            format!("<option value=\"{p}\"{selected}>{label}</option>")
        })
        .collect();
    let mut body = format!(
        "<h1>소프트웨어</h1><p>누구나 목록을 볼 수 있고, 로그인한 사용자는 소프트웨어를 등록하고 내려받을 수 있습니다.</p>\
         <form class=\"board-form software-search\" method=\"get\" action=\"/software\">\
         <input name=\"q\" value=\"{}\" maxlength=\"100\" placeholder=\"이름 또는 설명 검색\" aria-label=\"이름 또는 설명 검색\">\
         <select name=\"platform\" aria-label=\"플랫폼\">{options}</select>\
         <select name=\"sort\" aria-label=\"정렬\"><option value=\"\">최신순</option><option value=\"downloads\"{}>다운로드순</option></select>\
         <button class=\"button\" type=\"submit\">조회</button></form>",
        escape(&q),
        if popular { " selected" } else { "" },
    );
    if current.is_some() {
        body.push_str("<p><a class=\"button\" href=\"/software/new\">소프트웨어 등록</a></p>");
    } else {
        body.push_str("<p>등록과 다운로드는 <a href=\"/\">홈</a>에서 로그인한 뒤 이용할 수 있습니다.</p>");
    }
    if rows.is_empty() {
        body.push_str("<div class=\"board-card\">조건에 맞는 소프트웨어가 없습니다.</div>");
    } else {
        body.push_str("<div class=\"software-list\">");
        for software in rows {
            body.push_str(&software_card(&software));
        }
        body.push_str("</div>");
    }
    Ok(page(&auth, &jar, "소프트웨어 | CozySoft", body).await)
}

fn software_card(software: &SoftwareSummary) -> String {
    format!(
        "<article class=\"software-card\"><h2><a href=\"/software/{}\">{}</a></h2>\
         <dl class=\"software-meta\"><div><dt>버전</dt><dd>{}</dd></div>\
         <div><dt>플랫폼</dt><dd>{}</dd></div><div><dt>크기</dt><dd>{}</dd></div>\
         <div><dt>다운로드</dt><dd>{}회</dd></div><div><dt>등록자</dt><dd>{}</dd></div>\
         <div><dt>등록일</dt><dd>{}</dd></div></dl></article>",
        software.id,
        escape(&software.name),
        escape(&software.version),
        escape(&software.platform),
        human_size(software.size_bytes),
        software.download_count,
        escape(&software.author_name),
        escape(&software.created_at),
    )
}

struct FormValues<'a> {
    name: &'a str,
    version: &'a str,
    platform: &'a str,
    description: &'a str,
    file_name: Option<&'a str>,
}

fn software_form(user: &SessionUser, heading: &str, action: &str, values: &FormValues) -> String {
    let options: String = PLATFORMS
        .iter()
        .map(|p| {
            let selected = if *p == values.platform { " selected" } else { "" };
            format!("<option value=\"{p}\"{selected}>{p}</option>")
        })
        .collect();
    let file_row = match values.file_name {
        Some(current) => format!(
            "<label for=\"file\">파일 교체 (선택, 최대 500MB)</label><input id=\"file\" type=\"file\" name=\"file\">\
             <p class=\"board-meta\">현재 파일: {}. 새 파일을 고르지 않으면 그대로 유지됩니다.</p>",
            escape(current)
        ),
        None => "<label for=\"file\">파일 (최대 500MB)</label><input id=\"file\" type=\"file\" name=\"file\" required>\
                 <p class=\"board-meta\">업로드한 파일은 로그인한 사용자에게 공개됩니다. 권리가 있는 파일만 등록해 주세요.</p>"
            .to_owned(),
    };
    format!(
        "<h1>{heading}</h1><form class=\"board-form\" method=\"post\" action=\"{action}\" enctype=\"multipart/form-data\">{}\
         <label for=\"name\">이름</label><input id=\"name\" name=\"name\" maxlength=\"100\" value=\"{}\" required>\
         <label for=\"version\">버전</label><input id=\"version\" name=\"version\" maxlength=\"50\" value=\"{}\" required>\
         <label for=\"platform\">플랫폼</label><select id=\"platform\" name=\"platform\">{options}</select>\
         <label for=\"description\">설명 (마크다운, 이미지는 도구 모음의 이미지 버튼으로 업로드)</label><textarea id=\"description\" name=\"description\" maxlength=\"10000\" data-image-upload=\"/software/images\" required>{}</textarea>\
         {file_row}\
         <button class=\"button\" type=\"submit\">저장</button></form>",
        hidden_csrf(user),
        escape(values.name),
        escape(values.version),
        escape(values.description),
    )
}

async fn new_form(State(auth): State<Arc<Auth>>, jar: CookieJar) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    let values = FormValues {
        name: "",
        version: "",
        platform: PLATFORMS[0],
        description: "",
        file_name: None,
    };
    let body = software_form(&user, "소프트웨어 등록", "/software/new", &values);
    Ok(page(&auth, &jar, "소프트웨어 등록 | CozySoft", body).await)
}

async fn text_field(field: axum::extract::multipart::Field<'_>) -> SoftResult<String> {
    field
        .text()
        .await
        .map_err(|_| error(StatusCode::BAD_REQUEST, "입력 내용을 읽을 수 없습니다."))
}

// Streams one multipart file field to a random name under uploads/.
// Returns (original name, stored name, size).
async fn save_upload(field: axum::extract::multipart::Field<'_>) -> SoftResult<(String, String, i64)> {
    stream_field(field, UPLOAD_DIR, MAX_FILE_BYTES, "파일은 500MB 이하여야 합니다.").await
}

async fn stream_field(
    mut field: axum::extract::multipart::Field<'_>,
    dir: &str,
    max_bytes: u64,
    too_large: &str,
) -> SoftResult<(String, String, i64)> {
    let bad = |message: &str| error(StatusCode::BAD_REQUEST, message);
    let original = sanitize_file_name(field.file_name().unwrap_or(""));
    let stored = format!("{:032x}", rand::random::<u128>());
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(|e| internal("upload directory", e).into_response())?;
    let path = PathBuf::from(dir).join(&stored);
    let mut file = tokio::fs::File::create(&path)
        .await
        .map_err(|e| internal("upload create", e).into_response())?;
    let mut size: u64 = 0;
    let outcome: SoftResult<()> = async {
        while let Some(chunk) = field
            .chunk()
            .await
            .map_err(|_| bad("파일을 받는 중 오류가 발생했습니다."))?
        {
            size += chunk.len() as u64;
            if size > max_bytes {
                return Err(error(StatusCode::PAYLOAD_TOO_LARGE, too_large));
            }
            file.write_all(&chunk)
                .await
                .map_err(|e| internal("upload write", e).into_response())?;
        }
        file.flush().await.map_err(|e| internal("upload flush", e).into_response())
    }
    .await;
    drop(file);
    if let Err(response) = outcome {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(response);
    }
    if size == 0 {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(bad("빈 파일은 등록할 수 없습니다."));
    }
    Ok((original, stored, size as i64))
}

struct Submission {
    name: String,
    version: String,
    platform: String,
    description: String,
    file: Option<(String, String, i64)>,
}

impl Submission {
    fn valid(&self) -> bool {
        valid_text(&self.name, 100, 400)
            && valid_text(&self.version, 50, 200)
            && valid_text(&self.description, 10_000, 40_000)
            && PLATFORMS.contains(&self.platform.as_str())
    }
}

// Reads the multipart form. The CSRF token must be the first field, and the
// file (last field) is only stored once the text fields are valid.
async fn read_submission(user: &SessionUser, multipart: &mut Multipart) -> SoftResult<Submission> {
    let bad = |message: &str| error(StatusCode::BAD_REQUEST, message);
    let mut submission = Submission {
        name: String::new(),
        version: String::new(),
        platform: String::new(),
        description: String::new(),
        file: None,
    };
    let mut csrf_ok = false;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| bad("업로드 요청을 읽을 수 없습니다."))?
    {
        let field_name = field.name().unwrap_or("").to_owned();
        if field_name == "csrf" {
            check_csrf(user, &text_field(field).await?)?;
            csrf_ok = true;
            continue;
        }
        if !csrf_ok {
            return Err(error(StatusCode::FORBIDDEN, "요청을 확인할 수 없습니다. 페이지를 새로고침해 주세요."));
        }
        match field_name.as_str() {
            "name" => submission.name = text_field(field).await?.trim().to_owned(),
            "version" => submission.version = text_field(field).await?.trim().to_owned(),
            "platform" => submission.platform = text_field(field).await?,
            "description" => submission.description = text_field(field).await?,
            "file" => {
                if !submission.valid() {
                    return Err(bad("이름, 버전, 플랫폼, 설명을 올바르게 입력해 주세요."));
                }
                if field.file_name().is_some_and(|n| !n.is_empty()) {
                    submission.file = Some(save_upload(field).await?);
                }
                break;
            }
            _ => {}
        }
    }
    if !submission.valid() {
        return Err(bad("이름, 버전, 플랫폼, 설명을 올바르게 입력해 주세요."));
    }
    Ok(submission)
}

async fn create(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    mut multipart: Multipart,
) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let submission = read_submission(&user, &mut multipart).await?;
    let (name, version, platform, description) = (
        &submission.name,
        &submission.version,
        &submission.platform,
        &submission.description,
    );
    let Some((file_name, stored, size)) = submission.file.clone() else {
        return Err(error(StatusCode::BAD_REQUEST, "파일을 선택해 주세요."));
    };
    let inserted = sqlx::query_scalar::<_, i64>(
        "INSERT INTO cozysoft_software (user_id, name, version, platform, description, file_name, stored_name, size_bytes) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) RETURNING id",
    )
    .bind(user.id)
    .bind(&name)
    .bind(&version)
    .bind(&platform)
    .bind(&description)
    .bind(&file_name)
    .bind(&stored)
    .bind(size)
    .fetch_one(&auth.pool)
    .await;
    match inserted {
        Ok(id) => Ok(Redirect::to(&format!("/software/{id}")).into_response()),
        Err(e) => {
            let _ = tokio::fs::remove_file(upload_path(&stored)).await;
            Err(database(e))
        }
    }
}

fn ensure_can_manage(user: &SessionUser, owner: i64) -> SoftResult<()> {
    if user.is_admin || user.id == owner {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, "작성자 또는 관리자만 수정할 수 있습니다."))
    }
}

async fn edit_form(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let software =
        sqlx::query_as::<_, SoftwareEdit>(
            "SELECT user_id, name, version, platform, description, file_name FROM cozysoft_software WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&auth.pool)
        .await
        .map_err(database)?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "소프트웨어를 찾을 수 없습니다."))?;
    ensure_can_manage(&user, software.user_id)?;
    let values = FormValues {
        name: &software.name,
        version: &software.version,
        platform: &software.platform,
        description: &software.description,
        file_name: Some(&software.file_name),
    };
    let body = software_form(&user, "소프트웨어 수정", &format!("/software/{id}/edit"), &values);
    Ok(page(&auth, &jar, "소프트웨어 수정 | CozySoft", body).await)
}

async fn update(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    mut multipart: Multipart,
) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let file = sqlx::query_as::<_, SoftwareFile>(
        "SELECT user_id, stored_name FROM cozysoft_software WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "소프트웨어를 찾을 수 없습니다."))?;
    ensure_can_manage(&user, file.user_id)?;
    let submission = read_submission(&user, &mut multipart).await?;
    let result = match &submission.file {
        Some((file_name, stored, size)) => {
            sqlx::query(
                "UPDATE cozysoft_software SET name = $1, version = $2, platform = $3, description = $4, file_name = $5, stored_name = $6, size_bytes = $7 WHERE id = $8",
            )
            .bind(&submission.name)
            .bind(&submission.version)
            .bind(&submission.platform)
            .bind(&submission.description)
            .bind(file_name)
            .bind(stored)
            .bind(size)
            .bind(id)
            .execute(&auth.pool)
            .await
        }
        None => {
            sqlx::query(
                "UPDATE cozysoft_software SET name = $1, version = $2, platform = $3, description = $4 WHERE id = $5",
            )
            .bind(&submission.name)
            .bind(&submission.version)
            .bind(&submission.platform)
            .bind(&submission.description)
            .bind(id)
            .execute(&auth.pool)
            .await
        }
    };
    match result {
        Ok(_) => {
            if submission.file.is_some() {
                let _ = tokio::fs::remove_file(upload_path(&file.stored_name)).await;
            }
            Ok(Redirect::to(&format!("/software/{id}")).into_response())
        }
        Err(e) => {
            if let Some((_, stored, _)) = &submission.file {
                let _ = tokio::fs::remove_file(upload_path(stored)).await;
            }
            Err(database(e))
        }
    }
}

async fn detail(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> SoftResult<Response> {
    let current = auth.session(&jar).await.map_err(IntoResponse::into_response)?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let software = sqlx::query_as::<_, SoftwareDetail>(
        "SELECT s.user_id, s.name, s.version, s.platform, s.description, s.file_name, s.size_bytes, s.download_count, u.display_name AS author_name, to_char(s.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at FROM cozysoft_software s JOIN cozysoft_users u ON u.id = s.user_id WHERE s.id = $1",
    )
    .bind(id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "소프트웨어를 찾을 수 없습니다."))?;
    let mut body = format!(
        "<article class=\"board-card\"><h1>{} <small>{}</small></h1><div class=\"board-meta\">{} · {} · {} · 다운로드 {}회 · {}님이 {} 등록</div><div class=\"prose\">{}</div><p class=\"board-meta\">파일: {} ({})</p><div class=\"board-actions\">",
        escape(&software.name),
        escape(&software.version),
        escape(&software.platform),
        escape(&software.file_name),
        human_size(software.size_bytes),
        software.download_count,
        escape(&software.author_name),
        escape(&software.created_at),
        markdown(&software.description),
        escape(&software.file_name),
        human_size(software.size_bytes),
    );
    match &current {
        Some(user) => {
            body.push_str(&format!("<a class=\"button\" href=\"/software/{id}/download\">다운로드</a>"));
            if user.is_admin || user.id == software.user_id {
                body.push_str(&format!("<a class=\"button\" href=\"/software/{id}/edit\">수정</a>"));
                body.push_str(&format!(
                    "<form method=\"post\" action=\"/software/{id}/delete\" onsubmit=\"return confirm('삭제할까요?')\">{}<button class=\"button\" type=\"submit\">삭제</button></form>",
                    hidden_csrf(user)
                ));
            }
        }
        None => body.push_str("<span>다운로드하려면 <a href=\"/\">홈</a>에서 로그인해 주세요.</span>"),
    }
    body.push_str("</div></article><p><a href=\"/software\">← 목록</a></p>");
    Ok(page(
        &auth,
        &jar,
        &format!("{} | CozySoft", software.name),
        body,
    )
    .await)
}

async fn download(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> SoftResult<Response> {
    user(&auth, &jar).await?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let download = sqlx::query_as::<_, DownloadFile>(
        "SELECT stored_name, file_name FROM cozysoft_software WHERE id = $1",
    )
    .bind(id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "소프트웨어를 찾을 수 없습니다."))?;
    let file = tokio::fs::File::open(upload_path(&download.stored_name))
        .await
        .map_err(|_| error(StatusCode::NOT_FOUND, "파일을 찾을 수 없습니다."))?;
    let length = file.metadata().await.map(|m| m.len()).ok();
    sqlx::query("UPDATE cozysoft_software SET download_count = download_count + 1 WHERE id = $1")
        .bind(id)
        .execute(&auth.pool)
        .await
        .map_err(database)?;
    let mut response = Response::new(Body::from_stream(ReaderStream::new(file)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Ok(value) = HeaderValue::from_str(&content_disposition(&download.file_name)) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    Ok(response)
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf: String,
}

async fn upload_image(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    let token = headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    check_csrf(&user, token)?;
    let bad = |message: &str| error(StatusCode::BAD_REQUEST, message);
    let mut bytes = None;
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| bad("업로드 요청을 읽을 수 없습니다."))?
    {
        if field.name() == Some("image") {
            let data = field
                .bytes()
                .await
                .map_err(|_| error(StatusCode::PAYLOAD_TOO_LARGE, "이미지는 5MB 이하여야 합니다."))?;
            bytes = Some(data);
            break;
        }
    }
    let bytes = bytes.ok_or_else(|| bad("이미지를 선택해 주세요."))?;
    if bytes.is_empty() || bytes.len() > MAX_IMAGE_BYTES {
        return Err(bad("이미지는 5MB 이하여야 합니다."));
    }
    let ext = image_extension(&bytes)
        .ok_or_else(|| bad("PNG, JPEG, GIF, WebP 또는 안전한 SVG 이미지만 올릴 수 있습니다. SVG의 스크립트와 외부 참조는 허용되지 않습니다."))?;
    let name = format!("{:032x}.{ext}", rand::random::<u128>());
    tokio::fs::create_dir_all(IMAGE_DIR)
        .await
        .map_err(|e| internal("image directory", e).into_response())?;
    tokio::fs::write(PathBuf::from(IMAGE_DIR).join(&name), &bytes)
        .await
        .map_err(|e| internal("image write", e).into_response())?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!("{{\"url\":\"{IMAGE_URL_PREFIX}{name}\"}}"),
    )
        .into_response())
}

fn is_stored_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

// Uploaded attachments: fixed prefix, 32-hex id and a file name used only for display.
pub(crate) fn is_local_attachment(url: &str) -> bool {
    url.strip_prefix(ATTACHMENT_URL_PREFIX)
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(id, name)| is_stored_id(id) && !name.is_empty() && name.len() <= 700 && !name.contains('/'))
}

fn attachment_allowed(name: &str) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| ATTACHMENT_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
}

async fn upload_attachment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> SoftResult<Response> {
    let user = user(&auth, &jar).await?;
    let token = headers
        .get("x-csrf-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    check_csrf(&user, token)?;
    let bad = |message: &str| error(StatusCode::BAD_REQUEST, message);
    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|_| bad("업로드 요청을 읽을 수 없습니다."))?
    {
        if field.name() != Some("file") {
            continue;
        }
        if !attachment_allowed(&sanitize_file_name(field.file_name().unwrap_or(""))) {
            return Err(bad("허용되지 않는 파일 형식입니다. (pdf, zip, txt, 문서 파일 등)"));
        }
        let (_, stored, size) = stream_field(
            field,
            ATTACHMENT_DIR,
            MAX_ATTACHMENT_BYTES,
            "첨부 파일은 100MB 이하여야 합니다.",
        )
        .await?;
        return Ok((
            [
                (header::CONTENT_TYPE, "application/json"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            format!("{{\"id\":\"{stored}\",\"size\":{size}}}"),
        )
            .into_response());
    }
    Err(bad("파일을 선택해 주세요."))
}

async fn download_attachment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, name)): Path<(String, String)>,
) -> SoftResult<Response> {
    user(&auth, &jar).await?;
    let missing = || error(StatusCode::NOT_FOUND, "파일을 찾을 수 없습니다.");
    if !is_stored_id(&id) {
        return Err(missing());
    }
    let file = tokio::fs::File::open(PathBuf::from(ATTACHMENT_DIR).join(&id))
        .await
        .map_err(|_| missing())?;
    let length = file.metadata().await.map(|m| m.len()).ok();
    let mut response = Response::new(Body::from_stream(ReaderStream::new(file)));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/octet-stream"));
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("private, no-store"));
    if let Ok(value) = HeaderValue::from_str(&content_disposition(&sanitize_file_name(&name))) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    if let Some(length) = length {
        headers.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    }
    Ok(response)
}

async fn show_image(Path(name): Path<String>) -> SoftResult<Response> {
    let mime = image_mime(&name).ok_or_else(|| error(StatusCode::NOT_FOUND, "이미지를 찾을 수 없습니다."))?;
    let data = tokio::fs::read(PathBuf::from(IMAGE_DIR).join(&name))
        .await
        .map_err(|_| error(StatusCode::NOT_FOUND, "이미지를 찾을 수 없습니다."))?;
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CACHE_CONTROL, "public, max-age=86400"),
            (header::CONTENT_SECURITY_POLICY, "default-src 'none'; style-src 'unsafe-inline'; sandbox"),
        ],
        data,
    )
        .into_response())
}

async fn delete(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> SoftResult<Redirect> {
    let user = user(&auth, &jar).await?;
    check_csrf(&user, &form.csrf)?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let stored = sqlx::query_scalar::<_, String>(
        "DELETE FROM cozysoft_software WHERE id = $1 AND (user_id = $2 OR $3) RETURNING stored_name",
    )
    .bind(id)
    .bind(user.id)
    .bind(user.is_admin)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "삭제할 수 있는 소프트웨어를 찾을 수 없습니다."))?;
    let _ = tokio::fs::remove_file(upload_path(&stored)).await;
    Ok(Redirect::to("/software"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn software_cards_keep_details_and_escape_user_content() {
        let html = software_card(&SoftwareSummary {
            id: 42,
            name: "<script>long software name</script>".into(),
            version: "1.0".into(),
            platform: "Linux".into(),
            size_bytes: 1536,
            download_count: 7,
            author_name: "A & B".into(),
            created_at: "2026-12-13".into(),
        });
        assert!(html.contains("<article class=\"software-card\">"));
        assert!(html.contains("href=\"/software/42\""));
        assert!(html.contains("&lt;script&gt;") && !html.contains("<script>"));
        assert!(html.contains("<dt>버전</dt><dd>1.0</dd>"));
        assert!(html.contains("<dt>플랫폼</dt><dd>Linux</dd>"));
        assert!(html.contains("<dt>크기</dt><dd>1.5 KB</dd>"));
        assert!(html.contains("<dt>다운로드</dt><dd>7회</dd>"));
        assert!(html.contains("<dt>등록자</dt><dd>A &amp; B</dd>"));
        assert!(html.contains("<dt>등록일</dt><dd>2026-12-13</dd>"));
    }

    #[test]
    fn file_names_are_sanitized() {
        assert_eq!(sanitize_file_name("../../etc/passwd"), "passwd");
        assert_eq!(sanitize_file_name("C:\\tmp\\a\"b.exe"), "ab.exe");
        assert_eq!(sanitize_file_name(".."), "download");
    }

    #[test]
    fn disposition_encodes_unicode() {
        let value = content_disposition("프로그램 1.zip");
        assert!(value.contains("filename*=UTF-8''%ED"));
        assert!(value.contains("filename=\"____"));
    }

    #[test]
    fn sizes_are_readable() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(1536), "1.5 KB");
    }

    #[test]
    fn image_type_comes_from_signature() {
        assert_eq!(image_extension(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]), Some("png"));
        assert_eq!(image_extension(&[0xFF, 0xD8, 0xFF, 0xE0]), Some("jpg"));
        assert_eq!(image_extension(b"GIF89a.."), Some("gif"));
        assert_eq!(image_extension(b"RIFF\0\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_extension(b"<svg onload=alert(1)>"), None);
    }

    #[test]
    fn svg_requires_valid_xml_and_rejects_active_content() {
        let svg = br##"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><style>rect { fill: red; }</style><defs><rect id="shape" width="10" height="10"/></defs><use href="#shape"/></svg>"##;
        assert_eq!(image_extension(svg), Some("svg"));
        for content in [
            "<script>alert(1)</script>",
            "<rect onload=\"alert(1)\"/>",
            "<foreignObject/>",
            "<use href=\"https://example.com/a.svg#shape\"/>",
            "<use href=\"javascript:alert(1)\"/>",
        ] {
            let svg = format!("<svg xmlns=\"http://www.w3.org/2000/svg\">{content}</svg>");
            assert_eq!(image_extension(svg.as_bytes()), None, "{content}");
        }
        assert!(!safe_svg(b"<svg/>"));
        assert!(!safe_svg(b"<svg xmlns=\"http://www.w3.org/2000/svg\">"));
        assert!(!safe_svg(br#"<!DOCTYPE svg [<!ENTITY x "text">]><svg xmlns="http://www.w3.org/2000/svg">&x;</svg>"#));
    }

    #[test]
    fn attachments_render_as_cards_only_when_local() {
        let id = "d".repeat(32);
        let url = format!("/software/attachments/{id}/%EB%AC%B8%EC%84%9C.pdf");
        assert!(is_local_attachment(&url));
        assert!(!is_local_attachment("/software/attachments/short/a.pdf"));
        assert!(!is_local_attachment(&format!("/software/attachments/{id}/a/b.pdf")));
        let html = markdown(&format!("[📎 문서.pdf (1.0 MB)]({url})"));
        assert!(html.contains("<a class=\"attachment\" href=\"/software/attachments/"));
        assert!(!markdown("[x](/software/attachments/zz/a.pdf)").contains("attachment\""));
        assert!(attachment_allowed("보고서.PDF"));
        assert!(!attachment_allowed("run.exe"));
        assert!(!attachment_allowed("noext"));
    }

    #[test]
    fn only_uploaded_images_can_be_embedded() {
        let good = format!("/software/images/{}.png", "a".repeat(32));
        assert!(is_local_image(&good));
        assert!(!is_local_image("https://evil.example/x.png"));
        assert!(!is_local_image("/software/images/../../etc/passwd"));
        assert!(is_local_image(&format!("/software/images/{}.svg", "a".repeat(32))));
        assert!(!is_local_image("/software/images/short.png"));
    }

    #[test]
    fn markdown_keeps_only_uploaded_images() {
        let good = format!("![스크린샷](/software/images/{}.png)", "b".repeat(32));
        let html = markdown(&good);
        assert!(html.contains("<img src=\"/software/images/"));
        assert!(html.contains("alt=\"스크린샷\""));
        let html = markdown("![x](https://evil.example/a.png) ![y](javascript:alert(1))");
        assert!(!html.contains("<img"));
    }
}
