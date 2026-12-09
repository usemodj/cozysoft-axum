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
mod blog;
mod board;
mod software;
mod stats;

const README: &str = include_str!("../README.md");
const HOME_END: &str = "<!-- site:end -->";

fn app(auth: Arc<auth::Auth>) -> Router {
    Router::new()
        .route("/", get(home))
        .route("/privacy", get(privacy))
        .route("/terms", get(terms))
        .route("/style.css", get(stylesheet))
        .route("/editor.js", get(editor_script))
        .route("/assets/cozysoft-logo.svg", get(logo))
        .merge(auth::routes())
        .merge(board::routes())
        .merge(blog::routes())
        .merge(software::routes())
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

const PRIVACY_BODY: &str = r##"<main class="doc-page">
    <article class="prose">
      <span class="eyebrow muted">PRIVACY POLICY</span>
      <h1>개인정보처리방침</h1>
      <p class="updated">시행일: 2026년 12월 6일</p>
      <p>CozySoft(이하 "사이트")는 Rust 학습 노트를 제공하는 개인 운영 사이트입니다. 이 방침은 사이트와 하위 학습 사이트(<code>rust.cozysoft.kr</code>, <code>algo.cozysoft.kr</code>, <code>patterns.cozysoft.kr</code>)에서 어떤 정보를 어떤 목적으로 처리하는지 설명합니다. 학습 문서는 로그인 없이 읽을 수 있습니다.</p>

      <h2>1. 수집하는 정보와 목적</h2>
      <table>
        <thead><tr><th>구분</th><th>항목</th><th>목적</th></tr></thead>
        <tbody>
          <tr><td>소셜 로그인(선택)</td><td>로그인 제공자(Google 또는 네이버), 제공자가 부여한 사용자 식별값, 표시 이름, 이메일 주소</td><td>Q&amp;A 작성자 확인, 로그인 상태 유지, 문의 응대</td></tr>
          <tr><td>Q&amp;A 게시물</td><td>작성한 질문·답변의 제목과 본문, 작성자 계정</td><td>Q&amp;A 게시판 제공</td></tr>
          <tr><td>방문 통계</td><td>방문한 사이트와 경로, 방문자 구분 해시값, 페이지 제목과 요약</td><td>인기 페이지 집계와 서비스 개선</td></tr>
          <tr><td>쿠키</td><td>세션 쿠키, 로그인 절차용 임시 쿠키</td><td>로그인 유지와 로그인 요청 검증</td></tr>
        </tbody>
      </table>
      <p>로그인할 때 Google에는 <code>openid profile email</code> 범위를, 네이버에는 이메일 제공 항목을 요청합니다. 이메일 주소는 계정 확인과 문의 응대 용도로만 저장하며 게시판 등에 공개하지 않습니다. 비밀번호는 수집하거나 저장하지 않습니다.</p>

      <h2>2. 방문 통계 처리 방식</h2>
      <p>방문 통계에는 IP 주소와 브라우저 정보를 <strong>원문으로 저장하지 않습니다.</strong> 서버가 비밀 값(salt)과 함께 해시한 뒤 일부만 남긴 값을 방문자 구분에만 사용하며, 이 값으로 개인을 식별할 수 없습니다. 검색 로봇으로 판단되는 접속은 집계하지 않습니다. 인기 페이지 화면에는 조회수만 공개합니다.</p>

      <h2>3. 쿠키</h2>
      <ul>
        <li><code>cozysoft_session</code>: 로그인 상태를 유지합니다. 보관 기간은 최대 7일이며 로그아웃하면 삭제됩니다.</li>
        <li><code>cozysoft_oauth_google</code>, <code>cozysoft_oauth_naver</code>: 로그인 절차 중 요청을 검증하는 임시 쿠키로, 10분 안에 만료됩니다.</li>
      </ul>
      <p>모든 쿠키는 <code>HttpOnly</code>로 설정되어 스크립트에서 읽을 수 없으며, 광고나 사용자 추적 목적의 쿠키는 사용하지 않습니다. 브라우저 설정에서 쿠키를 차단할 수 있지만 로그인은 할 수 없게 됩니다.</p>

      <h2>4. 보관 기간과 파기</h2>
      <ul>
        <li>방문 통계: 수집일부터 <strong>400일</strong>이 지나면 자동으로 삭제합니다.</li>
        <li>로그인 세션: 만료 후 더 이상 사용할 수 없으며, 로그인 요청 정보는 10분 뒤 폐기합니다.</li>
        <li>계정 정보와 Q&amp;A 게시물: 삭제를 요청하실 때까지 보관합니다.</li>
      </ul>

      <h2>5. 제3자 제공과 처리 위탁</h2>
      <p>수집한 정보를 광고나 마케팅 목적으로 제3자에게 판매하거나 제공하지 않습니다. 법령에 따른 요청이 있는 경우에만 예외로 합니다. 로그인 과정에서는 이용자가 선택한 Google 또는 네이버가 각 사의 개인정보처리방침에 따라 정보를 처리합니다.</p>

      <h2>6. 이용자의 권리</h2>
      <p>이용자는 자신의 Q&amp;A 게시물을 직접 삭제할 수 있고, 계정 정보 열람·정정·삭제와 처리 정지를 요청할 수 있습니다. 요청은 아래 문의 방법으로 보내 주세요. 지체 없이 조치하겠습니다.</p>

      <h2>7. 안전성 확보 조치</h2>
      <ul>
        <li>세션 토큰은 해시한 값만 데이터베이스에 저장합니다.</li>
        <li>로그인 절차에는 state 검증과 PKCE를 사용합니다.</li>
        <li>관리자 기능과 방문자 수 같은 상세 통계는 관리자에게만 공개합니다.</li>
      </ul>

      <h2>8. 문의</h2>
      <p>개인정보와 관련한 문의는 <a href="/questions">Q&amp;A 게시판</a>에 남겨 주세요.</p>

      <h2>9. 방침의 변경</h2>
      <p>이 방침이 바뀌면 이 페이지에 변경 내용과 시행일을 알립니다.</p>
    </article>
  </main>"##;

async fn privacy(State(auth): State<Arc<auth::Auth>>, jar: CookieJar) -> Response {
    let auth_header = auth.header(&jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(render_layout(
            "개인정보처리방침 | CozySoft",
            &auth_header,
            PRIVACY_BODY,
        )),
    )
        .into_response()
}

const TERMS_BODY: &str = r##"<main class="doc-page">
    <article class="prose">
      <span class="eyebrow muted">TERMS OF SERVICE</span>
      <h1>이용약관</h1>
      <p class="updated">시행일: 2026년 12월 6일</p>
      <p>이 약관은 CozySoft(이하 "사이트")와 하위 학습 사이트(<code>rust.cozysoft.kr</code>, <code>algo.cozysoft.kr</code>, <code>patterns.cozysoft.kr</code>)를 이용할 때 적용됩니다. 사이트를 이용하면 이 약관에 동의한 것으로 봅니다.</p>

      <h2>1. 서비스 내용</h2>
      <ul>
        <li>Rust 학습 문서와 예제를 로그인 없이 무료로 제공합니다.</li>
        <li>Google 또는 네이버 계정으로 로그인하면 Q&amp;A 게시판에 질문과 답변을 작성할 수 있습니다.</li>
        <li>개인이 운영하는 학습용 사이트이므로 서비스의 내용과 구성은 예고 없이 바뀌거나 중단될 수 있습니다.</li>
      </ul>

      <h2>2. 계정과 로그인</h2>
      <ul>
        <li>로그인은 외부 제공자(Google, 네이버)의 인증을 통해 이루어지며, 사이트는 비밀번호를 저장하지 않습니다.</li>
        <li>계정과 로그인 상태의 관리 책임은 이용자에게 있습니다. 공용 기기에서는 사용 후 로그아웃해 주세요.</li>
      </ul>

      <h2>3. 이용자의 게시물</h2>
      <ul>
        <li>게시물의 저작권은 작성자에게 있습니다. 작성자는 사이트가 서비스 운영을 위해 게시물을 표시·보관하는 것을 허락합니다.</li>
        <li>타인의 저작권과 권리를 침해하는 내용, 개인정보, 비밀번호나 API 키 같은 민감한 정보는 올리지 마세요.</li>
        <li>작성자는 자신의 게시물을 직접 삭제할 수 있습니다.</li>
      </ul>

      <h2>4. 금지 행위</h2>
      <ul>
        <li>법령 또는 공공질서에 어긋나는 행위, 타인을 비방하거나 괴롭히는 행위</li>
        <li>스팸, 광고, 악성 코드 게시</li>
        <li>서비스의 정상 운영을 방해하는 행위(과도한 자동 요청, 취약점 악용, 무단 접근 시도 등)</li>
        <li>다른 사람의 계정이나 신원을 도용하는 행위</li>
      </ul>
      <p>위 행위가 확인되면 게시물을 삭제하거나 이용을 제한할 수 있습니다.</p>

      <h2>5. 학습 자료와 코드의 사용</h2>
      <p>사이트의 문서와 예제는 학습 목적으로 자유롭게 읽고 실행해 볼 수 있습니다. 다만 문서와 코드는 정확성을 위해 노력하지만 오류가 있을 수 있으며, 실제 서비스에 적용하기 전에 직접 검증해야 합니다.</p>

      <h2>6. 면책</h2>
      <ul>
        <li>사이트는 무료로 "있는 그대로" 제공되며, 특정 목적에 대한 적합성이나 중단 없는 이용을 보장하지 않습니다.</li>
        <li>사이트의 자료를 이용하며 발생한 손해에 대해 법령이 허용하는 범위에서 책임을 지지 않습니다.</li>
        <li>이용자가 올린 게시물의 내용은 작성자의 책임입니다.</li>
      </ul>

      <h2>7. 개인정보</h2>
      <p>개인정보의 처리에 관해서는 <a href="/privacy">개인정보처리방침</a>을 따릅니다.</p>

      <h2>8. 문의</h2>
      <p>약관에 관한 문의는 <a href="/questions">Q&amp;A 게시판</a>에 남겨 주세요.</p>

      <h2>9. 약관의 변경</h2>
      <p>약관이 바뀌면 이 페이지에 변경 내용과 시행일을 알립니다. 변경 후에도 사이트를 계속 이용하면 변경된 약관에 동의한 것으로 봅니다.</p>
    </article>
  </main>"##;

async fn terms(State(auth): State<Arc<auth::Auth>>, jar: CookieJar) -> Response {
    let auth_header = auth.header(&jar).await;
    (
        [(header::CACHE_CONTROL, "no-store")],
        Html(render_layout("이용약관 | CozySoft", &auth_header, TERMS_BODY)),
    )
        .into_response()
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
      <nav aria-label="주 메뉴"><a href="/#sites">학습 사이트</a> <a href="/popular">인기 페이지</a> <a href="/software">소프트웨어</a> <a href="/blog">블로그</a> <a href="/questions">Q&amp;A</a></nav>
      <div class="auth-controls" aria-label="로그인">{auth_header}</div>
    </div>
  </header>
  {content}
  <footer><span>COZYSOFT / RUST NOTES</span><span><a href="/terms">이용약관</a> · <a href="/privacy">개인정보처리방침</a> · BUILT FOR CURIOUS MINDS · RUST</span></footer>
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
