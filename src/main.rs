use axum::{
    Router,
    extract::State,
    http::header,
    middleware,
    response::{Html, IntoResponse, Response},
    routing::get,
};
use axum_extra::extract::CookieJar;
use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, html};
use std::sync::Arc;

mod auth;
mod board;
mod stats;

const README: &str = include_str!("../README.md");
const HOME_END: &str = "<!-- site:end -->";

fn app(auth: Arc<auth::Auth>) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/style.css", get(stylesheet))
        .route("/editor.js", get(editor_script))
        .route("/assets/cozysoft-logo.svg", get(logo))
        .merge(auth::routes())
        .merge(board::routes())
        .merge(stats::routes())
        .layer(middleware::from_fn_with_state(auth.clone(), stats::track))
        .with_state(auth)
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    fn setting(name: &str, default: &str) -> Result<String, std::env::VarError> {
        match std::env::var(name) {
            Ok(value) => Ok(value),
            Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
            Err(error) => Err(error),
        }
    }

    if let Err(error) = dotenvy::from_filename(".env")
        && !matches!(&error, dotenvy::Error::Io(error) if error.kind() == std::io::ErrorKind::NotFound)
    {
        return Err(error.into());
    }

    let host = setting("BIND_ADDRESS", "127.0.0.1")?;
    let port = setting("PORT", "3000")?.parse::<u16>()?;
    let auth = Arc::new(auth::Auth::from_env()?);
    let listener = tokio::net::TcpListener::bind((host.as_str(), port)).await?;
    println!("CozySoft: http://{}", listener.local_addr()?);
    axum::serve(
        listener,
        app(auth).into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await?;
    Ok(())
}

fn sections(markdown: &str) -> Vec<&str> {
    let mut starts: Vec<usize> = Parser::new_ext(markdown, Options::empty())
        .into_offset_iter()
        .filter_map(|(event, range)| match event {
            Event::Start(Tag::Heading {
                level: HeadingLevel::H2,
                ..
            }) => Some(range.start),
            _ => None,
        })
        .collect();
    starts.push(markdown.len());
    starts
        .windows(2)
        .map(|pair| &markdown[pair[0]..pair[1]])
        .collect()
}

async fn home(State(auth): State<Arc<auth::Auth>>, jar: CookieJar) -> Response {
    let auth_header = auth.header(&jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(render_home(&auth_header)),
    )
        .into_response()
}

fn render_home(auth_header: &str) -> String {
    let (summary, _) = README
        .split_once(HOME_END)
        .expect("README must contain the site:end marker");
    let sections = sections(summary);
    let mut cards = String::new();
    for (index, section) in sections.iter().enumerate() {
        let mut content = String::new();
        html::push_html(&mut content, Parser::new_ext(section, Options::empty()));
        cards.push_str(&format!(
            "<article class=\"site-card\"><div class=\"card-top\"><span>LEARNING NOTE / {:02}</span><span aria-hidden=\"true\">↗</span></div>{content}</article>",
            index + 1
        ));
    }

    let content = format!(
        r##"<main>
    <section class="hero">
      <div class="hero-copy">
        <span class="eyebrow"><span class="dot"></span> RUST STUDY GUIDE</span>
        <h1>Rust를 배우는<br><em>세 가지 길.</em></h1>
        <p>입문 튜토리얼부터 자료구조·알고리즘, 디자인 패턴까지. 개념과 예제를 살펴보며 한 걸음씩 배워보세요.</p>
        <a class="button" href="#sites">학습 사이트 둘러보기 <span aria-hidden="true">↓</span></a>
      </div>
      <div class="hero-art" aria-hidden="true">
        <div class="art-label"><span>THE BUILDING BLOCKS</span><span>01 — {count:02}</span></div>
        <div class="art-code"><div class="art-dots"><i></i><i></i><i></i></div><p><span>let</span> learning = [</p><p class="indent">"Rust 입문 튜토리얼",</p><p class="indent">"자료구조와 알고리즘",</p><p class="indent">"Rust 디자인 패턴",</p><p>];</p></div>
        <div class="art-footer"><span>LEARN BY BUILDING</span><strong>RUST / STUDY</strong></div>
      </div>
    </section>
    <section class="sites" id="sites">
      <div class="section-heading"><div><span class="eyebrow muted">EXPLORE THE NOTES</span><h2>어떤 주제를 배워볼까요?</h2><p>사이트 이름을 눌러 학습을 시작하세요.</p></div><span class="count">{count:02}개의 학습 사이트</span></div>
      <div class="cards">{cards}</div>
    </section>
    <section class="note"><span aria-hidden="true">✳</span><div><strong>한 줄씩, 차근차근.</strong><p>관심 있는 주제부터 읽고 예제를 직접 실행해 보세요.</p></div></section>
  </main>"##,
        count = sections.len(),
    );
    render_layout("CozySoft | Rust 학습 노트", auth_header, &content)
}

fn render_layout(title: &str, auth_header: &str, content: &str) -> String {
    format!(
        r##"<!doctype html>
<html lang="ko">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="description" content="Rust 자료구조와 디자인 패턴을 배우는 CozySoft 학습 사이트 모음">
  <title>{title}</title>
  <link rel="stylesheet" href="/style.css">
</head>
<body>
  <header class="header">
    <div class="header-inner">
      <a class="brand" href="/" aria-label="CozySoft 홈"><img class="brand-logo" src="/assets/cozysoft-logo.svg" alt="" width="549" height="160"><span class="brand-light">/ RUST NOTES</span></a>
      <nav aria-label="주 메뉴"><a href="/#sites">학습 사이트</a> <a href="/popular">인기 페이지</a> <a href="/questions">Q&amp;A</a></nav>
      <div class="auth-controls" aria-label="로그인">{auth_header}</div>
    </div>
  </header>
  {content}
  <footer><span>COZYSOFT / RUST NOTES</span><span>BUILT FOR CURIOUS MINDS · RUST</span></footer>
</body>
</html>"##,
    )
}

async fn stylesheet() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
        include_str!("style.css"),
    )
}

async fn editor_script() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        include_str!("editor.js"),
    )
}

async fn logo() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "image/svg+xml; charset=utf-8")],
        include_str!("../assets/cozysoft-logo.svg"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::response::IntoResponse;

    #[tokio::test]
    async fn home_renders_readme_summaries_and_domain_links() {
        let body = render_home("");
        assert!(body.contains("href=\"http://algo.cozysoft.kr\""));
        assert!(body.contains("href=\"http://patterns.cozysoft.kr\""));
        assert!(body.contains("레드-블랙 트리"));
        assert!(body.contains("Builder"));
        assert!(body.contains("href=\"http://rust.cozysoft.kr\""));
        assert_eq!(body.matches("class=\"site-card\"").count(), 3);
        assert!(!body.contains("cargo run"));
    }

    #[test]
    fn sections_ignore_headings_inside_code_blocks() {
        let markdown = "# 제목\n\n## 첫째\n\n```text\n## 코드\n```\n\n## 둘째\n내용";
        let sections = sections(markdown);
        assert_eq!(sections.len(), 2);
        assert!(sections[0].contains("## 코드"));
        assert!(sections[1].starts_with("## 둘째"));
    }

    #[tokio::test]
    async fn stylesheet_has_css_content_type() {
        let response = stylesheet().await.into_response();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/css; charset=utf-8"
        );
    }

    #[tokio::test]
    async fn home_displays_the_bundled_logo() {
        let body = render_home("");
        assert!(body.contains("src=\"/assets/cozysoft-logo.svg\""));
        let response = logo().await.into_response();
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "image/svg+xml; charset=utf-8"
        );
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), include_bytes!("../assets/cozysoft-logo.svg"));
    }
}
