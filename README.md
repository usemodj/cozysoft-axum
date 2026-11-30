
# CozySoft.kr : 문서 요약 링크 사이트

## [algo.cozysoft.kr](http://algo.cozysoft.kr) : Rust Data Structures and Algorithms

Rust의 자료구조와 알고리즘을 한국어로 학습하는 웹사이트입니다.

- **자료구조:** Vec, HashMap, BTreeMap, 힙, 서로소 집합, 이진 탐색 트리, 레드-블랙 트리 등
- **알고리즘:** 정렬과 이진 탐색, BFS·DFS, 최단 경로, 크루스칼, KMP, 동적 계획법 등
- **학습 자료:** 개념과 활용, 시간 복잡도, 다이어그램, 실행 가능한 Rust 예제와 테스트
- **편의 기능:** 문서 검색, 사이드바, 테마 선택, 코드 블록 복사

Rust, Axum과 Tokio로 구현했으며 Markdown 문서를 사이트에 제공합니다.

## [patterns.cozysoft.kr](http://patterns.cozysoft.kr) : Rust Design Patterns

Rust 관용구와 디자인 패턴을 한국어로 살펴보는 웹사이트입니다.

- **주요 내용:** Rust 관용구, 생성·구조·행동 패턴, 안티 패턴, 함수형 프로그래밍과 추가 자료
- **예시:** Builder, Strategy, Observer, Adapter, RAII, Newtype 등
- **편의 기능:** 계층형 목차, 문서 검색, 테마 선택, 이전·다음 문서 이동 및 영문 원문 링크

Rust와 Axum을 사용하고 Markdown 문서를 렌더링합니다. 한국어 번역과 요약은
[Rust Design Patterns](https://github.com/rust-unofficial/patterns)를 기반으로 하며,
원문은 MPL-2.0 라이선스로 제공됩니다.

<!-- site:end -->

## 실행

Rust와 Cargo가 설치된 상태에서 프로젝트 폴더에서 실행합니다.

```powershell
cargo run
```

`.env` 예시 설정을 사용하면 브라우저에서 <http://127.0.0.1:7087>을 엽니다.
`PORT`가 설정되지 않은 경우 기본 포트는 `3000`입니다. 다른 포트를 사용하려면
`$env:PORT = "3001"`처럼 환경 변수를 설정하고 `SITE_URL`도 같은 주소로 맞추세요. 기본적으로 로컬 주소에서만
수신합니다. 다른 기기에서 접속해야 한다면 `BIND_ADDRESS`를 수신할 주소로 설정하세요.
예를 들어 `$env:BIND_ADDRESS = "0.0.0.0"`은 모든 IPv4 인터페이스에서 수신합니다.
이 서버에는 자체 HTTPS가 없으므로 인터넷 공개 시 HTTPS를 제공하는 역방향 프록시가 필요합니다.
종료하려면 `Ctrl+C`를 누릅니다.

홈 화면의 사이트 요약은 위 Markdown에서 읽습니다. 수정한 내용을 반영하려면 서버를 다시 빌드하고
실행하세요. `<!-- site:end -->` 앞의 2단계 제목(`##`)별로 카드가 만들어집니다.
헤더 로고는 `assets/cozysoft-logo.svg`를 사용하며, 이 파일도 빌드 시 포함됩니다.

## Google·네이버 로그인 설정

로그인은 이 사이트에서만 적용되며 다른 하위 사이트와 공유되지 않습니다. Google과 네이버의
계정은 이메일이 같아도 서로 다른 사용자로 관리합니다. 각 제공자의 앱을 등록하기 전에는
로그인 버튼에 설정 필요 상태가 표시되고 기존 홈 화면은 그대로 사용할 수 있습니다.

1. PostgreSQL에 데이터베이스와 사용자를 준비하고 접속할 수 있는지 확인합니다.
2. `.env.example`을 참고해 프로젝트 루트의 `.env`에 `DATABASE_URL`과 `SITE_URL`을 설정합니다.
   `DATABASE_URL`에는 PostgreSQL 연결 정보가 포함되므로 공개하거나 Git에 추가하지 마세요.
   기존 환경 변수는 `.env`보다 우선합니다.
   앱의 DB 연결 풀은 기본적으로 최대 1개를 사용하며 `DATABASE_MAX_CONNECTIONS`로
   조정할 수 있습니다. 다른 프로그램의 연결도 PostgreSQL 역할의 연결 한도에 포함됩니다.
3. 제공자 콘솔에서 웹 애플리케이션을 등록하고 클라이언트 ID와 비밀값을 각각
   `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`, `NAVER_CLIENT_ID`, `NAVER_CLIENT_SECRET`에
   설정합니다. 한 제공자만 설정할 수도 있지만, 각 제공자의 ID와 비밀값은 모두 필요합니다.
4. `SITE_URL`은 사용자가 실제 접속하는 주소와 일치해야 합니다. 로컬 미리보기 주소가
   `http://127.0.0.1:7087`이면 `PORT=7087`로 실행하고, 제공자 콘솔에 다음 콜백을 등록합니다.

   - Google: `http://127.0.0.1:7087/auth/google/callback`
   - 네이버: `http://127.0.0.1:7087/auth/naver/callback`

   네이버 개발자센터에서 프로필 조회 권한을 설정하세요. 제공자가 제공하지 않는 이름은
   일반 사용자 이름으로 표시합니다. 배포 시에는 `SITE_URL`에 HTTPS 주소를 설정하고
   그 주소에 맞는 콜백을 각 콘솔에 등록해야 합니다.
5. 서버를 다시 시작합니다. 첫 로그인이나 게시판 요청 시 필요한 테이블을 자동 생성하고
   기존 `cozysoft_users`에 관리자 컬럼을 추가하므로 DB 사용자에게 테이블 생성 및 변경 권한이 필요합니다.

로그인 요청은 일회용 상태값과 브라우저 쿠키로 검증하며 Google에는 PKCE도 사용합니다.
세션은 7일 후 만료되고 로그아웃은 서버 세션을 삭제합니다. 제공자 액세스 토큰은 저장하지
않습니다. 로그인 정보가 없거나 DB 연결에 실패하면 오류를 표시하므로 설정 및 서버 로그를
확인하세요. 실제 제공자 로그인은 각 콘솔의 앱 등록과 콜백 설정이 완료된 후 확인할 수 있습니다.

## Q&A 게시판과 관리자

헤더의 Q&A에서 누구나 질문과 답변을 볼 수 있습니다. 질문은 공개되므로 개인정보나 비밀을
입력하지 마세요. 로그인 사용자는 질문을 작성하고 내 질문을 조회·수정·삭제할 수 있습니다.
관리자는 모든 질문을 수정·삭제하고 답변을 작성·수정·삭제할 수 있습니다. 질문을 삭제하면
해당 답변도 함께 삭제됩니다. 제목은 최대 200자, 질문과 답변은 각각 최대 10,000자입니다.
게시글은 일반 텍스트로 표시합니다.

관리자 계정은 `.env`의 `ADMIN_IDENTITIES`에 OAuth 제공자와 해당 제공자의 고유 사용자 ID를
쉼표로 구분하여 설정합니다. 예: `ADMIN_IDENTITIES=google:123456789,naver:provider-user-id`.
이름이나 이메일이 아니라 Google의 `sub` 또는 네이버의 `id`를 사용합니다. 이미 로그인한 사용자의
ID는 DB 관리자가 `cozysoft_users`의 `provider`와 `provider_subject`에서 확인할 수 있습니다.
관리자 지정은 신뢰할 수 있는 ID를 확인한 후 하세요.

설정을 변경한 후 모든 서버 인스턴스를 같은 설정으로 재시작하세요. 첫 로그인 또는 게시판 DB
접근 시 기존 사용자의 관리자 권한이 목록에 맞춰 부여·회수되며, 이후 로그인하는 사용자에게도
적용됩니다. 미설정이나 빈 목록이면 관리자 권한이 모두 회수됩니다.

## 테스트

```powershell
cargo test
```

PostgreSQL 통합 테스트는 임시 테이블과 로컬 모의 제공자를 사용합니다. 테스트용 DB 접속 정보를
환경 변수 `COZYSOFT_TEST_DATABASE_URL`에 설정한 뒤 다음을 실행하세요.

```powershell
cargo test -- --ignored
```

## DB 수동 적용

```sh
psql "postgres://<db-user>:<user-password>@localhost:5432/<db-name>" -f migrations/0001_init.sql
```
참고

- 서버가 첫 DB 사용 시 이 파일을 자동 적용하는 방식은 유지했습니다. 따라서 수동 적용은 필수가 아닙니다.
- 스키마를 바꿀 때는 0002_*.sql처럼 새 파일을 추가하고 initialize()에서 함께 실행하면 됩니다. 버전 추적 테이블이 필요해지면 sqlx migrate로 전환할 수 있습니다.
