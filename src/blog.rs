use std::sync::Arc;

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use pulldown_cmark::{Event, Parser};
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::auth::{Auth, SessionUser, escape, internal};
use crate::board::{hidden_csrf, render_markdown};

type BlogResult<T> = Result<T, Response>;

const PAGE_SIZE: i64 = 20;

#[derive(sqlx::FromRow)]
struct PostSummary {
    id: i64,
    title: String,
    body: String,
    author_name: String,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct Post {
    id: i64,
    user_id: i64,
    title: String,
    body: String,
    author_name: String,
    created_at: String,
    updated_at: String,
}

#[derive(sqlx::FromRow)]
struct Comment {
    id: i64,
    user_id: i64,
    body: String,
    author_name: String,
    created_at: String,
}

#[derive(sqlx::FromRow)]
struct CommentEdit {
    user_id: i64,
    body: String,
}

pub fn routes() -> Router<Arc<Auth>> {
    Router::new()
        .route("/blog", get(list))
        .route("/blog/new", get(new_post).post(create_post))
        .route("/blog/{id}", get(detail))
        .route("/blog/{id}/edit", get(edit_post).post(update_post))
        .route("/blog/{id}/delete", post(delete_post))
        .route("/blog/{id}/comments", post(create_comment))
        .route(
            "/blog/{id}/comments/{comment_id}/edit",
            get(edit_comment).post(update_comment),
        )
        .route("/blog/{id}/comments/{comment_id}/delete", post(delete_comment))
        .layer(DefaultBodyLimit::max(400 * 1024))
}

// Posts may embed uploaded images and external https images.
fn image_ok(url: &str) -> bool {
    crate::software::is_local_image(url) || is_external_image(url)
}

fn is_external_image(url: &str) -> bool {
    url.len() <= 2000
        && url.starts_with("https://")
        && url.len() > "https://".len()
        && !url.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>'))
}

fn markdown(text: &str) -> String {
    render_markdown(text, Some(image_ok))
}

// Plain-text preview of a post for the list.
fn excerpt(text: &str) -> String {
    let mut out = String::new();
    for event in Parser::new(text) {
        match event {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak | Event::End(_) => out.push(' '),
            _ => {}
        }
        if out.chars().count() > 200 {
            break;
        }
    }
    let flat = out.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > 160 {
        let mut cut: String = flat.chars().take(160).collect();
        cut.push('…');
        cut
    } else {
        flat
    }
}

fn like_pattern(q: &str) -> String {
    format!("%{}%", q.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"))
}

fn url_encode(value: &str) -> String {
    value
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Html(format!(
            "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>블로그 오류</title><p>{}</p><a href=\"/blog\">블로그 목록으로</a></html>",
            escape(message)
        )),
    )
        .into_response()
}

fn database(error: sqlx::Error) -> Response {
    internal("blog database error", error).into_response()
}

async fn user(auth: &Auth, jar: &CookieJar) -> BlogResult<SessionUser> {
    auth.session(jar)
        .await
        .map_err(IntoResponse::into_response)?
        .ok_or_else(|| error(StatusCode::UNAUTHORIZED, "로그인이 필요합니다. 홈에서 로그인해 주세요."))
}

fn csrf(user: &SessionUser, token: &str) -> BlogResult<()> {
    if token.len() == user.csrf.len() && bool::from(token.as_bytes().ct_eq(user.csrf.as_bytes())) {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, "요청을 확인할 수 없습니다. 페이지를 새로고침해 주세요."))
    }
}

fn may_edit(user: &SessionUser, owner: i64) -> BlogResult<()> {
    if user.is_admin || user.id == owner {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, "이 글을 관리할 권한이 없습니다."))
    }
}

fn valid_text(value: &str, max_chars: usize, max_bytes: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_bytes
        && value.chars().count() <= max_chars
        && !value.contains('\0')
}

fn check_post(title: &str, body: &str) -> BlogResult<()> {
    if valid_text(title, 200, 800) && valid_text(body, 20_000, 80_000) {
        Ok(())
    } else {
        Err(error(StatusCode::BAD_REQUEST, "제목은 1~200자, 내용은 1~20,000자로 입력해 주세요."))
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

#[derive(Deserialize)]
struct Pagination {
    page: Option<i64>,
    q: Option<String>,
}

async fn list(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(query): Query<Pagination>,
) -> BlogResult<Response> {
    let current = auth.session(&jar).await.map_err(IntoResponse::into_response)?;
    let page_number = query.page.unwrap_or(1);
    if !(1..=1_000_000).contains(&page_number) {
        return Err(error(StatusCode::BAD_REQUEST, "올바른 페이지 번호를 입력해 주세요."));
    }
    let search = query.q.as_deref().unwrap_or("").trim().to_string();
    if search.chars().count() > 100 || search.contains('\0') {
        return Err(error(StatusCode::BAD_REQUEST, "검색어는 100자 이내로 입력해 주세요."));
    }
    let pattern = like_pattern(&search);
    let q_param = if search.is_empty() {
        String::new()
    } else {
        format!("&q={}", url_encode(&search))
    };
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let rows = sqlx::query_as::<_, PostSummary>(
        "SELECT p.id, p.title, p.body, u.display_name AS author_name, to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at FROM cozysoft_posts p JOIN cozysoft_users u ON u.id = p.user_id WHERE ($3 = '' OR p.title ILIKE $4 OR p.body ILIKE $4 OR u.display_name ILIKE $4) ORDER BY p.id DESC LIMIT $1 OFFSET $2",
    )
    .bind(PAGE_SIZE + 1)
    .bind((page_number - 1) * PAGE_SIZE)
    .bind(&search)
    .bind(&pattern)
    .fetch_all(&auth.pool)
    .await
    .map_err(database)?;
    let mut body = String::from(
        "<div class=\"board-heading\"><div><span class=\"eyebrow\">BLOG</span><h1>블로그</h1><p>Rust를 배우며 정리한 글을 나눕니다. 글쓰기는 로그인 후 가능합니다.</p></div><div class=\"board-actions\">",
    );
    if current.is_some() {
        body.push_str("<a class=\"button\" href=\"/blog/new\">글쓰기</a>");
    } else {
        body.push_str("<span>글쓰기는 로그인 후 가능합니다.</span>");
    }
    body.push_str(&format!(
        "</div></div><form class=\"board-form software-search\" method=\"get\" action=\"/blog\"><input name=\"q\" value=\"{}\" maxlength=\"100\" placeholder=\"제목, 내용, 작성자 검색\"><button type=\"submit\">검색</button>{}</form><div class=\"question-list\">",
        escape(&search),
        if search.is_empty() { "" } else { "<a class=\"auth-button\" href=\"/blog\">초기화</a>" }
    ));
    if rows.is_empty() {
        body.push_str(if search.is_empty() {
            "<p>아직 작성된 글이 없습니다.</p>"
        } else {
            "<p>검색 결과가 없습니다.</p>"
        });
    }
    for post in rows.iter().take(PAGE_SIZE as usize) {
        body.push_str(&format!(
            "<article class=\"question-row\"><a href=\"/blog/{}\">{}</a><p class=\"blog-excerpt\">{}</p><div class=\"board-meta\">{} · {} UTC</div></article>",
            post.id,
            escape(&post.title),
            escape(&excerpt(&post.body)),
            escape(&post.author_name),
            escape(&post.created_at)
        ));
    }
    body.push_str("</div><div class=\"board-actions pagination\">");
    if page_number > 1 {
        body.push_str(&format!("<a class=\"auth-button\" href=\"/blog?page={}{q_param}\">이전</a>", page_number - 1));
    }
    body.push_str(&format!("<span>{page_number} 페이지</span>"));
    if rows.len() as i64 > PAGE_SIZE && page_number < 1_000_000 {
        body.push_str(&format!("<a class=\"auth-button\" href=\"/blog?page={}{q_param}\">다음</a>", page_number + 1));
    }
    body.push_str("</div>");
    Ok(page(&auth, &jar, "블로그 | CozySoft", body).await)
}

async fn find_post(auth: &Auth, id: i64) -> BlogResult<Post> {
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    sqlx::query_as::<_, Post>(
        "SELECT p.id, p.user_id, p.title, p.body, u.display_name AS author_name, to_char(p.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at, to_char(p.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS updated_at FROM cozysoft_posts p JOIN cozysoft_users u ON u.id = p.user_id WHERE p.id = $1",
    )
    .bind(id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "글을 찾을 수 없습니다."))
}

async fn detail(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> BlogResult<Response> {
    let current = auth.session(&jar).await.map_err(IntoResponse::into_response)?;
    let post = find_post(&auth, id).await?;
    let edited = if post.updated_at != post.created_at {
        format!(" · 수정 {} UTC", escape(&post.updated_at))
    } else {
        String::new()
    };
    let mut body = format!(
        "<a href=\"/blog\">← 블로그 목록</a><article class=\"board-card\"><h1>{}</h1><p class=\"board-meta\">{} · {} UTC{edited}</p><div class=\"board-content\">{}</div>",
        escape(&post.title),
        escape(&post.author_name),
        escape(&post.created_at),
        markdown(&post.body)
    );
    if let Some(user) = current
        .as_ref()
        .filter(|u| u.is_admin || u.id == post.user_id)
    {
        body.push_str(&format!(
            "<div class=\"board-actions\"><a class=\"auth-button\" href=\"/blog/{}/edit\">수정</a><form method=\"post\" action=\"/blog/{}/delete\" onsubmit=\"return confirm('글을 삭제하시겠습니까?')\">{}<button class=\"auth-button danger\" type=\"submit\">삭제</button></form></div>",
            post.id,
            post.id,
            hidden_csrf(user)
        ));
    }
    body.push_str("</article>");
    let comments = sqlx::query_as::<_, Comment>(
        "SELECT c.id, c.user_id, c.body, u.display_name AS author_name, to_char(c.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at FROM cozysoft_post_comments c JOIN cozysoft_users u ON u.id = c.user_id WHERE c.post_id = $1 ORDER BY c.id",
    )
    .bind(post.id)
    .fetch_all(&auth.pool)
    .await
    .map_err(database)?;
    body.push_str(&format!("<h2>댓글 {}</h2>", comments.len()));
    if comments.is_empty() {
        body.push_str("<p>아직 댓글이 없습니다.</p>");
    }
    for comment in comments {
        body.push_str(&format!(
            "<article class=\"board-card\"><p class=\"board-meta\">{} · {} UTC</p><div class=\"board-content\">{}</div>",
            escape(&comment.author_name),
            escape(&comment.created_at),
            comment_markdown(&comment.body)
        ));
        if let Some(user) = current
            .as_ref()
            .filter(|u| u.is_admin || u.id == comment.user_id)
        {
            body.push_str(&format!(
                "<div class=\"board-actions\"><a class=\"auth-button\" href=\"/blog/{id}/comments/{}/edit\">수정</a><form method=\"post\" action=\"/blog/{id}/comments/{}/delete\" onsubmit=\"return confirm('댓글을 삭제하시겠습니까?')\">{}<button class=\"auth-button danger\" type=\"submit\">삭제</button></form></div>",
                comment.id,
                comment.id,
                hidden_csrf(user)
            ));
        }
        body.push_str("</article>");
    }
    match current.as_ref() {
        Some(user) => body.push_str(&format!(
            "<section class=\"board-card\"><h2>댓글 작성</h2><form class=\"board-form\" method=\"post\" action=\"/blog/{}/comments\">{}<label for=\"comment\">댓글</label><textarea id=\"comment\" name=\"body\" required maxlength=\"5000\" data-image-upload=\"/software/images\"></textarea><button class=\"button\" type=\"submit\">댓글 등록</button></form></section>",
            post.id,
            hidden_csrf(user)
        )),
        None => body.push_str("<p>댓글은 <a href=\"/\">홈</a>에서 로그인한 후 작성할 수 있습니다.</p>"),
    }
    Ok(page(
        &auth,
        &jar,
        &format!("{} | CozySoft 블로그", post.title),
        body,
    )
    .await)
}

fn post_form(user: &SessionUser, heading: &str, action: &str, title: &str, text: &str) -> String {
    format!(
        "<a href=\"/blog\">← 블로그 목록</a><h1>{heading}</h1><form class=\"board-card board-form\" action=\"{action}\" method=\"post\">{}<label for=\"title\">제목</label><input id=\"title\" name=\"title\" required maxlength=\"200\" value=\"{}\"><label for=\"body\">내용 (마크다운, 이미지·파일 업로드와 외부 링크·이미지 주소 지원)</label><textarea id=\"body\" name=\"body\" required maxlength=\"20000\" data-image-upload=\"/software/images\" data-external-images>{}</textarea><button class=\"button\" type=\"submit\">저장</button></form>",
        hidden_csrf(user),
        escape(title),
        escape(text)
    )
}

async fn new_post(State(auth): State<Arc<Auth>>, jar: CookieJar) -> BlogResult<Response> {
    let user = user(&auth, &jar).await?;
    Ok(page(&auth, &jar, "글쓰기 | CozySoft 블로그", post_form(&user, "글쓰기", "/blog/new", "", "")).await)
}

#[derive(Deserialize)]
struct PostForm {
    csrf: String,
    title: String,
    body: String,
}

async fn create_post(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Form(form): Form<PostForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_post(&form.title, &form.body)?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO cozysoft_posts (user_id, title, body) VALUES ($1, $2, $3) RETURNING id",
    )
    .bind(user.id)
    .bind(form.title.trim())
    .bind(form.body.trim())
    .fetch_one(&auth.pool)
    .await
    .map_err(database)?;
    Ok(Redirect::to(&format!("/blog/{id}")))
}

async fn edit_post(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> BlogResult<Response> {
    let user = user(&auth, &jar).await?;
    let post = find_post(&auth, id).await?;
    may_edit(&user, post.user_id)?;
    Ok(page(
        &auth,
        &jar,
        "글 수정 | CozySoft 블로그",
        post_form(
            &user,
            "글 수정",
            &format!("/blog/{id}/edit"),
            &post.title,
            &post.body,
        ),
    )
    .await)
}

async fn update_post(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<PostForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_post(&form.title, &form.body)?;
    let post = find_post(&auth, id).await?;
    may_edit(&user, post.user_id)?;
    let result = sqlx::query(
        "UPDATE cozysoft_posts SET title = $1, body = $2, updated_at = now() WHERE id = $3 AND (user_id = $4 OR $5)",
    )
    .bind(form.title.trim())
    .bind(form.body.trim())
    .bind(id)
    .bind(user.id)
    .bind(user.is_admin)
    .execute(&auth.pool)
    .await
    .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "글을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/blog/{id}")))
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf: String,
}

async fn delete_post(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    let post = find_post(&auth, id).await?;
    may_edit(&user, post.user_id)?;
    let result = sqlx::query("DELETE FROM cozysoft_posts WHERE id = $1 AND (user_id = $2 OR $3)")
        .bind(id)
        .bind(user.id)
        .bind(user.is_admin)
        .execute(&auth.pool)
        .await
        .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "글을 찾을 수 없습니다."));
    }
    Ok(Redirect::to("/blog"))
}

// Comments may embed uploaded images only.
fn comment_markdown(text: &str) -> String {
    render_markdown(text, Some(crate::software::is_local_image))
}

fn check_comment(body: &str) -> BlogResult<()> {
    if valid_text(body, 5_000, 20_000) {
        Ok(())
    } else {
        Err(error(StatusCode::BAD_REQUEST, "댓글은 1~5,000자로 입력해 주세요."))
    }
}

#[derive(Deserialize)]
struct CommentForm {
    csrf: String,
    body: String,
}

async fn create_comment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<CommentForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_comment(&form.body)?;
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    let result = sqlx::query(
        "INSERT INTO cozysoft_post_comments (post_id, user_id, body) SELECT id, $2, $3 FROM cozysoft_posts WHERE id = $1",
    )
    .bind(id)
    .bind(user.id)
    .bind(form.body.trim())
    .execute(&auth.pool)
    .await
    .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "글을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/blog/{id}")))
}

async fn find_comment(auth: &Auth, post_id: i64, comment_id: i64) -> BlogResult<CommentEdit> {
    auth.initialize().await.map_err(IntoResponse::into_response)?;
    sqlx::query_as::<_, CommentEdit>(
        "SELECT user_id, body FROM cozysoft_post_comments WHERE id = $1 AND post_id = $2",
    )
    .bind(comment_id)
    .bind(post_id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "댓글을 찾을 수 없습니다."))
}

async fn edit_comment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, comment_id)): Path<(i64, i64)>,
) -> BlogResult<Response> {
    let user = user(&auth, &jar).await?;
    let comment = find_comment(&auth, id, comment_id).await?;
    may_edit(&user, comment.user_id)?;
    let body = format!(
        "<a href=\"/blog/{id}\">← 글로 돌아가기</a><h1>댓글 수정</h1><form class=\"board-card board-form\" method=\"post\" action=\"/blog/{id}/comments/{comment_id}/edit\">{}<label for=\"body\">댓글</label><textarea id=\"body\" name=\"body\" required maxlength=\"5000\" data-image-upload=\"/software/images\">{}</textarea><button class=\"button\" type=\"submit\">저장</button></form>",
        hidden_csrf(&user),
        escape(&comment.body)
    );
    Ok(page(&auth, &jar, "댓글 수정 | CozySoft 블로그", body).await)
}

async fn update_comment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, comment_id)): Path<(i64, i64)>,
    Form(form): Form<CommentForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_comment(&form.body)?;
    let comment = find_comment(&auth, id, comment_id).await?;
    may_edit(&user, comment.user_id)?;
    sqlx::query("UPDATE cozysoft_post_comments SET body = $1 WHERE id = $2 AND post_id = $3")
        .bind(form.body.trim())
        .bind(comment_id)
        .bind(id)
        .execute(&auth.pool)
        .await
        .map_err(database)?;
    Ok(Redirect::to(&format!("/blog/{id}")))
}

async fn delete_comment(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, comment_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> BlogResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    let comment = find_comment(&auth, id, comment_id).await?;
    may_edit(&user, comment.user_id)?;
    sqlx::query("DELETE FROM cozysoft_post_comments WHERE id = $1 AND post_id = $2")
        .bind(comment_id)
        .bind(id)
        .execute(&auth.pool)
        .await
        .map_err(database)?;
    Ok(Redirect::to(&format!("/blog/{id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn external_images_must_be_plain_https() {
        assert!(is_external_image("https://example.com/a.png"));
        assert!(!is_external_image("http://example.com/a.png"));
        assert!(!is_external_image("javascript:alert(1)"));
        assert!(!is_external_image("https://x.com/a b.png"));
        assert!(!is_external_image("https://"));
    }

    #[test]
    fn markdown_allows_external_links_and_images_but_not_html() {
        let html = markdown("[site](https://example.com) ![p](https://example.com/p.png)\n\n<script>alert(1)</script>");
        assert!(html.contains("<a href=\"https://example.com\">"));
        assert!(html.contains("<img src=\"https://example.com/p.png\""));
        assert!(!html.contains("<script>"));
        assert!(!markdown("![p](http://example.com/p.png)").contains("<img"));
    }

    #[test]
    fn comments_drop_external_images() {
        assert!(!comment_markdown("![p](https://example.com/p.png)").contains("<img"));
        assert!(check_comment("  ").is_err());
    }

    #[test]
    fn search_helpers_escape() {
        assert_eq!(like_pattern("50%_a\\"), "%50\\%\\_a\\\\%");
        assert_eq!(url_encode("a b&러"), "a%20b%26%EB%9F%AC");
    }

    #[test]
    fn excerpt_is_plain_and_short() {
        assert_eq!(excerpt("# 제목\n\n**굵게** `code` 본문"), "제목 굵게 code 본문");
        assert!(excerpt(&"가".repeat(500)).chars().count() <= 161);
    }
}
