use std::sync::Arc;

use axum::{
    Form, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use axum_extra::extract::CookieJar;
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::auth::{Auth, SessionUser, escape, internal};

type BoardResult<T> = Result<T, Response>;

#[derive(sqlx::FromRow)]
struct QuestionSummary {
    id: i64,
    title: String,
    author_name: String,
    created_at: String,
    answer_count: i64,
    is_private: bool,
}

#[derive(sqlx::FromRow)]
struct Question {
    id: i64,
    user_id: i64,
    title: String,
    body: String,
    author_name: String,
    created_at: String,
    is_private: bool,
}

#[derive(sqlx::FromRow)]
struct Answer {
    id: i64,
    body: String,
    author_name: String,
    created_at: String,
}

pub fn routes() -> Router<Arc<Auth>> {
    Router::new()
        .route("/questions", get(list))
        .route("/questions/mine", get(mine))
        .route("/questions/new", get(new_question).post(create_question))
        .route("/questions/{id}", get(detail))
        .route(
            "/questions/{id}/edit",
            get(edit_question).post(update_question),
        )
        .route("/questions/{id}/delete", post(delete_question))
        .route("/questions/{id}/answers", post(create_answer))
        .route(
            "/questions/{id}/answers/{answer_id}/edit",
            get(edit_answer).post(update_answer),
        )
        .route(
            "/questions/{id}/answers/{answer_id}/delete",
            post(delete_answer),
        )
        .layer(DefaultBodyLimit::max(192 * 1024))
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, [(header::CACHE_CONTROL, "no-store")], Html(format!(
        "<!doctype html><html lang=\"ko\"><meta charset=\"utf-8\"><title>Q&amp;A 오류</title><p>{}</p><a href=\"/questions\">질문 목록으로</a></html>",
        escape(message)
    ))).into_response()
}

fn database(error: sqlx::Error) -> Response {
    internal("Q&A database error", error).into_response()
}

async fn user(auth: &Auth, jar: &CookieJar) -> BoardResult<SessionUser> {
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

fn admin(user: &SessionUser) -> BoardResult<()> {
    if user.is_admin {
        Ok(())
    } else {
        Err(error(StatusCode::FORBIDDEN, "관리자만 사용할 수 있습니다."))
    }
}

fn csrf(user: &SessionUser, token: &str) -> BoardResult<()> {
    if token.len() == user.csrf.len() && bool::from(token.as_bytes().ct_eq(user.csrf.as_bytes())) {
        Ok(())
    } else {
        Err(error(
            StatusCode::FORBIDDEN,
            "요청을 확인할 수 없습니다. 페이지를 새로고침해 주세요.",
        ))
    }
}

fn valid_text(value: &str, max_chars: usize, max_bytes: usize) -> bool {
    !value.trim().is_empty()
        && value.len() <= max_bytes
        && value.chars().count() <= max_chars
        && !value.contains('\0')
}

fn check_question(title: &str, body: &str) -> BoardResult<()> {
    if valid_text(title, 200, 800) && valid_text(body, 10_000, 40_000) {
        Ok(())
    } else {
        Err(error(
            StatusCode::BAD_REQUEST,
            "제목은 1~200자, 내용은 1~10,000자로 입력해 주세요.",
        ))
    }
}

fn check_answer(body: &str) -> BoardResult<()> {
    if valid_text(body, 10_000, 40_000) {
        Ok(())
    } else {
        Err(error(
            StatusCode::BAD_REQUEST,
            "답변은 1~10,000자로 입력해 주세요.",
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

// User content is untrusted: raw HTML is shown as text, only images uploaded
// through /software/images are kept, and only http(s)/mailto links keep their destination.
pub(crate) fn markdown(text: &str) -> String {
    render_markdown(text, Some(crate::software::is_local_image))
}

// `image_ok` decides which image URLs may be kept; None drops every image.
pub(crate) fn render_markdown(text: &str, image_ok: Option<fn(&str) -> bool>) -> String {
    let mut kept_images: Vec<bool> = Vec::new();
    let events = Parser::new_ext(text, Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES)
        .filter_map(|event| match event {
            Event::Html(raw) | Event::InlineHtml(raw) => Some(Event::Text(raw)),
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let keep = image_ok.is_some_and(|ok| ok(&dest_url));
                kept_images.push(keep);
                keep.then_some(Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    title,
                    id,
                }))
            }
            Event::End(TagEnd::Image) => kept_images
                .pop()
                .unwrap_or(false)
                .then_some(Event::End(TagEnd::Image)),
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let lower = dest_url.trim().to_ascii_lowercase();
                if image_ok.is_some() && crate::software::is_local_attachment(&dest_url) {
                    return Some(Event::Html(
                        format!("<a class=\"attachment\" href=\"{}\">", escape(&dest_url)).into(),
                    ));
                }
                let safe = ["http://", "https://", "mailto:"]
                    .iter()
                    .any(|scheme| lower.starts_with(scheme));
                Some(Event::Start(Tag::Link {
                    link_type,
                    dest_url: if safe { dest_url } else { "#".into() },
                    title,
                    id,
                }))
            }
            other => Some(other),
        });
    let mut out = String::new();
    html::push_html(&mut out, events);
    out
}

pub(crate) fn hidden_csrf(user: &SessionUser) -> String {
    format!(
        "<input type=\"hidden\" name=\"csrf\" value=\"{}\">",
        escape(&user.csrf)
    )
}

#[derive(Deserialize)]
struct Pagination {
    page: Option<i64>,
}

async fn list(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(query): Query<Pagination>,
) -> BoardResult<Response> {
    list_page(&auth, &jar, query, false).await
}

async fn mine(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Query(query): Query<Pagination>,
) -> BoardResult<Response> {
    list_page(&auth, &jar, query, true).await
}

async fn list_page(
    auth: &Auth,
    jar: &CookieJar,
    query: Pagination,
    only_mine: bool,
) -> BoardResult<Response> {
    let current = auth
        .session(jar)
        .await
        .map_err(IntoResponse::into_response)?;
    if only_mine && current.is_none() {
        return Err(error(
            StatusCode::UNAUTHORIZED,
            "로그인이 필요합니다. 홈에서 로그인해 주세요.",
        ));
    }
    let page_number = query.page.unwrap_or(1);
    if !(1..=1_000_000).contains(&page_number) {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "올바른 페이지 번호를 입력해 주세요.",
        ));
    }
    auth.initialize()
        .await
        .map_err(IntoResponse::into_response)?;
    // Private questions are listed only to their author and to admins.
    let rows = sqlx::query_as::<_, QuestionSummary>(
        "SELECT q.id, q.title, u.display_name AS author_name, to_char(q.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at, (SELECT count(*) FROM cozysoft_answers a WHERE a.question_id = q.id) AS answer_count, q.is_private FROM cozysoft_questions q JOIN cozysoft_users u ON u.id = q.user_id WHERE ($1::bigint IS NULL OR q.user_id = $1) AND (NOT q.is_private OR $3 OR q.user_id = $4) ORDER BY q.id DESC LIMIT 51 OFFSET $2"
    ).bind(if only_mine { current.as_ref().map(|u| u.id) } else { None })
        .bind((page_number - 1) * 50)
        .bind(current.as_ref().is_some_and(|u| u.is_admin))
        .bind(current.as_ref().map_or(-1, |u| u.id))
        .fetch_all(&auth.pool).await.map_err(database)?;
    let title = if only_mine {
        "내 질문"
    } else {
        "Q&A 게시판"
    };
    let mut body = format!(
        "<div class=\"board-heading\"><div><span class=\"eyebrow\">PUBLIC Q&amp;A</span><h1>{title}</h1><p>질문은 기본 공개이며, 🔒 비공개 질문은 작성자와 관리자만 볼 수 있습니다. 개인정보를 작성하지 마세요.</p></div><div class=\"board-actions\"><a class=\"auth-button\" href=\"/questions\">전체 질문</a>"
    );
    if current.is_some() {
        body.push_str("<a class=\"auth-button\" href=\"/questions/mine\">내 질문</a><a class=\"button\" href=\"/questions/new\">질문 작성</a>");
    } else {
        body.push_str("<span>질문 작성은 로그인 후 가능합니다.</span>");
    }
    body.push_str("</div></div><div class=\"question-list\">");
    if rows.is_empty() {
        body.push_str("<p>표시할 질문이 없습니다.</p>");
    }
    for question in rows.iter().take(50) {
        let badge = if question.is_private { "<span class=\"badge-private\">🔒 비공개</span> " } else { "" };
        body.push_str(&format!("<article class=\"question-row\">{badge}<a href=\"/questions/{}\">{}</a><div class=\"board-meta\">{} · {} UTC · 답변 {}</div></article>", question.id, escape(&question.title), escape(&question.author_name), escape(&question.created_at), question.answer_count));
    }
    body.push_str("</div><div class=\"board-actions pagination\">");
    let path = if only_mine {
        "/questions/mine"
    } else {
        "/questions"
    };
    if page_number > 1 {
        body.push_str(&format!(
            "<a class=\"auth-button\" href=\"{path}?page={}\">이전</a>",
            page_number - 1
        ));
    }
    body.push_str(&format!("<span>{page_number} 페이지</span>"));
    if rows.len() > 50 && page_number < 1_000_000 {
        body.push_str(&format!(
            "<a class=\"auth-button\" href=\"{path}?page={}\">다음</a>",
            page_number + 1
        ));
    }
    body.push_str("</div>");
    Ok(page(auth, jar, title, body).await)
}

async fn find_question(auth: &Auth, id: i64) -> BoardResult<Question> {
    auth.initialize()
        .await
        .map_err(IntoResponse::into_response)?;
    sqlx::query_as::<_, Question>("SELECT q.id, q.user_id, q.title, q.body, u.display_name AS author_name, to_char(q.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at, q.is_private FROM cozysoft_questions q JOIN cozysoft_users u ON u.id = q.user_id WHERE q.id = $1")
        .bind(id).fetch_optional(&auth.pool).await.map_err(database)?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "질문을 찾을 수 없습니다."))
}

fn may_edit(user: &SessionUser, owner: i64) -> BoardResult<()> {
    if user.is_admin || user.id == owner {
        Ok(())
    } else {
        Err(error(
            StatusCode::FORBIDDEN,
            "이 질문을 관리할 권한이 없습니다.",
        ))
    }
}

async fn detail(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> BoardResult<Response> {
    let current = auth
        .session(&jar)
        .await
        .map_err(IntoResponse::into_response)?;
    let question = find_question(&auth, id).await?;
    // Same response as a missing question so private ids are not revealed.
    if question.is_private && !current.as_ref().is_some_and(|u| u.is_admin || u.id == question.user_id) {
        return Err(error(StatusCode::NOT_FOUND, "질문을 찾을 수 없습니다."));
    }
    let answers = sqlx::query_as::<_, Answer>("SELECT a.id, a.body, u.display_name AS author_name, to_char(a.created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS created_at FROM cozysoft_answers a JOIN cozysoft_users u ON u.id = a.user_id WHERE a.question_id = $1 ORDER BY a.id")
        .bind(question.id).fetch_all(&auth.pool).await.map_err(database)?;
    let notice = if question.is_private {
        "<span class=\"badge-private\">🔒 비공개</span> 작성자와 관리자만 볼 수 있는 게시글입니다."
    } else {
        "공개 게시글입니다. 누구나 질문과 답변을 볼 수 있습니다."
    };
    let admin_email = if current.as_ref().is_some_and(|u| u.is_admin) {
        sqlx::query_scalar::<_, Option<String>>("SELECT email FROM cozysoft_users WHERE id = $1")
            .bind(question.user_id).fetch_optional(&auth.pool).await.map_err(database)?
            .flatten()
            .map(|email| format!(" · <span class=\"admin-email\">{}</span>", escape(&email)))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let mut body = format!(
        "<a href=\"/questions\">← 질문 목록</a><p class=\"board-notice\">{notice}</p><article class=\"board-card\"><h1>{}</h1><p class=\"board-meta\">{}{admin_email} · {} UTC</p><div class=\"board-content\">{}</div>",
        escape(&question.title),
        escape(&question.author_name),
        escape(&question.created_at),
        markdown(&question.body)
    );
    if let Some(user) = current.as_ref().filter(|u| u.is_admin || u.id == question.user_id) {
        body.push_str(&format!("<div class=\"board-actions\"><a class=\"auth-button\" href=\"/questions/{}/edit\">질문 수정</a><form method=\"post\" action=\"/questions/{}/delete\" onsubmit=\"return confirm('질문과 모든 답변을 삭제하시겠습니까?')\">{}<button class=\"auth-button danger\" type=\"submit\">질문 삭제</button></form></div>", question.id, question.id, hidden_csrf(user)));
    }
    body.push_str(&format!("</article><h2>답변 {}</h2>", answers.len()));
    if answers.is_empty() {
        body.push_str("<p>아직 답변이 없습니다.</p>");
    }
    for answer in answers {
        body.push_str(&format!("<article class=\"board-card\"><p class=\"board-meta\">관리자 {} · {} UTC</p><div class=\"board-content\">{}</div>", escape(&answer.author_name), escape(&answer.created_at), markdown(&answer.body)));
        if let Some(user) = current.as_ref().filter(|u| u.is_admin) {
            body.push_str(&format!("<div class=\"board-actions\"><a class=\"auth-button\" href=\"/questions/{}/answers/{}/edit\">답변 수정</a><form method=\"post\" action=\"/questions/{}/answers/{}/delete\" onsubmit=\"return confirm('답변을 삭제하시겠습니까?')\">{}<button class=\"auth-button danger\" type=\"submit\">답변 삭제</button></form></div>", question.id, answer.id, question.id, answer.id, hidden_csrf(user)));
        }
        body.push_str("</article>");
    }
    if let Some(user) = current.as_ref().filter(|u| u.is_admin) {
        body.push_str(&format!("<section class=\"board-card\"><h2>답변 작성</h2><form class=\"board-form\" method=\"post\" action=\"/questions/{}/answers\">{}<label for=\"answer\">답변</label><textarea id=\"answer\" name=\"body\" required maxlength=\"10000\" data-image-upload=\"/software/images\"></textarea><button class=\"button\" type=\"submit\">답변 등록</button></form></section>", question.id, hidden_csrf(user)));
    }
    Ok(page(&auth, &jar, "질문 상세 | CozySoft", body).await)
}

fn question_form(
    user: &SessionUser,
    action: &str,
    title: &str,
    body: &str,
    heading: &str,
    private: bool,
) -> String {
    let public_checked = if private { "" } else { " checked" };
    let private_checked = if private { " checked" } else { "" };
    format!(
        "<a href=\"/questions\">← 질문 목록</a><h1>{heading}</h1><p class=\"board-notice\">기본은 공개이며 누구나 볼 수 있습니다. 비공개로 설정하면 작성자와 관리자만 볼 수 있습니다. 개인정보는 작성하지 마세요.</p><form class=\"board-card board-form\" action=\"{action}\" method=\"post\">{}<label for=\"title\">제목</label><input id=\"title\" name=\"title\" required maxlength=\"200\" value=\"{}\"><label for=\"body\">내용 (마크다운 지원)</label><textarea id=\"body\" name=\"body\" required maxlength=\"10000\" data-image-upload=\"/software/images\">{}</textarea><fieldset><legend>공개 범위</legend><label class=\"check-row\"><input type=\"radio\" name=\"is_private\" value=\"0\"{public_checked} required> 공개 (누구나 볼 수 있음)</label><label class=\"check-row\"><input type=\"radio\" name=\"is_private\" value=\"1\"{private_checked} required> 🔒 비공개 (작성자와 관리자만 볼 수 있음)</label></fieldset><button class=\"button\" type=\"submit\">저장</button></form>",
        hidden_csrf(user),
        escape(title),
        escape(body)
    )
}

async fn new_question(State(auth): State<Arc<Auth>>, jar: CookieJar) -> BoardResult<Response> {
    let user = user(&auth, &jar).await?;
    Ok(page(
        &auth,
        &jar,
        "질문 작성 | CozySoft",
        question_form(&user, "/questions/new", "", "", "질문 작성", false),
    )
    .await)
}

#[derive(Deserialize)]
struct QuestionForm {
    csrf: String,
    title: String,
    body: String,
    is_private: Option<String>,
}

impl QuestionForm {
    fn private(&self) -> BoardResult<bool> {
        match self.is_private.as_deref() {
            None | Some("0") => Ok(false),
            Some("1") => Ok(true),
            Some(_) => Err(error(
                StatusCode::BAD_REQUEST,
                "공개 또는 비공개를 선택해 주세요.",
            )),
        }
    }
}

async fn create_question(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Form(form): Form<QuestionForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_question(&form.title, &form.body)?;
    let private = form.private()?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO cozysoft_questions (user_id, title, body, is_private) VALUES ($1, $2, $3, $4) RETURNING id",
    )
    .bind(user.id)
    .bind(form.title.trim())
    .bind(form.body.trim())
    .bind(private)
    .fetch_one(&auth.pool)
    .await
    .map_err(database)?;
    Ok(Redirect::to(&format!("/questions/{id}")))
}

async fn edit_question(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
) -> BoardResult<Response> {
    let user = user(&auth, &jar).await?;
    let question = find_question(&auth, id).await?;
    may_edit(&user, question.user_id)?;
    Ok(page(
        &auth,
        &jar,
        "질문 수정 | CozySoft",
        question_form(
            &user,
            &format!("/questions/{id}/edit"),
            &question.title,
            &question.body,
            "질문 수정",
            question.is_private,
        ),
    )
    .await)
}

async fn update_question(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<QuestionForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    check_question(&form.title, &form.body)?;
    let private = form.private()?;
    let question = find_question(&auth, id).await?;
    may_edit(&user, question.user_id)?;
    let result = sqlx::query("UPDATE cozysoft_questions SET title = $1, body = $2, is_private = $6 WHERE id = $3 AND (user_id = $4 OR $5)")
        .bind(form.title.trim()).bind(form.body.trim()).bind(id).bind(user.id).bind(user.is_admin).bind(private)
        .execute(&auth.pool).await.map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "질문을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/questions/{id}")))
}

#[derive(Deserialize)]
struct CsrfForm {
    csrf: String,
}

async fn delete_question(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<CsrfForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    csrf(&user, &form.csrf)?;
    let question = find_question(&auth, id).await?;
    may_edit(&user, question.user_id)?;
    let result =
        sqlx::query("DELETE FROM cozysoft_questions WHERE id = $1 AND (user_id = $2 OR $3)")
            .bind(id)
            .bind(user.id)
            .bind(user.is_admin)
            .execute(&auth.pool)
            .await
            .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "질문을 찾을 수 없습니다."));
    }
    Ok(Redirect::to("/questions"))
}

#[derive(Deserialize)]
struct AnswerForm {
    csrf: String,
    body: String,
}

async fn create_answer(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path(id): Path<i64>,
    Form(form): Form<AnswerForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    admin(&user)?;
    csrf(&user, &form.csrf)?;
    check_answer(&form.body)?;
    let result = sqlx::query("INSERT INTO cozysoft_answers (question_id, user_id, body) SELECT id, $2, $3 FROM cozysoft_questions WHERE id = $1")
        .bind(id).bind(user.id).bind(form.body.trim()).execute(&auth.pool).await.map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "질문을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/questions/{id}")))
}

async fn find_answer(auth: &Auth, id: i64, answer_id: i64) -> BoardResult<String> {
    let row = sqlx::query_scalar::<_, String>(
        "SELECT body FROM cozysoft_answers WHERE question_id = $1 AND id = $2",
    )
    .bind(id)
    .bind(answer_id)
    .fetch_optional(&auth.pool)
    .await
    .map_err(database)?;
    row.ok_or_else(|| error(StatusCode::NOT_FOUND, "답변을 찾을 수 없습니다."))
}

async fn edit_answer(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, answer_id)): Path<(i64, i64)>,
) -> BoardResult<Response> {
    let user = user(&auth, &jar).await?;
    admin(&user)?;
    let text = find_answer(&auth, id, answer_id).await?;
    let body = format!(
        "<a href=\"/questions/{id}\">← 질문으로</a><h1>답변 수정</h1><form class=\"board-card board-form\" method=\"post\" action=\"/questions/{id}/answers/{answer_id}/edit\">{}<label for=\"body\">답변</label><textarea id=\"body\" name=\"body\" required maxlength=\"10000\" data-image-upload=\"/software/images\">{}</textarea><button class=\"button\" type=\"submit\">저장</button></form>",
        hidden_csrf(&user),
        escape(&text)
    );
    Ok(page(&auth, &jar, "답변 수정 | CozySoft", body).await)
}

async fn update_answer(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, answer_id)): Path<(i64, i64)>,
    Form(form): Form<AnswerForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    admin(&user)?;
    csrf(&user, &form.csrf)?;
    check_answer(&form.body)?;
    let result =
        sqlx::query("UPDATE cozysoft_answers SET body = $1 WHERE question_id = $2 AND id = $3")
            .bind(form.body.trim())
            .bind(id)
            .bind(answer_id)
            .execute(&auth.pool)
            .await
            .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "답변을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/questions/{id}")))
}

async fn delete_answer(
    State(auth): State<Arc<Auth>>,
    jar: CookieJar,
    Path((id, answer_id)): Path<(i64, i64)>,
    Form(form): Form<CsrfForm>,
) -> BoardResult<Redirect> {
    let user = user(&auth, &jar).await?;
    admin(&user)?;
    csrf(&user, &form.csrf)?;
    let result = sqlx::query("DELETE FROM cozysoft_answers WHERE question_id = $1 AND id = $2")
        .bind(id)
        .bind(answer_id)
        .execute(&auth.pool)
        .await
        .map_err(database)?;
    if result.rows_affected() != 1 {
        return Err(error(StatusCode::NOT_FOUND, "답변을 찾을 수 없습니다."));
    }
    Ok(Redirect::to(&format!("/questions/{id}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn question_visibility_parses_public_private_and_legacy_forms() {
        let mut form = QuestionForm {
            csrf: String::new(),
            title: "title".into(),
            body: "body".into(),
            is_private: None,
        };
        assert!(!form.private().unwrap());
        form.is_private = Some("0".into());
        assert!(!form.private().unwrap());
        form.is_private = Some("1".into());
        assert!(form.private().unwrap());
        form.is_private = Some("invalid".into());
        assert_eq!(form.private().unwrap_err().status(), StatusCode::BAD_REQUEST);
    }

    #[test]
    fn question_form_selects_the_saved_visibility() {
        let user = SessionUser {
            id: 1,
            name: "author".into(),
            csrf: "token".into(),
            is_admin: false,
        };
        for private in [false, true] {
            let html = question_form(&user, "/questions/new", "", "", "질문 작성", private);
            let selected = if private { "1" } else { "0" };
            let unselected = if private { "0" } else { "1" };
            assert!(html.contains(&format!("value=\"{selected}\" checked required")));
            assert!(html.contains(&format!("value=\"{unselected}\" required")));
            assert!(html.contains("<legend>공개 범위</legend>"));
            assert!(!html.contains("type=\"checkbox\""));
        }
    }

    #[test]
    fn markdown_renders_but_neutralizes_untrusted_html() {
        let out = markdown("**bold** `code`\n\n<script>alert(1)</script>\n\n[x](javascript:alert(1)) [ok](https://a.com)\n\n![i](http://a/x.png)");
        assert!(out.contains("<strong>bold</strong>"));
        assert!(out.contains("<code>code</code>"));
        assert!(!out.contains("<script>"));
        assert!(!out.contains("javascript:"));
        assert!(!out.contains("<img"));
        assert!(out.contains("href=\"https://a.com\""));
        let local = markdown(&format!("![s](/software/images/{}.png)", "c".repeat(32)));
        assert!(local.contains("<img src=\"/software/images/"));
    }

    #[test]
    fn text_validation_enforces_limits_and_rejects_empty_or_nul() {
        assert!(check_question(&"가".repeat(200), &"😀".repeat(10_000)).is_ok());
        assert!(check_question(&"가".repeat(201), "text").is_err());
        assert!(check_answer(&"😀".repeat(10_001)).is_err());
        assert!(check_answer(" \n ").is_err());
        assert!(check_answer("text\0text").is_err());
    }
}
