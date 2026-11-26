# OhMyDate 서버 기능 명세

작성 2026-11-24 · 기준: 통합 브랜치 `<owner>/ohmydate` · 대상: `services/api`와 서버가 쓰는 `packages/*`

서버를 다른 프로그램에 붙이거나 다시 구현하는 사람을 위한 문서다. 어떤 모듈이 무엇을 맡고, 어떤 기능과 규칙이 있고, 서로 어떻게 이어지는지를 적었다. 코드는 패키지로 따로 제공되므로 이 문서에는 싣지 않았다. 각 항목의 **위치**(파일 경로)로 코드를 찾아가면 된다.

## 목차

1. 개요
2. 실행 구조와 공통 규칙
3. API 계약 (operation 목록)
4. 도메인 모델, 데이터, 작업·프로젝트 저장소
5. 계획과 스케줄러
6. 하루 운영: 오늘, 집중 세션, 알림, 추정 학습, 다시 맞추기
7. AI: LLM 계층, 계획 세우기(인테이크), 말로 적기
8. 노트와 구글 캘린더 연동
9. 두 번째 구현(Rust 코어)의 현재 상태와 이식 안내
10. 용어집

---

## 1. 개요

### 1.1 이 문서
- **대상**: OhMyDate의 서버. `services/api`(Fastify HTTP 서버)와, 서버가 쓰는 `packages/domain`, `packages/contracts`, `packages/scheduler`, `packages/llm`, `packages/provider-vikunja`, `packages/provider-native`, `packages/testkit`.
- **범위 밖**: 웹 클라이언트 `apps/web`. 화면 배치 정책 `packages/ui-policy`는 웹만 쓴다. 두 번째 서버 구현인 Rust 코어(`core/`)는 §9에서 현재 상태만 다룬다.
- **기준**: 저장소의 통합 브랜치 `<owner>/ohmydate`, 2026-11-24 시점의 코드.
- **쓰는 방식**:
  - 모든 서술은 코드에서 읽은 사실이다. 설계 문서(`docs/blueprint/*.md`)와 다른 곳은 코드를 따랐고, 차이를 한 줄로 적었다.
  - 코드는 싣지 않았다. 코드는 패키지로 따로 제공되므로, 각 항목의 **위치**(파일 경로)로 찾아가면 된다.
- **모듈 항목의 형식**: 위치 · 책임 · 데이터 · 기능 · 규칙·불변식 · 실패 · 의존 · 설정 · 이식 시 주의. 해당 없는 칸은 뺐다.
- **표기**: `→ §N`은 그 내용을 맡은 절이다. 식별자(파일, operationId, 테이블·열, 오류 `code`, 환경 변수)는 코드에 쓰인 그대로 적었다. 화면의 말과 코드의 이름은 §10 용어집에서 대응시킨다.

### 1.2 서버가 하는 일
OhMyDate는 한 사람의 개인 플래너다. 일을 미루는 사람에게 "오늘 무엇을 할지"를 알려 주는 것이 목적이다. 할 일을 받아 가용 시간과 약속을 피해 일정안을 만들고, 오늘 할 일을 내밀고, 집중 시간을 재고, 일정이 어긋나면 다시 맞춘다.

서버의 기능을 사용 흐름 순서로 정리하면 다음과 같다.

| 흐름 | 서버 기능 | 장 |
|---|---|---|
| 담기 | 할 일·폴더(프로젝트) 저장과 의존 관계. 말로 적은 글을 할 일·약속 초안으로 읽기(AI, 제안만) | §4, §7 |
| 고정 일정 | 가용 시간(주간 창 + 날짜 예외), 약속(반복 규칙), 구글 캘린더 가져오기와 종일 일정 | §5, §8 |
| 계획 | 계획 세우기 대화(목표 → AI 질문 → 단계 초안 → 승인). 정책이 다른 일정안 3개 생성, 편집 미리보기, 확정. 블록과 잠금 | §7, §5 |
| 오늘 | 소유자 시간대의 하루 조립, 수락·줄이기·옮기기 제안과 승인 | §6 |
| 집중 | 집중 세션(시작·일시정지·재개·완료)과 한 번 누르는 회고 | §6 |
| 돌아보기 | 실제 시간 ÷ 예상 시간의 추정 학습, 교정·초기화 | §6 |
| 다시 맞추기 | 어긋남 감지(주기 작업), 전 → 후 제안, 승인·거절·요청 | §6 |
| 알림 | 블록 10분 전과 다시 맞추기 제안의 앱 내 알림(푸시 구독은 저장만 한다) | §6 |
| 노트 | Markdown 노트, 검색, 목표·폴더·할 일 연결, AI 근거와 사용 기록 | §8, §7 |
| 내보내기 | 소유자 데이터 전체를 JSON 파일로 | §2 |
| 기반 | 로그인·세션, CSRF, 멱등, 낙관적 동시성(ETag/If-Match), 오류 형식, 마이그레이션, 주기 작업 | §2 |

### 1.3 구성 요소 지도

| 위치 | 역할 | 의존 | 성격 | 장 |
|---|---|---|---|---|
| `packages/domain` | 엔터티·값 타입(UUIDv7 id, UTC 순간, 버전), 시간 유틸, 도메인 오류, 포트(저장소·시계 인터페이스), 작업 의존 그래프(DAG), 추정 수식, 인테이크·노트 도메인 타입 | 없음 | 순수(I/O 없음) | §4 |
| `packages/contracts` | HTTP 계약의 단일 원본(TypeBox 스키마 + 라우트 표). `openapi.json`을 생성한다 | domain, TypeBox | 순수 | §3 |
| `packages/scheduler` | 일정안 생성·검증·설명·지표. 시드가 있는 결정론 | temporal-polyfill | 순수 | §5 |
| `packages/llm` | LLM 포트, OpenAI 호환 어댑터(DeepSeek), 구조화 호출, 프롬프트·스키마 레지스트리, 개인정보 가리기, 예산, 노트 근거 | Ajv | 어댑터만 네트워크 | §7 |
| `packages/provider-vikunja` | 할 일·프로젝트를 Vikunja에 저장하는 저장소 구현 | domain | 네트워크 | §4 |
| `packages/provider-native` | 메모리 저장소 구현(테스트·임베딩용) | domain | 메모리 | §4 |
| `packages/testkit` | 모든 작업 저장소가 통과해야 하는 계약 테스트 모음 | domain | 테스트 | §4 |
| `services/api/src/http` | 라우트 등록, 공통 헤더 검사, 멱등 실행, 오류 본문, 종료 처리 | contracts | | §2, §3 |
| `services/api/src/application` | 유스케이스(서비스)와 그 포트, 주기 작업 | domain, scheduler, llm | 포트로만 I/O | §2, §4–§8 |
| `services/api/src/adapters` | 포트의 PostgreSQL 구현(`pg-*`), Vikunja 조립, 구글 HTTP, 비밀번호 해시, 테스트 대역 | | I/O | §2, §4–§8 |
| `services/api/migrations` | PostgreSQL 마이그레이션 `0001`–`0016`(올림·내림 쌍) | | | §2, §4 |
| `services/api/src/cli` | 사용자 만들기 CLI(가입 화면은 없다) | | | §2 |

**층의 규칙**: 라우트 → 유스케이스(application) → 도메인·포트 → 어댑터. 라우트는 데이터베이스에 직접 닿지 않는다. 규칙 검사와 쓰기가 함께 있어야 하는 유스케이스는 한 트랜잭션에서 한다. 실제 시각과 id 생성기는 `main.ts`에서만 만들어 주입한다(→ §2.14).

### 1.4 외부 의존과 실행 환경
- **실행**: Node.js 24 이상(배포는 24.21.0). 계약·서비스·저장소가 전부 TypeScript ESM이다.
- **데이터베이스**: PostgreSQL 18. 작업·프로젝트를 뺀 모든 데이터(사용자, 세션, 멱등 기록, 계획, 블록, 오늘, 집중 세션, 추정, 다시 맞추기, 노트, 알림, 구글 연동, LLM 지출 등)가 여기 있다. 테이블은 53개다(§4.15).
- **작업 저장소**: 운영에서는 Vikunja 2.8.0이다. 소유자마다 Vikunja 계정과 토큰이 있다(→ §4). 이 의존은 제품의 본질이 아니라 초기 설계의 선택이며, Rust 코어로 옮기면 사라진다(§9).
- **LLM**: OpenAI 호환 API(운영 설정은 DeepSeek 계열 모델). 키는 파일 경로로만 읽는다. 테스트와 기본 설정은 가짜 LLM이다(→ §7).
- **구글 캘린더 API**: 선택 기능이다. OAuth 클라이언트 파일과 토큰 암호화 키가 있을 때만 켜진다(→ §8).
- **주요 라이브러리**: `fastify`, `@fastify/cookie`, `kysely` + `pg`, `@node-rs/argon2`, `@sinclair/typebox`, `ajv`, `temporal-polyfill`.
- **운영 형태(참고)**: 실사용 서버는 항상 켜진 클라우드 VM 한 대다. 서비스 관리자가 띄우고 감시·매일 백업을 돌리며, 사설 네트워크(Tailscale)로만 접근한다. 배포 절차는 이 문서의 범위가 아니다.

### 1.5 요청 하나가 지나는 길
1. 상태 확인 두 경로(`/healthz`, `/readyz`)를 빼면 모든 operation은 `/api/v1` 아래에 있다.
2. 세션 쿠키로 인증하고, GET이 아니면 CSRF 토큰을 검사한다.
3. 계약 스키마로 경로·쿼리·본문을 검증한다.
4. 바꾸는 요청이면 `If-Match`(버전)와 `Idempotency-Key`를 검사한다. 이어서 멱등 래퍼 안에서 유스케이스를 실행한다. 같은 키의 재요청은 저장된 첫 응답을 그대로 돌려준다.
5. 유스케이스가 도메인 규칙을 검사하고 저장소 포트로 읽고 쓴다.
6. 도메인 오류는 `application/problem+json`의 `code`와 HTTP 상태로 바뀐다. 모든 응답에 추적 id 헤더가 붙는다.

세부 규칙은 §2.4–§2.7, 헤더가 필요한 operation 목록은 §3.1에 있다.

### 1.6 이식할 때 읽는 순서
1. **§3**: 계약. 바깥에서 보이는 모든 것.
2. **§2**: 공통 규칙. 동시성, 멱등, 오류, 인증, 주기 작업.
3. **§4**: 데이터와 작업 저장소. 무엇이 제품 규칙이고 무엇이 Vikunja 때문인지.
4. **§5**: 계획과 스케줄러. 결정론이 걸린 가장 큰 부분.
5. **§6–§8**: 하루 운영, AI, 노트·구글. 서로 독립적이라 필요한 것부터 읽으면 된다.
6. **§9**: 지켜야 할 성질, 버려도 되는 것, 검증 도구, 알려진 공백. §9.6에 코드가 예상이나 설계 문서와 다르게 동작하는 곳을 모아 두었다.

---

## 2. 실행 구조와 공통 규칙

이 절은 `services/api`가 프로세스로 떠서 요청을 받고 끝나기까지의 뼈대를 다룬다. 조립 순서, 설정, 모든 요청이 지나는 공통 HTTP 규칙(인증·CSRF·헤더·멱등·오류), 인증과 세션, 마이그레이션, 백그라운드 작업, 내보내기, 로그와 시간 규칙이다. 개별 operation의 목록과 요청·응답 모양은 §3, 테이블 상세와 Vikunja 저장은 §4, 계획은 §5, 오늘·세션·알림·추정·재계획은 §6, AI는 §7, 노트 저장과 Google Calendar는 §8이 맡는다.

### 2.1 진입점과 프로세스 수명 (`index.ts`, `main.ts`)

- **위치**: `services/api/src/index.ts`(패키지 공개 API), `services/api/src/main.ts`(실행 파일).
- **책임**: `index.ts`는 다른 프로그램이 서버를 끼워 넣을 때 쓰는 표면이다. `buildApp`, `defaultLoggerOptions`, `API_PREFIX`(`/api/v1`), `configFromEnv`/`createConfig`/`defaultConfig`와 기본값 상수, Vikunja 조립(`createVikunjaRepositories`)과 조정기(`VikunjaReconciler`, `createPgSessionLeaderLock`), PG 저장소 세 개, 포트 타입(`AppRepositories`, `IdempotencyStore`, `SessionStore`, `UserRepository`, `PasswordHasher` 등)을 내보낸다. `main.ts`는 환경 변수로 설정을 만들고 DB 풀을 열고 `buildApp`을 부른 뒤 `HOST:PORT`에서 듣는다.
- **기능(main의 부팅 순서)**:
  1. `configFromEnv`로 설정을 읽는다. `DATABASE_URL`이 없으면 부팅 실패.
  2. `SHUTDOWN_CLEANUP_BUDGET_MS`를 검증한다(풀을 열기 전에).
  3. 비밀 파일을 한 번씩 읽는다: LLM 키(`loadLlmApiKey`), 게이트웨이 세션 HMAC 비밀(`loadLlmSessionSecret`), Google OAuth 클라이언트·토큰 키(`loadGoogleOAuthSecrets`). 읽은 값은 `AppConfig`에 넣지 않고 `buildApp` 옵션으로만 넘긴다.
  4. `TRUST_PROXY`, `LOG_LEVEL`을 설정에 덧씌운다(이 둘은 `configFromEnv`가 아니라 `main`이 읽는다).
  5. 실제 시계(`Date.now()` → `Instant`)와 UUIDv7 생성기(`crypto.randomBytes`)를 만든다. 이것이 제품 코드에서 실제 시각이 들어오는 유일한 곳이다(§2.14).
  6. PG 풀(`createDatabasePool`)과 Kysely를 만들고 풀 오류 처리기를 붙인다.
  7. `buildApp` → 종료 제어기 등록(SIGTERM, SIGINT) → `listen`. `listen` 실패 시 DB를 닫고 다시 던진다. 실패는 `OhMyDate API failed to start: <메시지>`를 stderr에 쓰고 종료 코드 1.
- **DB 풀 규칙**: 연결 시도 5 s(`POOL_CONNECTION_TIMEOUT_MS`), TCP keepAlive, 서버 쪽 `statement_timeout`과 클라이언트 쪽 `query_timeout`은 각각 기본 10 s. 풀 크기는 `pg` 기본값(10)이다. 클라이언트 쪽 쿼리 시간 초과가 난 연결은 풀로 돌려보내지 않고 버린다(그 연결은 아직 쿼리가 걸린 상태라 재사용하면 이후 쿼리가 모두 막힌다). 풀과 체크아웃된 클라이언트 모두에 `error` 수신기를 붙여 DB 재시작·장애 조치에 프로세스가 죽지 않게 한다. 로그에는 PG 오류의 `code`와 `message`만 남긴다.
- **진입점 판정**: `main.ts`, `db/migrate.ts`, `cli/create-user.ts`는 `argv[1]`(및 `.js`를 붙인 경로)과 모듈 경로를 realpath로 비교해 직접 실행일 때만 동작한다. 심링크된 배포 디렉터리에서도 실행되게 하려는 것이다. 테스트에서 import해도 부작용이 없다.
- **이식 시 주의**:
  - `main`은 마이그레이션을 돌리지 않는다. 배포 절차에서 `db:migrate`(또는 `local:migrate`)를 먼저 실행해야 한다(§2.9).
  - `main`은 `repos`를 넘기지 않으므로 `PROVIDER=memory`로는 부팅이 실패한다(`buildApp`이 "memory는 주입된 저장소가 필요하다"며 던진다). 실제 실행은 사실상 `PROVIDER=vikunja`뿐이고, 로컬 실행 스크립트(`scripts/local/start.mjs`)도 `PROVIDER=vikunja`로 고정한다. `memory`는 저장소를 주입하는 테스트·임베딩용이다.

### 2.2 조립: `buildApp` (`app.ts`, `http/routes.ts`의 `createRuntime`)

- **책임**: Fastify 인스턴스 하나에 설정·저장소·서비스·라우트·작업을 정해진 순서로 묶는다. 입력은 `config`, `clock`, `ids`, `db`(필수)와 테스트용 대체물(`repos`, `logger`, `idempotency`, `llm`, `budgetGuard`, `jobOverrides`, `google` 가짜 포트 등)이다.
- **조립 순서(이 순서가 동작에 영향을 준다)**:
  1. 가짜 전용 설정 검사(`assertFakeKnobsAllowed`)를 한 번 더 한다. `PROVIDER_MAX_CALL_MS`가 Vikunja 클라이언트 한 요청 예산(시도 3회 × 10 s + 백오프 300 ms = 30,300 ms) 이상인지 확인한다.
  2. Fastify 생성: 로거(§2.13), `serverFactory`로 Node HTTP 서버의 수신 시간 제한(§2.7), `trustProxy`, Ajv 옵션(추가 속성 제거 안 함, 타입 강제 변환 안 함, 기본값 채움, 모든 오류 수집, 사용 스키마 자동 등록 안 함, IANA 시간대 형식 `iana-time-zone` 등록).
  3. 소켓 비활성 시간 제한 설정. LLM이 `fake`가 아니고 이 값이 분해 호출 예산(2 × `LLM_DECOMPOSITION_TIMEOUT_MS`)보다 작으면 경고만 남긴다.
  4. 요청 장식 `authSession`(기본 null), 종료 추적(§2.7), 쿠키 플러그인(서명 없음), 모든 응답에 `x-trace-id` 헤더를 다는 `onSend` 훅, 404 처리기, 오류 처리기(§2.6).
  5. 인증 부품: `PgUserRepository`, 세션 저장소(아래 규칙), argon2 해셔, 로그인 속도 제한기, `PgIdempotencyStore`. 이어서 타이밍용 더미 비밀번호 해시를 부팅 때 한 번 계산하고 `AuthService`를 만든다.
  6. 작업 저장소: `repos`가 주입되지 않았고 `provider=vikunja`면 `createVikunjaRepositories`가 `vikunja_owner_account` 행과 토큰 참조를 읽어 소유자별 Vikunja 클라이언트를 만든다(→ §4). 토큰을 못 찾는 소유자가 하나라도 있으면 부팅 실패.
  7. `PgPlanningStore`, LLM 포트(`fake`면 가짜, `deepseek`면 동의·예산 게이트 `PolicyLlm`으로 감싼 OpenAI 호환 어댑터; → §7), 전역 `BudgetGuard`.
  8. Google 통합: 클라이언트 파일과 토큰 키가 모두 있으면 `GoogleCalendarService`, 아니면 `not_configured` 상태의 대체 서비스(→ §8).
  9. `createRuntime`이 서비스 묶음 `RouteRuntime`을 만든다(아래 표).
  10. `/healthz`, `/readyz` 등록 → 고아 AI 실행 정리를 백그라운드로 시작 → `/api/v1` 접두사 아래에 계약의 모든 라우트 등록 → (E2E 설정일 때만) 로그인 제한 초기화 경로.
  11. 백그라운드 작업 생성·시작(§2.10).
- **공급자 선택 규칙**:
  - `PROVIDER`(`memory` | `vikunja`)는 작업·프로젝트 저장소만 고른다. 나머지 모든 데이터(계획, 오늘, 세션, 노트, 멱등, 사용자 등)는 언제나 PostgreSQL에 있다.
  - "영속 세션과 리더 잠금 사용" 조건은 `provider=vikunja`이고 `databaseUrl`이 비어 있지 않을 때다(`usesPersistentSessions`). 이때 세션은 `PgSessionStore`, 아니면 프로세스 메모리 `InMemorySessionStore`.
  - 인테이크 승인 잠금은 `databaseUrl`이 있으면 PG 세션 잠금(`PgIntakeApprovalLock`), 없으면 프로세스 내 잠금(→ §7).
- **`RouteRuntime`의 구성(무엇이 무엇에 연결되는가)**:

| 필드 | 구현 | 주요 의존 | 담당 |
|---|---|---|---|
| `users`, `sessions`, `auth`, `idempotency` | `PgUserRepository`, 세션 저장소, `AuthService`, `PgIdempotencyStore` | `db`, `clock` | 이 절 |
| `projects`, `tasks` | `ProjectService`, `TaskService` | `repos.projects`, `repos.tasks` | §4 |
| `planning` | `PlanService` | `repos.tasks`, `PgPlanningStore` | §5 |
| `intake` | `IntakeService` | 노트 저장소, 인테이크 세션·템플릿·실행·승인 저장소, 승인 잠금, `repos.tasks`, LLM, 예산 | §7 |
| `commitmentParse`, `taskParse` | 자연어 읽기 서비스 | 실행 기록, LLM, 소유자 locale·시간대 | §7 |
| `today`, `workSessions`, `estimation`, `replan`, `notifications`, `pushSubscriptions` | 각 서비스와 PG 저장소 | `repos.tasks`, 계획 저장소 | §6 |
| `exports` | `ExportService` | `PgExportStore`, `PgExportPayloadBuilder` | §2.11 |
| `notes` | `NotesService` | `PgNoteStore`, `repos` | §8 |
| `google` | Google 통합 서비스 | 위 8단계 | §8 |

- **상태 확인 경로**(접두사 밖, 인증 없음): `/healthz`는 언제나 200 `{status:"ok"}`. `/readyz`는 DB `select 1`(2.5 s 제한)과, `provider=vikunja`일 때 Vikunja의 `/api/v1/info`(3 s 제한)를 동시에 확인한다. DB 실패 또는 Vikunja `failed`면 503. 본문은 `status`(`ok`|`unavailable`)와 `checks.database`(`ok`|`failed`), `checks.vikunja`(`ok`|`failed`|`skipped`)다.
- **실패**: 설정 오류, 비밀 파일 오류, 토큰 참조 오류, push 키 누락은 모두 부팅 예외다. 메시지에는 환경 변수 이름만 들어가고 값은 들어가지 않는다.
- **이식 시 주의**: Vikunja 소유자 계정과 토큰은 부팅 때 한 번만 읽는다. 새 소유자를 추가하면 API를 재시작해야 클라이언트가 생긴다(→ §4).

### 2.3 설정 (`config.ts`와 그 밖에서 읽는 환경 변수)

`configFromEnv`가 대부분을 읽고 검증한다. 일부는 `main.ts`, `app.ts`, `cli`, `owner-accounts.ts`가 직접 읽는다(표의 "읽는 곳"). 정수 값은 `parseInt` 기준이고, 형식이 틀리면 부팅 예외다. 빈 문자열은 대부분 "설정 안 함"으로 취급한다.

| 변수 | 기본값 | 의미·제약 | 읽는 곳 |
|---|---|---|---|
| `DATABASE_URL` | 없음 | PostgreSQL 연결. `main`, 마이그레이션, `create-user`에서 필수. 리더 잠금·승인 잠금 전용 연결도 이 주소를 쓴다(권고 잠금은 DB 단위라 같은 DB여야 한다) | config, main, cli, migrate |
| `HOST` | `127.0.0.1` | 수신 주소 | main |
| `PORT` | `3000` | 0–65535 | main |
| `NODE_ENV` | 없음 | 앞뒤 공백 무시·대소문자 무시로 `production`이면 가짜 전용 설정을 모두 거부 | config |
| `LOG_LEVEL` | `info` | pino 수준 | main |
| `TRUST_PROXY` | `false` | `true`/`false`, 숫자(홉 수), 쉼표 목록, 단일 주소. 켜면 `request.ip`와 `request.protocol`이 프록시 헤더를 따른다 | main |
| `PG_STATEMENT_TIMEOUT_MS` | 10000 | 양의 정수. 서버 쪽 문장 시간 제한 | main |
| `PG_QUERY_TIMEOUT_MS` | 10000 | 양의 정수. 클라이언트 쪽 쿼리 시간 제한 | main |
| `SHUTDOWN_CLEANUP_BUDGET_MS` | 2000 | 양의 정수, 최대 2500(= 15000 − 12000 − 500) | main |
| `HTTP_REQUEST_TIMEOUT_MS` | 10000 | 요청 전체 수신 제한 | app(`process.env` 직접) |
| `HTTP_HEADERS_TIMEOUT_MS` | 10000 | 헤더 수신 제한. 요청 제한 이하여야 함 | app |
| `HTTP_CONNECTION_TIMEOUT_MS` | 300000 | 소켓 비활성 제한 | app |
| `HTTP_CONNECTIONS_CHECKING_INTERVAL_MS` | 1000 | 수신 제한 검사 주기 | app |
| `PROVIDER` | `memory` | `memory` \| `vikunja`. 그 밖의 값은 부팅 예외 | config |
| `VIKUNJA_URL` | 없음 | Vikunja 주소. vikunja일 때 필수 | config |
| `VIKUNJA_TOKEN_FILE` | 없음 | 소유자 id → 토큰 JSON 파일. `token_secret_ref=default`인 소유자에 필수 | config |
| `VIKUNJA_SECRETS_DIR` | 없음 | `file:<경로>` 참조가 허용되는 디렉터리(realpath 기준, 탈출 거부) | config |
| `VIKUNJA_TOKEN_<이름>` | 없음 | `env:VIKUNJA_TOKEN_*` 참조의 토큰 값(→ §4) | owner-accounts |
| `VIKUNJA_RECONCILE_INTERVAL_MS` | vikunja+DB면 300000, 아니면 0 | 0 이상 정수. 0이면 조정기 끔 | config |
| `PROVIDER_MAX_CALL_MS` | 40000 | 양의 정수, 30,300 이상. 승인 계승 대기 시간(→ §7) | config |
| `PUSH_KEY_FILE` / `PUSH_KEY` | 없음 | Web Push 저장 암호 키 32바이트(16진 64자, base64, 또는 원시 32바이트). `PROVIDER≠memory`면 둘 중 하나가 필수이고 없으면 부팅 실패. 파일 권한은 검사하지 않는다 | config → push-crypto |
| `LLM_PROVIDER` | `fake` | `fake` \| `deepseek`(→ §7) | config |
| `LLM_API_KEY_FILE` | 없음 | deepseek일 때 필수, 절대 경로, 그룹·기타 권한 비트가 있으면 거부, 비면 거부 | config, main |
| `LLM_BASE_URL` | `https://opencode.ai/inference/go/openai/v1` | OpenAI 호환 게이트웨이 | config |
| `LLM_MODEL` | `deepseek-v4.1-flash` | 모델 이름 | config |
| `LLM_REASONING_EFFORT` | `medium` | 추론 강도 | config |
| `LLM_SESSION_HEADER` | `auto` | `auto` \| `off`. 게이트웨이 세션 헤더 | config |
| `LLM_SESSION_SECRET_FILE` | 없음 | deepseek + `auto`일 때 필수, 절대 경로, 0600 | config, main |
| `LLM_MAX_OUTPUT_TOKENS` | 2000 | 양의 정수 | config |
| `LLM_DECOMPOSITION_MAX_OUTPUT_TOKENS` | 8000 | 최대 32768 | config |
| `LLM_DECOMPOSITION_TIMEOUT_MS` | 120000 | 분해 호출 1회 제한 | config |
| `LLM_PRICE_INPUT_PER_M` / `_OUTPUT_PER_M` / `_CACHED_PER_M` | 0.15 / 0.6 / 0.003 | 100만 토큰당 USD, 0 이상 | config |
| `LLM_DAILY_BUDGET_USD` / `LLM_MONTHLY_BUDGET_USD` | 0.2 / 5 | 소유자 기본 상한(사용자 설정이 덮음) | config |
| `LLM_FAKE_SCENARIO`, `LLM_FAKE_SCENARIO_OWNERS`, `LLM_FAKE_SCRIPTED_OWNERS`, `LLM_FAKE_LATENCY_MS`, `E2E_RESET_LOGIN_RATE_LIMIT` | 꺼짐 | 테스트 전용. `LLM_PROVIDER=fake`일 때만 허용, production이면 거부. 소유자 목록은 쉼표로 구분한 UUID | config |
| `GOOGLE_OAUTH_CLIENT_FILE`, `GOOGLE_TOKEN_KEY_FILE` | 없음 | 둘 다 있어야 Google 통합이 켜진다. 절대 경로, 0600(→ §8) | config, main |
| `GOOGLE_OAUTH_REDIRECT_URI`, `GOOGLE_WEB_ORIGIN` | 없음 | 클라이언트 파일이 있으면 필수. http는 루프백 호스트에서만 허용 | config |
| `GOOGLE_SYNC_INTERVAL_MS` | 300000 | 0이면 동기화 작업 끔 | config |
| `GOOGLE_IMPORT_DAYS` / `GOOGLE_EXPORT_DAYS` | 180 / 60 | 최대 366 | config |

- **환경 변수로 바꿀 수 없는 값**(프로그램에서 `createConfig`로만): `cookieSecure`(기본 true), `sessionTtlMs`(14일), `idempotencyTtlMs`(24시간), `loginRateLimit`(60 s 창에 5회). 따라서 `main`으로 띄운 서버의 쿠키는 언제나 `Secure`다. 브라우저는 `localhost`에서는 이를 허용하지만, 평문 http의 다른 호스트로 서비스하려면 TLS 앞단이 필요하다.
- **이식 시 주의**: `createConfig`는 provider가 `memory`가 아니고 push 키를 아무것도 주지 않으면 개발용 합성 키를 채운다. 하지만 `configFromEnv`는 두 필드를 항상 명시적으로 넘기므로 이 대체가 일어나지 않는다. 그래서 환경 변수 경로는 키가 없으면 닫힌 쪽으로 실패한다.

### 2.4 HTTP 요청 흐름 (`http/routes.ts`의 공통 부분, `http/headers.ts`, `http/fastify-augment.ts`)

- **라우트 등록**: 계약 패키지(`@ohmydate/contracts`)의 라우트 목록 여섯 묶음(`routes`, `planningRoutes`, `dailyRoutes`, `replanningRoutes`, `notesRoutes`, `integrationRoutes`)을 돌며 operationId마다 처리기를 붙인다. 처리기가 없는 operation이 있으면 부팅 예외다. 계약의 params·body·query 스키마는 요청 검증에, 상태 코드별 응답 스키마는 직렬화에 쓴다(`$id`는 제거). 헤더 스키마는 Fastify에 넘기지 않는다. 계약 헤더 스키마는 추가 속성을 막아서 Host 같은 일반 헤더까지 거부하기 때문이다. 대신 그 스키마의 `required` 목록만 읽어 직접 검사한다. Google OAuth 콜백은 계약 operation이 아닌 별도 GET 경로다(→ §8).
- **경로 변환**: 계약 경로의 `{id}`는 `:id`가 된다. 동작 접미사 경로는 이스케이프한다. 예를 들어 `/tasks/{id}:complete`는 "id에 콜론 없음 + 리터럴 `:complete`"로 바뀐다. 이렇게 하지 않으면 `/tasks/:id`가 모든 동작 경로를 삼킨다. 컬렉션 동작(`/commitments:parse` 등)도 같은 방식이다.
- **요청 처리 순서**:
  1. `onRequest`: 종료 추적에 요청을 등록하고, 이후 처리 전체를 앱 종료 신호를 담은 비동기 컨텍스트 안에서 실행한다(§2.7).
  2. 본문 파싱: Fastify 기본 JSON 파서, 기본 본문 한도 1 MiB(바꾸지 않음).
  3. `preValidation`(공통 사전 처리기). 순서대로:
     - 쿼리 `limit`만 문자열 정수를 숫자로 바꾼다. Ajv 타입 변환은 꺼져 있다.
     - 인증: `login`을 뺀 모든 operation. `sid` 쿠키가 없거나 비었으면 401. 있으면 `sessions.touch`로 찾고 만료를 늦춘다. 없거나 만료면 401. 찾으면 `request.authSession`(`sessionId`, `userId`, `csrfTokenHash`)을 채운다.
     - CSRF: GET이 아닌 모든 operation(`login` 제외). 이중 제출 방식이다. `X-CSRF-Token` 헤더와 `csrf` 쿠키가 바이트 단위로 같고(상수 시간 비교), 그 헤더 값의 SHA-256이 세션에 저장된 CSRF 다이제스트와 같아야 한다(상수 시간 비교). 실패하면 403 `forbidden`.
     - `If-Match`: 계약이 요구하는 operation만 검사한다. `approvePlanCandidate`, `approveTodayProposal`, `approveReplanProposal`, `putAvailability` 넷은 가용 시간 태그 형식 `W/"availability:<n>"`, 나머지는 `W/"<n>"`이다(n은 1 이상). 없거나 공백이면 428 `version_conflict`, 형식이 틀리면 400 `validation_failed`.
     - `Idempotency-Key`: 계약이 요구하는 operation만 검사한다. 없으면 400 `validation_failed`, UUID 형식(버전 무관, 앞뒤 공백 제거)이 아니면 400.
  4. Ajv 스키마 검증(params, body, querystring). 실패하면 400 `validation_failed`.
  5. 처리기. 변경 operation은 거의 모두 `runIdempotent`(§2.5) 안에서 유스케이스를 부른다. 소유자 id는 언제나 `authSession.userId`에서 온다.
  6. 응답 직렬화: 상태 코드별 응답 스키마로 직렬화한다. 스키마에 없는 속성은 출력에서 빠진다.
  7. `onSend`: `x-trace-id`(Fastify가 프로세스 안에서 매기는 요청 순번 id; 들어온 헤더는 믿지 않음). `onResponse`: Google 내보내기 촉발(§2.10, → §8).
- **Origin·Host·CORS**: Origin·Host 검사와 CORS 처리는 없다. 같은 출처 배포를 전제로 하고, CSRF 방어는 위의 이중 제출과 `SameSite=Lax` 쿠키에 맡긴다. 보안 헤더 플러그인도 없다.
- **쿠키**(`login`이 설정, `logout`이 지움): `sid`는 HttpOnly, `csrf`는 HttpOnly가 아니다(웹이 읽어 헤더로 보낸다). 둘 다 `Path=/`, `SameSite=Lax`, `Secure`(설정값), `Max-Age` = 세션 TTL ÷ 1000(기본 1,209,600)이다. 서명은 없다. 지울 때도 같은 속성을 쓴다.
- **ETag 형식**(모두 약한 태그):

| 종류 | 형식 | 쓰는 곳 |
|---|---|---|
| 엔터티 버전 | `W/"<version>"` | 단건 리소스의 GET·변경 응답, 대부분의 `If-Match` |
| 본문 해시 | `W/"<정규 JSON SHA-256 16진의 앞 16자>"` | 목록·계산 결과 GET |
| 가용 시간 버전 | `W/"availability:<n>"` | 승인 3종과 `putAvailability`의 `If-Match`(→ §5) |
| 현재 사용자 | `W/"<userId>:<version>"` | `getMe` |

- **조건부 GET**: `If-None-Match`를 쉼표로 나눠 `*`, 같은 태그, 또는 `W/`를 뗀 강한 형태 중 하나라도 맞으면 304와 `ETag`만 보낸다. 대부분의 GET이 이 규칙을 쓴다. 예외가 둘 있다. `getMe`는 `Cache-Control: private, no-store`와 `Vary: Cookie`를 단다. Google 통합 상태 GET은 연결된 동안 304를 내지 않는다(동기화가 버전 없이 상태를 바꾸기 때문).
- **실패**: 401 `unauthenticated`(쿠키 없음, 세션 없음·만료), 403 `forbidden`(CSRF), 428/400(헤더), 400(스키마), 404 `not_found`(경로 없음).
- **이식 시 주의**:
  - 인증·CSRF·헤더 검사가 본문 스키마 검증보다 먼저다. 그래서 세션이 없고 본문도 틀린 요청은 400이 아니라 401을 받는다.
  - `logout`은 CSRF를 요구하지만 `Idempotency-Key`는 요구하지 않는다. `login`은 인증·CSRF·멱등이 모두 없다.
  - 잘못된 JSON 본문·지원하지 않는 Content-Type·본문 한도 초과는 Fastify가 400/415/413 성격의 오류를 내지만, 오류 처리기가 이를 따로 다루지 않는다. 그래서 코드상 500 `internal_error`로 끝난다(§2.6). 이식할 때 이 동작을 그대로 둘지 정해야 한다.

### 2.5 멱등성과 아웃박스 (`runIdempotent`, `adapters/pg-idempotency-store.ts`)

- **위치**: `http/routes.ts`의 `runIdempotent`, `http/headers.ts`의 `requestHash`, `adapters/pg-idempotency-store.ts`, 테이블 `idempotency_record`, `outbox_event`.
- **책임**: 같은 키로 다시 보낸 변경 요청이 유스케이스를 두 번 실행하지 않게 하고, 저장된 응답을 그대로 재생한다.
- **데이터**: `idempotency_record`의 한 행 = (소유자, 키). 컬럼은 `route`(라우트 템플릿, 정보용), `request_hash`, `status`(`pending` | `completed`), `response`(JSON `{status, body, headers}`), `expires_at`이다. 유일 제약은 `(owner_id, key)`다.
- **요청 해시**: 메서드 + 경로(쿼리 문자열 제외, 요청이 보낸 원래 경로이므로 id 포함) + 본문(없으면 null)을 정규 JSON(§2.12)으로 만든 뒤 SHA-256 16진. `If-Match`를 비롯한 헤더는 넣지 않는다.
- **흐름**:
  1. 예약: 같은 키의 행이 없을 때만 `pending` 행을 넣는다(있으면 아무것도 쓰지 않는다). `expires_at`은 지금 + TTL(기본 24시간)이고, 이 시각은 완료 때 늘어나지 않는다. 충돌하면 기존 행을 읽고 다음 순서로 판정한다.
     - 만료된 행: 지우고 다시 시도한다(최대 4회; 계속 바뀌면 `pending`으로 본다).
     - 해시가 다름: `mismatch`. 같은 키를 다른 경로·메서드에 써도 해시가 달라 여기에 걸린다.
     - `completed`: `replay`.
     - 그 밖: `pending`.
  2. `mismatch`는 422 `idempotency_mismatch`, `pending`은 409 `idempotency_in_progress`와 `Retry-After: 1`. `replay`는 저장된 상태·헤더·본문을 그대로 보낸다(204나 본문 null이면 본문 없음).
  3. `reserved`면 유스케이스를 실행한다. 성공하면 한 PG 트랜잭션 안에서 행을 `completed`로 바꾸고, 결과가 가진 아웃박스 이벤트를 `outbox_event`에 넣는다(페이로드 `{taskId, version}`). 그다음 응답을 보낸다.
  4. 실패하면 오류를 문제 형태로 바꿔 본다. 도메인 오류, 계획 오류(`ConstraintViolationError`, `PlanConflictError`, `AvailabilityChangedError`), `DailyProblemError`, `ReplanSuppressedError`, `IntakeError`가 대상이다. 상태가 409 또는 422이고 일시적 경합(`IntakeError.transient`, 즉 `approval_in_progress`)이 아니면 problem+json 본문과 헤더(`Content-Type`, 인테이크 오류 헤더, `replan_suppressed`의 `Retry-After`)를 결과로 저장한다. 이때 아웃박스는 쓰지 않는다. 그 밖(400/401/403/412/428/429/5xx, 전송 계층 `ProblemError`, 알 수 없는 오류)은 예약 행을 지워 같은 키로 다시 시도할 수 있게 한다. 지우기가 실패하면 소유자·키·라우트만 경고 로그로 남기고 원래 오류를 던진다.
- **규칙·불변식**:
  - 키는 소유자 범위다. 다른 사용자가 같은 키를 써도 남의 응답을 받지 않는다.
  - 재생에는 `If-Match` 값이 영향을 주지 않는다(해시에 없음). 같은 키로 `If-Match`만 바꿔 보내면 처음 응답이 재생된다. 클라이언트는 조건이 바뀌는 재시도에 새 키를 써야 한다.
  - 쿼리 문자열도 해시에 없다. 쿼리만 다른 두 요청(예: Google 연결 해제의 `removeExported`)은 같은 요청으로 취급된다.
  - 재생 응답 본문의 `traceId`는 원래 요청의 id다. `x-trace-id` 헤더는 새 요청의 id다.
- **아웃박스**: `outbox_event`에는 이 완료 트랜잭션과 몇몇 저장소(계획 승인, 오늘, 재계획, 인테이크 승인)가 쓴다. 지금 코드에는 이 테이블을 읽는 소비자가 없다. 기록만 하는 테이블이다.
- **이식 시 주의**:
  - 유스케이스의 쓰기는 멱등 완료와 같은 트랜잭션이 아니다(작업 저장소가 Vikunja라 그럴 수 없다). 유스케이스가 끝난 뒤 완료 전에 프로세스가 죽으면, 부작용은 남고 키는 `pending`으로 남아 24시간 동안 409 `idempotency_in_progress`를 받는다. 완료 시점에 예약 행이 사라졌으면(이론상 만료 후 경합) 완료가 예외를 던지고 응답은 500이 된다.
  - 만료된 행은 같은 키가 다시 쓰일 때만 지운다. 정리 작업이 없어서 테이블이 계속 자란다.

### 2.6 오류 응답 (`http/problem.ts`, `app.ts`의 오류 처리기)

- **본문 형태**(Content-Type `application/problem+json`): `type`(항상 `about:blank`), `title`, `status`, `code`(계약의 안정 enum 21개), 선택 필드 `detail`, `errors[{path, message}]`(검증 문제; 경로가 비면 `/`), `violations`(계획 제약 위반 H1–H8, → §5), `traceId`(요청 id).
- **변환 규칙**(오류 처리기가 위에서부터 검사):

| 오류 | 상태 | `code` | 비고 |
|---|---|---|---|
| `AvailabilityChangedError` | 412 | `availability_changed` | |
| `ConstraintViolationError` | 422 | `constraint_violation` | `violations` 포함 |
| `PlanConflictError` | 409 | `illegal_transition` | |
| `ReplanSuppressedError` | 409 | `replan_suppressed` | `Retry-After`(초, 1 이상) |
| `DailyProblemError` | 자체 값 | 자체 값 | `active_session_exists`, `session_state_conflict`, `illegal_transition`, `proposal_state_conflict` 등 409 |
| `ProblemError`(전송 계층) | 자체 값 | 자체 값 | 헤더 포함 |
| `IntakeError` | 자체 값 | 자체 값 | 예: 503 `llm_unavailable`, 503 `budget_exceeded`, 409 `approval_in_progress`(→ §7) |
| `NotFoundError` | 404 | `not_found` | |
| `VersionConflictError` | 412 | `version_conflict` | |
| `ValidationFailedError` | 422 | `validation_failed` | `errors` 포함 |
| `ProviderUnavailableError` | 503 | `provider_unavailable` | |
| `DependencyCycleError` | 422 | `dependency_cycle` | |
| `IdempotencyMismatchError` | 422 | `idempotency_mismatch` | |
| 그 밖의 `DomainError`(예: `CursorInvalidatedError`) | 500 | `internal_error` | 상세는 일반 문구, 로그에 코드·이름·라우트·요청 id |
| Fastify 스키마 검증 오류 | 400 | `validation_failed` | Ajv 오류를 `errors`로 |
| `statusCode` 401 / 429 인 기타 오류 | 401 / 429 | `unauthenticated` / `rate_limited` | |
| 나머지 전부 | 500 | `internal_error` | 메시지는 로그에 남기지 않음 |

- **전송 계층 오류의 출처**: 세션 없음 401, CSRF 403, `If-Match` 누락 428 `version_conflict`, 헤더 형식 400, 멱등 422/409, 로그인 속도 제한 429 `rate_limited`, 잘못된 자격 증명 401, 세션의 사용자가 사라짐 401.
- **이식 시 주의**:
  - 412는 `version_conflict`(엔터티 버전)와 `availability_changed`(가용 시간 버전) 두 가지다. 428도 `version_conflict` 코드를 쓴다.
  - 도메인 오류의 `detail`에는 리소스 종류·id·버전 같은 메시지가 들어간다(예: "expected version 3 but found 4"). 사용자 글은 들어가지 않는다.
  - 429에는 `Retry-After`가 없다.

### 2.7 시간 제한, 긴 요청, 우아한 종료 (`app.ts`, `http/shutdown-context.ts`, `main.ts`)

- **수신 시간 제한**: Node HTTP 서버를 직접 만들어 요청 전체 수신 10 s, 헤더 수신 10 s, 검사 주기 1 s로 둔다. 느린 업로드나 끊긴 요청을 빨리 끊으려는 것이다. 처리기 실행 시간 자체에는 제한이 없다. 소켓 비활성 제한(기본 300 s)은 죽은 상대만 정리하는 장치로, 유효한 처리기가 공급자 재시도로 10 s 넘게 기다리는 것을 허용한다.
- **긴 AI 요청**:
  - 인테이크 AI 호출(생성 시 유형 감지, 답변·유형 확정·재개 시 분해)은 요청 안에서 끝까지 실행한다. 클라이언트가 연결을 끊어도 취소하지 않는다. 다시 접속한 클라이언트는 세션 GET을 폴링하거나 같은 키로 재전송한다. 한 요청의 서버 상한은 기본 270 s이고(분해 2 × 120 s + 10 s + 오버헤드 20 s), 소켓 비활성 제한 300 s가 그보다 커야 한다. 명시적 취소는 `:manual` 동작뿐이다(→ §7).
  - 자연어 읽기(`parseCommitments`, `parseTasks`)는 응답을 쓰기 전에 연결이 닫히면 취소하고, 종료 때도 취소한다.
- **종료 추적**(`installShutdownContext`):
  - 앱마다 `AbortController` 하나를 만든다. 모든 요청은 그 신호를 담은 비동기 컨텍스트(`runWithAbortSignal`)에서 실행된다. 그래서 Vikunja 클라이언트 같은 공급자 호출이 신호를 인자로 받지 않아도 종료를 알아챈다.
  - "진행 중 작업"은 처리기 promise로 센다. 클라이언트가 끊겨도 작업은 끝나지 않은 것으로 본다. 처리기가 시작되지 않은 요청(404, 검증·인증 실패, 본문 도중 끊김)은 응답·오류 훅이나 소켓 종료 때 정리한다.
  - 로그에는 라우트 템플릿(없으면 `unmatched`), 요청 id, 메서드만 남긴다.
- **종료 순서**(SIGTERM/SIGINT 첫 신호. 반복 신호는 무시):
  1. 새 연결 수신을 멈추고 유휴 연결을 닫는다. 완성된 요청이 남은 소켓은 그대로 둔다.
  2. 진행 중 작업이 끝나기를 배수 예산 12 s 동안 기다리고, 남은 시간 안에 응답 전송을 기다린다. 이때도 열린 응답마다 `forced shutdown closure` 경고를 남긴다.
  3. 앱 종료 신호를 abort한다. 공급자 재시도와 AI 호출이 멈춘다(인테이크는 실행을 `cancelled`, 세션을 `ai_interrupted`로 기록).
  4. 정리 예산(기본 2 s, 최대 2.5 s) 동안 DB가 살아 있는 상태로 복구 쓰기(재조정 표시, 멱등 예약 해제)를 기다린다.
  5. 모든 연결을 닫고 `app.close()`로 `onClose` 훅(작업 중지 등)을 실행한다. 남은 작업이 있으면 오류 로그를 쓰고 예외를 낸다.
  6. DB를 닫는다. 성공하면 종료 코드 0, 실패·미정리·15 s 절대 시한 초과면 1.
- **이식 시 주의**: `onClose` 훅이 처리기가 아직 쓰는 자원을 풀면 안 된다. 그래서 Fastify의 close는 처리기가 정리된 뒤에야 부른다. 배수 + 정리 + 여유(500 ms)는 15 s 안에 들어가야 한다.

### 2.8 인증, 세션, 사용자

**로그인·로그아웃 (`application/auth-service.ts`)**
- **기능**:
  - `login(email, password, ip)`: 이메일을 정규화(앞뒤 공백 제거, 소문자)한다. 속도 제한 키 `<ip>:<정규화 이메일>`로 한 번 소비하고, 넘으면 429. 사용자를 찾아 비밀번호를 검증한다. 사용자가 없으면 부팅 때 만든 더미 해시로 검증해서 응답 시간으로 계정 존재 여부가 드러나지 않게 한다. 실패는 401 `unauthenticated`. 성공하면 새 CSRF 토큰으로 세션을 만들고 쿠키 두 개를 설정해 204로 답한다.
  - `logout`: 세션 행을 지우고 쿠키를 지운다(204).
  - `me`: 사용자가 없으면 401.
  - `updateSettings`: 사용자 저장소에 위임한다.
- **규칙**:
  - 속도 제한은 자격 증명 확인보다 먼저다. 성공한 시도도 횟수에 들어간다.
  - 로그인해도 기존 세션은 무효화하지 않는다(여러 브라우저 허용).
  - 가입 경로는 없다. 사용자는 CLI로만 만든다.

**세션 비밀 (`application/session-tokens.ts`)**
- 세션 id와 CSRF 토큰은 각각 32바이트 난수의 base64url(패딩 없이 43자)이다. 서버는 둘 다 소문자 16진 SHA-256 다이제스트만 저장한다. 형식이 43자 base64url이 아닌 쿠키 값은 DB 조회 전에 거부한다. 다이제스트 비교는 모두 상수 시간이다. 원시 CSRF 토큰은 로그인 응답 쿠키와 브라우저에만 있다.

**세션 저장소 (`adapters/pg-session-store.ts`, `adapters/in-memory-session-store.ts`)**
- **데이터**: `auth_session`(`id_hash` 기본키, `user_id`(사용자 삭제 시 함께 삭제), `csrf_token_hash`, `created_at`, `last_seen_at`, `expires_at`). 시각은 모두 앱 시계에서 온다.
- **기능**: `create`, `get`, `touch`(만료를 지금 + TTL로 미룸), `delete`, `sweepExpired(limit=500)`(만료된 것부터 지움).
- **규칙**:
  - 만료는 14일 슬라이딩이다. PG 저장소는 마지막 기록 후 60 s 안이면 쓰지 않는다. 그래서 저장된 만료는 실제보다 최대 1분 이르다. 시계가 거꾸로 가면(음수 간격) 즉시 다시 기록한다.
  - 읽다가 만료된 행을 만나면 그 자리에서 지우고 null로 답한다. 갱신 쿼리도 "아직 만료 전" 조건을 단다. 로그아웃·정리·삭제와 경합하면 null이다.
  - 메모리 저장소는 같은 계약이지만 매 `touch`마다 갱신하고, 프로세스가 끝나면 세션도 사라진다.
- **이식 시 주의**: 쿠키의 `Max-Age`는 로그인 때 한 번만 설정되고 `touch`가 다시 보내지 않는다. 그래서 서버 쪽 만료가 미끄러져도 브라우저는 로그인 14일 뒤 쿠키를 버린다. 실제 수명은 둘 중 짧은 쪽이다.

**속도 제한 (`adapters/in-memory-login-rate-limiter.ts`)**
- 고정 창 방식이다. 키별로 `count`와 `resetAt`을 두고, 창이 지나면 새 창을 연다. 창 안에서 `limit`(5)를 넘는 6번째 시도부터 거부한다. 프로세스 메모리에만 있어서 재시작하면 초기화되고, 여러 프로세스가 공유하지 않는다. 오래된 키를 따로 치우지 않는다. `reset()`은 E2E 전용 경로만 부른다. `TRUST_PROXY`를 잘못 켜면 클라이언트가 IP를 위조해 제한을 피할 수 있다.

**비밀번호 해시 (`adapters/argon2-password-hasher.ts`)**
- `@node-rs/argon2`의 기본 파라미터로 argon2id를 쓴다. 해시 문자열은 표준 PHC 형식이라 파라미터가 해시 안에 들어 있다. 검증 중 예외(형식이 깨진 해시 등)는 false로 바꾼다.

**사용자 (`adapters/pg-user-repository.ts`, `application/user-service.ts`)**
- **데이터**: `user`(`email` 유일, `password_hash`, `time_zone` 기본 `UTC`, `locale` 기본 `en`, `settings` JSONB, `version`).
- **기능**:
  - `findByEmail`, `get`, `insert`(이메일 정규화).
  - `updateSettings(id, patch, expectedVersion)`: `time_zone`, `locale`, `settings.llm`을 바꾼다. `settings.llm`은 기존 객체에 얕게 합친다. 조건은 `version = expectedVersion`이고, 성공하면 `version + 1`. 실패할 때 행이 없으면 `NotFoundError`, 버전이 다르면 `VersionConflictError`(412).
  - `settings` 파싱은 `llm.consent`(`granted`, `at`, `provider`)와 `llm.budget`(`dailyUsd`, `monthlyUsd`)만 인정하고 모르는 키는 무시한다(의미는 → §7).
  - `UserService.create`는 프로젝트 저장소가 주어지면 인박스를 바로 만든다. CLI는 저장소를 주지 않으므로 인박스는 첫 사용 때 저장소가 만든다(→ §4).

**사용자 생성 CLI (`cli/create-user.ts`)**
- 사용법은 `create-user <email> [--time-zone <IANA>] [--locale <locale>]`이고 비밀번호는 표준 입력으로 받는다(끝의 줄바꿈 하나만 제거, 비면 거부). 시간대는 IANA 목록으로, locale은 2–35자 BCP-47 비슷한 형식으로 검증한다. `DATABASE_URL`이 필요하다. id는 UUIDv7이고, 성공하면 이메일과 id를 출력한다.
- `PROVIDER=vikunja`에서 쓰려면 Vikunja 사용자, `vikunja_owner_account` 행, 토큰 파일이 따로 있어야 한다. 로컬 설정 스크립트(`scripts/local/setup.mjs`)가 이것을 CLI와 함께 처리한다(→ §4).

**소유자 격리 원칙**
- 소유자 id는 언제나 세션에서 오고, 요청 본문·경로·쿼리에서는 받지 않는다.
- 모든 저장소 쿼리는 `owner_id`로 거른다. 0007 이후 테이블은 `(id, owner_id)` 복합 외래 키로 자식이 다른 소유자의 부모를 가리킬 수 없게 한다.
- 남의 리소스 id는 403이 아니라 404 `not_found`로 답한다(존재 여부를 드러내지 않음).
- 멱등 키, LLM 지출 장부, Vikunja 클라이언트·토큰, 가짜 LLM 시나리오 대상도 모두 소유자 단위다.

### 2.9 영속화: 마이그레이션 (`db/migrate.ts`, `migrations/`)

- **책임**: `migrations/NNNN_이름.sql`을 정확히 한 번씩, 번호 순서로 적용한다. 같은 이름의 `.down.sql`로 가장 최근 것 하나를 되돌린다.
- **기능**: `up`(기본, `db:migrate`)과 `down`(`db:rollback`). 둘 다 `DATABASE_URL`을 쓰고, 테스트용으로 스키마를 지정할 수 있다(그 스키마로 `search_path` 설정).
- **규칙·불변식**:
  - 실행 전체가 한 트랜잭션이고 `pg_advisory_xact_lock(5196100, 1)`로 직렬화한다. 대기 중인 마이그레이션은 모두 적용되거나 하나도 적용되지 않는다.
  - `schema_migrations`(`filename`, `sha256`, `down_sha256`, `applied_at`)에 up 파일과 down 파일의 체크섬을 기록한다. 적용된 파일의 up이나 down 내용이 바뀌거나 파일이 사라지면 실행을 거부한다. 적용된 파일은 고치지 않고 새 파일을 더한다.
  - 이미 적용된 최고 번호보다 낮은 번호의 새 파일은 거부한다(끼워 넣기 금지).
  - `down`은 한 번에 가장 최근 하나만 되돌린다. down 파일이 없으면 거부한다.
- **이식 시 주의**: 0002는 PostgreSQL 18의 내장 `uuidv7()`을 쓰고, 0007은 `btree_gist` 확장(`public`에 설치, 권한 필요)을 요구한다. 컬럼 기본값 `now()`는 일부 행(사용자, 멱등, 아웃박스의 `created_at` 등)에서 쓰인다. 업무 시각은 앱 시계가 넣는다.
- **마이그레이션 개요**(테이블 상세 → §4 및 각 담당 절):
  - `0001_init`: 공통 규약(앱이 주는 UUIDv7 기본키, 모든 사용자 데이터에 `owner_id`, UTC `timestamptz`, `version > 0`, `deleted_at` 소프트 삭제)과 `user`, `project`, `task`, `task_dependency`, `external_provider_mapping`, `idempotency_record`, `outbox_event`, `inbox_event`, `audit_event`, `job`. 현재 코드는 `external_provider_mapping`, `inbox_event`, `job`, `user.llm_consent`를 쓰지 않는다. `task`·`project`는 Vikunja 사용 시 계획용 식별·캐시 행이다.
  - `0002_inbox_project`: `project.kind`(`inbox` | `normal`)와 소유자당 살아 있는 인박스 하나라는 부분 유일 인덱스. 기존 사용자에게 인박스를 채우고 `task.project_id`를 NOT NULL로 만든다.
  - `0003_vikunja_durable_stores`: Vikunja 어댑터의 영속 저장소 `vikunja_mapping`, `vikunja_planner_fields`, `vikunja_change_journal`, `vikunja_journal_epoch`, `vikunja_owner_account`.
  - `0004_inbox_mapping_column`: Vikunja 매핑에 인박스 표시 전용 컬럼과 소유자당 하나의 유일 인덱스.
  - `0005_intake_estimation_agent`: `goal`, `task_template`, `task_type_fingerprint`, `intake_session`, `intake_answer`, `estimate`, `estimate_evidence`, `agent_run`, `agent_proposal`. AI 실행은 메타데이터만 저장하고 프롬프트·응답 글은 저장하지 않는다.
  - `0006_intake_approval`: 정확히 한 번의 초안 승인 장부 `intake_approval`, `intake_approval_step`.
  - `0007_planning_core`: `commitment_event`, `availability_rule`, `availability_exception`, `user_availability_version`(단조 증가 트리거), `plan`, `plan_candidate`, `plan_version`, `schedule_block`(겹침 금지 EXCLUDE), `schedule_approval`.
  - `0008_plan_api_persistence`: 가용 시간 버전 행에 `time_zone`과 `prefs`(일일 집중 상한, 휴식, 하루 시작·끝, 위험 수준).
  - `0009_today_sessions`: `work_session`(소유자당 활성 하나), `task_completion_review`, `estimation_feedback`, `notification`, `push_subscription`(암호문만), `export_job`.
  - `0010_daily_storage`: `today_proposal`과 `export_job.artifact`(bytea)·`content_type`, 크기 50 MB 상한 CHECK.
  - `0011_llm_spend`: 유료 LLM 호출의 소유자별 예약·정산 장부 `llm_spend`.
  - `0012_replanning`: `replan_proposal`(소유자·사유별 대기 하나), `replan_suppression`, 추정 피드백 제외 표시.
  - `0013_context_documents`: 노트 `context_document`(Markdown, 전문 검색 tsvector, AI 사용 동의 기본 false), `document_link`, `note_ai_usage`.
  - `0014_agent_run_cancelled`: `agent_run.status`에 `cancelled` 추가.
  - `0015_auth_sessions`: `auth_session`(다이제스트만 저장, 만료 인덱스).
  - `0016_google_calendar`: `commitment_event`의 `google` 출처와 외부 참조, `google_calendar_connection`(갱신 토큰은 AES-256-GCM 봉투로만), `google_calendar`, `calendar_day_event`, `google_export_mapping`.

### 2.10 백그라운드 작업 (`app.ts`, 각 `*-job.ts`, `adapters/vikunja/reconciler.ts`)

- **리더 잠금 `createPgSessionLeaderLock`**:
  - 작업 한 번마다 풀 밖의 전용 PG 연결을 연다. `pg_try_advisory_lock(key)`가 실패하면 그 회차를 건너뛴다(false). 성공하면 실행 함수에 "임대"를 준다. 임대에는 연결이 끊기면 abort되는 `signal`과, 연결이 살아 있는지 질의 한 번으로 직접 확인하는 `isLeader()`가 있다.
  - 끝나면 잠금을 풀고 연결을 닫는다. 연결을 닫으면 세션 잠금도 풀린다.
  - 잠금·해제·확인 쿼리와 연결 시도는 5 s 제한이다. 서버 쪽 TCP keepalive는 30 s / 10 s / 3회로 요청한다.
  - 트랜잭션 잠금을 쓰지 않는 이유: 작업이 외부 HTTP를 부르는 동안 트랜잭션을 열어 두면 안 되기 때문이다.
  - 연결 오류 이벤트는 로그를 남기고 작업을 중단시킬 뿐 프로세스를 죽이지 않는다.
- **공통 규칙**:
  - 리더 잠금은 `provider=vikunja`이고 `DATABASE_URL`이 있을 때 쓴다. `memory`에서는 잠금 없이 같은 프로세스의 재귀 타이머로 돈다.
  - 타이머는 `unref`라서 종료를 막지 않는다.
  - 이전 회차가 아직 실행 중이면 이번 회차를 건너뛴다.
  - 간격 작업은 부팅 직후 실행하지 않고 첫 간격 뒤에 시작한다. 세션 정리만 예외다.
  - 실패는 로그만 남기고 다음 회차에 다시 시도한다.
  - 종료 때 타이머를 멈추고 실행 중인 회차를 기다린다.

| 작업 | 시작 조건 | 주기 | 잠금 키 | 하는 일 (담당) |
|---|---|---|---|---|
| 고아 AI 실행 정리 | 부팅 때 한 번(백그라운드, 종료 시 최대 1 s 대기) | — | 없음 | 인테이크 AI 요청 상한(기본 270 s)보다 오래 `pending`인 실행은 `cancelled`, 진행 중으로 보이는 세션은 `ai_interrupted`로 (→ §7) |
| 세션 정리 `SessionSweepJob` | PG 세션일 때 | 부팅 직후 + 600 s | 없음(동시 실행 무해) | 만료된 `auth_session`을 오래된 것부터 최대 500행 삭제. 종료 시 최대 1 s 대기 |
| 알림 `NotificationJob` | 리더 잠금 또는 memory | 60 s | 5196102 | 10분 안에 시작하는 블록의 앱 내 알림 생성, DB 유일 제약으로 중복 방지 (→ §6) |
| 내보내기 정리 `ExportPurgeJob` | 리더 잠금 또는 memory | 300 s | 5196103 | 만료된 내보내기 결과물의 바이트를 비움 (§2.11) |
| 재계획 감지 `ReplanDetectionJob` | 리더 잠금일 때만 | 300 s | 5196104 | `ReplanService.runDetection(now)` (→ §6) |
| Google 동기화 `GoogleSyncJob` | Google 설정 + (리더 잠금 또는 memory) | `GOOGLE_SYNC_INTERVAL_MS`(300 s) | 5196105 | 연결된 소유자마다 가져오기 후 내보내기 (→ §8) |
| Vikunja 조정 `VikunjaReconciler` | vikunja이고 간격 > 0 | `VIKUNJA_RECONCILE_INTERVAL_MS`(300 s) | 5196101 | 소유자마다 전체 변경 스캔 `listChangedSince(owner, null)`. 소유자 사이마다 리더십 재확인 (→ §4) |
| Google 내보내기 촉발 | 지정 operation이 2xx로 끝난 뒤(`onResponse`) | 지연 3 s | — | 계획·오늘·재계획 승인, 약속 생성·수정·삭제 뒤 "OhMyDate" 캘린더 내보내기 예약. 응답을 바꾸거나 늦추지 않음 (→ §8) |

- **그 밖의 권고 잠금**(같은 키 공간; 의미는 담당 절): 마이그레이션 (5196100, 1). 소유자별 트랜잭션 잠금은 해시 키를 쓴다. LLM 지출 장부(소유자 id), 추정(`ohmydate.estimation:<owner>`), 재계획(`ohmydate.replan:<owner>`)이 있다. 인테이크 세션·승인 잠금은 세션별 해시 키다(→ §6, §7).
- **이식 시 주의**: 리더가 아닌 프로세스의 회차는 조용히 건너뛰어진다. `now`는 잠금을 얻기 전에 잡는다. 정리 작업이 없는 테이블(`idempotency_record`, `outbox_event`, `export_job` 행 자체)은 계속 자란다.

### 2.11 데이터 내보내기 (`application/export-service.ts`, `export-purge-job.ts`, `adapters/pg-export-store.ts`)

- **책임**: 소유자 한 명의 데이터를 JSON 파일 하나로 만들어 24시간 동안 내려받게 한다.
- **데이터**: `export_job`(`state` `queued` → `running` → `ready` | `failed`, `artifact` bytea, `content_type`, `size_bytes`, `expires_at`, `failure_code`, `artifact_key` = `export:<id>`).
- **기능**:
  - `start(owner)`(`createExport`, 멱등, 202 `{exportId}`): 행을 `queued`로 넣은 뒤 같은 요청 안에서 바로 실행한다. 202를 받을 때 이미 `ready`나 `failed`다. 실행 순서는 `running` 표시 → 결과물 생성 → `ready`(바이트, 크기, `expires_at` = 시작 시각 + 24시간, `completed_at`을 한 UPDATE로)이고, 예외가 나면 `failed`.
  - `get(owner, id)`: 없거나 남의 것이거나 만료면 404. 응답 DTO는 `id`, `state`, `createdAt`, `expiresAt?`, `sizeBytes?`, `failureReason?`이고, `ready`일 때만 `downloadUrl` = `<요청 프로토콜>://<Host 헤더>/api/v1/exports/<id>?download=1`을 넣는다. ETag는 본문 해시.
  - `download`(`?download=1`): `ready`이고 만료 전인 바이트만 준다. `Content-Disposition: attachment; filename="ohmydate-export-<id>.json"`, ETag 없음.
  - `purgeExpired(now)`: 만료된 행의 `artifact`와 `content_type`을 null로 만든다. 행은 남는다.
- **형식**: 2칸 들여쓰기 JSON. 최상위 키 순서는 `format`(`ohmydate-export`), `formatVersion`(1), `exportedAt`, `ownerId`, `tasks`, `projects`, `plans`(삭제되지 않은 계획과 그 `versions`, 각 버전의 `blocks`), `sessions`(`work_session`), `reviews`(`task_completion_review`, 메모 포함), `estimationFeedback`. 목록은 생성 시각 오름차순이다. 블록은 시작 시각, 버전은 `seq` 순이다.
- **포함하지 않는 것**: 노트, 약속, 가용 시간, 인테이크·템플릿·목표, 알림, 재계획 제안, 사용자 설정, Google 데이터.
- **규칙·불변식**:
  - 상한은 52,428,800바이트(50 MB)다. 섹션을 하나 붙일 때마다 실제 직렬화된 크기를 재고, 넘으면 다음 테이블을 읽기 전에 중단한다. 저장 직전에 한 번 더 확인하고, DB CHECK도 같은 상한이다.
  - 모든 쿼리는 소유자로 거른다.
  - `failureReason`은 예외 메시지의 앞 100자다(빈 경우 `export_failed`).
- **이식 시 주의**:
  - Vikunja 사용 시 `tasks`·`projects`는 계획 테이블의 식별·캐시 행이다. 계획·승인에 한 번이라도 쓰인 작업만, 처음 기록된 시점의 제목·상태로 들어간다. 프로젝트 제목이 `planner cache`일 수 있다. 완전한 작업 내보내기가 아니다.
  - 결과물 생성 중 프로세스가 죽으면 행이 `running`으로 영원히 남는다(복구 작업 없음).
  - `failed` 행은 만료가 없어 계속 조회된다.
  - `downloadUrl`은 클라이언트가 보낸 Host 헤더로 만든다.
  - 각 쿼리에 PG 문장 시간 제한(10 s)이 걸린다.

### 2.12 공통 포트와 정규 JSON (`application/ports.ts`, `application/canonical.ts`)

- **`ports.ts`의 포트**:
  - `AppRepositories`: `tasks`(`TaskRepository`), `projects`(`ProjectRepository`). 도메인 패키지 포트로, 구현은 Vikunja 어댑터 또는 메모리.
  - `UserRepository`: `findByEmail`, `get`, `insert`, `updateSettings`.
  - `PasswordHasher`: `hash`, `verify`.
  - `SessionStore`: `create`(원시 CSRF 토큰을 한 번만 돌려줌), `get`, `touch`, `delete`. `SessionRecord`의 `id`는 호출자가 준 원시 값이고 저장되지 않는다.
  - `LoginRateLimiter`: `consume`, `reset`.
  - `IdempotencyStore`: `reserve` → `reserved` | `replay` | `pending` | `mismatch`, `complete`(응답과 아웃박스를 한 번에), `release`.
  - 값 타입: `UserRecord`, `UserSettings`/`LlmUserSettings`, `OutboxEventInput`(`topic`, `taskId`, `version`), `StoredResponse`.
  - 시계와 id는 도메인 패키지의 `Clock.now(): Instant`, `IdGenerator.next(): Id`를 쓴다(§2.14).
- **`canonical.ts`**: 정규 JSON은 객체 키를 정렬하고, 값이 `undefined`인 키를 빼고, 배열 순서는 유지하고, 원시 값은 표준 JSON 문자열화를 따른다. `sha256Hex`는 UTF-8 SHA-256 16진이다. 이 둘이 요청 해시(§2.5)와 본문 ETag(§2.4)의 기반이다.
- **이식 시 주의**: 키 정렬은 주석과 달리 JavaScript 문자열 비교, 즉 UTF-16 코드 단위 순서다. BMP 밖 문자가 키에 있으면 코드 포인트 순서와 다를 수 있다. 다른 언어로 옮길 때 UTF-16 순서를 그대로 따라야 해시가 같아진다. 숫자 표기도 JavaScript의 수 → 문자열 규칙을 따른다.

### 2.13 로그와 개인정보 규칙

- **형식**: pino 구조화 JSON. 요청마다 Fastify 요청 id가 붙는다.
- **요청 직렬화**: 메서드, 경로(첫 `?`, `;`, `#` 앞까지), 허용 목록에 있는 쿼리 이름만(`cursor`, `date`, `from`, `limit`, `projectId`, `state`, `status`, `targetId`, `targetKind`, `taskId`, `to`; 정렬·중복 제거), 나머지 쿼리 개수, id를 남긴다. 쿼리 값은 어떤 것도 남기지 않는다(노트 검색어가 곧 노트 글이다). 응답은 상태 코드만 남긴다.
- **가림 경로**: 요청의 `authorization`, `cookie`, `x-csrf-token`, `set-cookie` 헤더, 응답의 `set-cookie`, 본문의 `password`, `csrf`, `cookie`, 최상위 `password`, `token`, Google OAuth 관련 키(`accessToken`, `refreshToken`, `access_token`, `refresh_token`, `clientSecret`, `client_secret`, `codeVerifier`, `code_verifier`)는 `[REDACTED]`로 바꾼다. 요청·응답 본문은 애초에 로그에 넣지 않는다.
- **오류 로그**: 처리되지 않은 오류는 `code`, 오류 클래스 이름, 라우트 템플릿(없으면 경로만), 요청 id만 남기고 메시지는 남기지 않는다. 종료 로그도 라우트 템플릿·요청 id·메서드만 남긴다. PG 오류는 코드와 메시지만 남기고 SQL과 매개변수는 남기지 않는다. 백그라운드 작업은 오류 메시지 또는 이름만 남긴다(재계획·Google·세션 정리는 이름만).
- **저장하지 않는 것**: 세션 id·CSRF 토큰 원문(다이제스트만), LLM 프롬프트·응답 글(실행 메타데이터만, → §7), LLM 키·게이트웨이 비밀·Google 비밀(부팅 때 읽어 메모리에만), push 구독 키(암호문만), Google 액세스 토큰(저장 안 함), 갱신 토큰(암호문만, → §8).
- **설정 오류 메시지**: 환경 변수 이름만 말하고 값·파일 내용은 말하지 않는다.
- **이식 시 주의**: 테스트용 `loggerInstance`를 주입하면 기본 가림·직렬화가 적용되지 않는다. 운영에서는 쓰지 않는다.

### 2.14 시간 처리

- **`Clock` 포트**: `now()`는 `Instant`를 돌려준다. `Instant`는 `Z`로 끝나는 ISO-8601 UTC 문자열이고(밀리초 3자리, `toISOString` 형태), 허용 범위는 1970-01-01 ~ 9999-12-31이다. 밀리초와의 변환은 `instantToEpochMs`/`epochMsToInstant`로 한다(정수 밀리초만 허용).
  - 실제 시계는 `main.ts`에 하나뿐이다. 서비스·저장소·작업은 모두 주입된 시계로 "지금"을 정한다. DB 시각(세션 만료, 멱등 만료, 내보내기 만료 등)도 앱 시계 값을 넣는다.
  - 예외: 종료 배수 계산(`main.ts`), CLI의 자체 시계, 일부 테이블의 `created_at` DB 기본값.
- **id**: UUIDv7. 같은 밀리초 안에서는 12비트 순번으로 단조 증가하고, 순번이 넘치면 밀리초를 하나 올린다. 시계가 뒤로 가면 마지막 밀리초를 유지한다. 나머지 62비트는 난수다.
- **시간대**:
  - 사용자 프로필 `user.time_zone`(기본 `UTC`)과 가용 시간 버전의 `time_zone`(0008, 기본 `UTC`)이 따로 있다. 어느 기능이 어느 쪽을 쓰는지는 담당 절이 정한다. 예를 들어 약속 읽기는 가용 시간 시간대를, 작업 읽기는 사용자 시간대를 먼저 쓴다(→ §5, §6, §7).
  - 유효한 시간대는 런타임의 `Intl` 목록에 `UTC`, `Etc/UTC`를 더한 집합이다. 요청 검증의 `iana-time-zone` 형식과 도메인 검사가 같은 집합을 쓴다. 오프셋 문자열은 받지 않는다.
  - 벽시계 계산(현지 날짜, 반복 규칙, 하루 경계)은 해당 모듈에서 Temporal(`temporal-polyfill`)로 한다. 결과는 언제나 UTC `Instant`로 저장한다.
- **이식 시 주의**:
  - 시간대 목록이 런타임의 tzdata에 묶여 있어 Node 버전에 따라 결과가 달라질 수 있다.
  - 저장된 세션 만료와 멱등 만료는 "앱 시계 기준"이다. 프로세스를 바꿀 때 시계가 어긋나면, 세션 저장소는 음수 간격을 보고 만료를 다시 잡는다.

---

## 3. API 계약 (operation 목록)

### 3.1 개요

- **위치**: 스키마는 `packages/contracts/src/*.ts`(TypeBox), 라우트 표는 `packages/contracts/src/routes.ts`의 `contractRoutes`, 생성물은 `packages/contracts/openapi.json`(OpenAPI 3.1). 서버 쪽 연결은 `services/api/src/http/routes.ts`(핸들러·헤더 검사·멱등 실행), `headers.ts`(태그 형식), `problem.ts`(오류 본문), `services/api/src/app.ts`(접두사·오류 처리기).
- **단일 기준**: TypeBox 스키마가 유일한 원본이다. `corepack pnpm --filter @ohmydate/contracts generate`가 `openapi.json`을 다시 쓰고, 웹은 그 파일에서 `apps/web/src/api/schema.d.ts`를 생성한다(`openapi-typescript`). CI의 `check:api-client`가 생성물과 커밋본이 다르면 실패한다. 서버는 같은 스키마 객체를 Fastify에 그대로 넘겨 요청(본문·경로·쿼리)과 응답을 검증한다.
- **개수**: 계약 operation은 **85개**다(`routes.ts`에서 `operationId:`를 세면 인터페이스 선언 한 줄이 더 잡혀 86이 된다). 계약 밖에서 함께 서빙되는 것은 Google OAuth 콜백 `GET /api/v1/integrations/google/callback`(§3.16), 접두사 밖의 `/healthz`·`/readyz`, 그리고 E2E 전용 설정에서만 생기는 `POST /api/v1/__e2e__/reset-login-rate-limit`이다.
- **기준 경로**: 모든 operation은 `/api/v1` 아래에 있다(`openapi.json`의 `servers`). 표의 경로는 이 접두사를 뺀 것이다.
- **동작 접미사**: 상태를 바꾸는 동작은 `POST <리소스>:<동작>`(예: `/tasks/{id}:complete`, `/today:shrink`, `/replan-proposals:request`)으로 표현한다. 콜론은 경로의 글자이고 별도 리소스가 아니다. 라우터에서 `{id}`가 `:complete`까지 삼키지 않게 해야 한다(TypeScript는 `toFastifyPath`가 `::` 이스케이프로 바꾼다).
- **형식**: 요청·응답 본문은 `application/json`, 오류는 `application/problem+json`. 예외는 `getExport`의 `?download=1` 응답(내려받기 파일, §3.12)과 콜백의 302. id는 모두 UUIDv7(소문자, `format: uuid` + v7 패턴) — 경로의 id가 형식에 맞지 않으면 404가 아니라 400 `validation_failed`다. 시각은 UTC ISO-8601(`format: date-time`), 지역 날짜는 `YYYY-MM-DD`, 지역 시각은 `HH:MM`(끝 시각은 `24:00` 허용), 시간대는 IANA 이름(사용자 정의 형식 `iana-time-zone`).
- **인증**(세부는 → §2): `login`만 공개다. 나머지는 세션 쿠키 `sid`가 필요하고(없거나 만료 401 `unauthenticated`), GET이 아닌 모든 operation(`logout` 포함)은 `X-CSRF-Token` 헤더가 `csrf` 쿠키·세션과 맞아야 한다(아니면 403 `forbidden`). 남의 리소스는 존재를 숨기고 404 `not_found`로 답한다.
- **추적**: 모든 응답에 `x-trace-id` 헤더가 붙고, 같은 값이 문제 본문의 `traceId`다.

헤더 규칙(약어는 아래 표들에서 그대로 쓴다; 검사 순서·멱등 저장 규칙은 → §2):

| 규칙 | 약어 | operation |
|---|---|---|
| 헤더 없음(공개, 쿠키·CSRF 없음) | — | `login` |
| 세션 + CSRF만 | CSRF | `logout` |
| `If-None-Match` 선택(맞으면 304) | INM? | GET 26개 전부 |
| `Idempotency-Key`(UUID)만 | IK | `createProject`, `createTask`, `parseTasks`, `createIntakeSession`, `createPlan`, `createCommitment`, `parseCommitments`, `createSession`, `createPushSubscription`, `createExport`, `requestReplanProposal`, `resetEstimation`, `createDocument`, `connectGoogleIntegration`, `syncGoogleIntegration` (15) |
| `If-Match: W/"<n>"` + `Idempotency-Key` | IM, IK | 나머지 38개: PATCH·DELETE 전부, `updateGoogleIntegrationSettings`(PUT), 기존 리소스 위의 `:동작`과 하위 리소스 추가, `acceptToday`·`shrinkToday`·`rescheduleToday` |
| `If-Match: W/"availability:<n>"` + `Idempotency-Key` | IMa, IK | `putAvailability`, `approvePlanCandidate`, `approveTodayProposal`, `approveReplanProposal` (4) |

- `If-Match`가 없으면 428(`code`는 `version_conflict`), 형식이 틀리면 400 `validation_failed`. `Idempotency-Key`가 없거나 UUID가 아니면 428을 선언한 operation에서도 400 `validation_failed`다.
- 멱등 기록의 요청 해시는 메서드 + 경로(쿼리 제외) + 정규화한 본문이다. 같은 키의 재요청은 저장된 응답(409·422 문제 포함)을 그대로 돌려주고, 처리 중이면 409 `idempotency_in_progress` + `Retry-After: 1`, 본문이 다르면 422 `idempotency_mismatch`(→ §2).

`If-Match`(IM)가 가리키는 버전이 리소스 자신의 `version`이 아닌 경우:

| operation | `If-Match`의 값 |
|---|---|
| `previewPlanCandidateEdit`, `regeneratePlan` | 계획의 `Plan.version` |
| `acceptToday`, `shrinkToday`, `rescheduleToday` | `Today.version`(= 활성 계획의 revision) |
| `createTaskDependency`, `promoteTaskDescription` | 할 일의 `Task.version` |
| `addDocumentLink`, `removeDocumentLink` | 노트의 `ContextDocument.version` |
| 인테이크의 모든 변경(초안 PATCH·승인 포함) | 인테이크 세션의 `IntakeSession.version` |
| `reviewSession` | 집중 세션의 `WorkSession.version` |
| `rejectReplanProposal` | 제안의 `ReplanProposal.version` |
| `updateGoogleIntegrationSettings`, `disconnectGoogleIntegration` | 연결의 `GoogleIntegration.version` |
| `updateMySettings` | `User.version`으로 만든 `W/"<n>"` — `getMe`의 ETag(`W/"<id>:<version>"`)가 아니다 |

### 3.2 공통 형태

**페이지**
- 목록 응답은 `{ items[], nextCursor }`이고 `nextCursor`는 문자열 또는 `null`(마지막 쪽). 요청은 `cursor`(1자 이상)와 `limit`(정수 1–100; `listScheduleBlocks`만 1–500)을 받는다. 쿼리의 `limit`만 문자열 → 수 변환을 하고 그 밖의 형 변환은 없다.
- 커서는 서버가 정하는 불투명 문자열이다. 클라이언트는 받은 그대로 되돌려 보낸다. 실제 형식(이식할 때 맞출 것): 집중 세션·알림·재계획 제안은 마지막 항목의 id(id 내림차순 = 최신 순), 약속은 마지막 id(id 오름차순), 블록은 `startAt`과 id를 `|`로 이은 것, 목표는 `createdAt`과 id를 `|`로 이은 것, 템플릿은 오프셋의 base64url, 할 일·프로젝트는 작업 제공자가 정한다.
- 기본 `limit`: 대부분 20, `listGoals` 50, `listScheduleBlocks` 100.
- 다음 쪽 판단: 대부분 `limit + 1`개를 읽어 더 있을 때만 커서를 준다. 예외로 `listCommitments`는 쪽이 꽉 차면 무조건 마지막 id를 준다(빈 마지막 쪽이 올 수 있다).
- 페이지가 없는 목록: `listCalendarDayEvents`(`items`만, 최대 2,000개). 계획·제안 안의 배열은 스키마의 `maxItems`로만 묶인다.

**ETag 종류**(모든 GET이 `ETag`를 보낸다; 변경 응답도 대개 새 `ETag`를 싣는다)

| 종류 | 형식 | 쓰는 곳 |
|---|---|---|
| 버전 태그 | `W/"<n>"` | 단건 리소스(할 일, 계획, 세션, 노트, 템플릿, 제안 등)와 `Today`. 같은 값을 다음 `If-Match`에 쓴다 |
| availability 태그 | `W/"availability:<n>"` | `getAvailability`·`putAvailability`의 응답. 사용자 전체에 하나뿐인 `availability_version`(가용 시간 PUT과 약속 생성·수정·삭제가 같은 트랜잭션에서 올린다) |
| 사용자 태그 | `W/"<userId>:<version>"` | `getMe`만 |
| 내용 태그 | `W/"<16자리 hex>"` | 목록·합성 응답(본문을 정규화한 JSON의 SHA-256 앞 16자). `If-None-Match` 전용이며 `If-Match`로 쓸 수 없다 |

- `If-None-Match`는 쉼표 목록, `*`, 약한 태그·강한 표기 어느 쪽이든 맞으면 304(본문 없음, 같은 `ETag`).
- `getEstimationProfile`의 내용 태그는 매번 바뀌는 `generatedAt`을 빼고 계산한다. `getGoogleIntegration`은 연결 상태(`connected`)일 때 304를 내지 않는다(§3.16).
- 새 `ETag`를 싣지 않는 성공 응답: `previewPlanCandidateEdit`, `reviewSession`, `resetEstimation`, `createExport`, 두 `:parse`, `connectGoogleIntegration`, `syncGoogleIntegration`, 204 응답 전부.

**문제 응답(problem+json)**
- 필드: `type`(항상 `about:blank`), `title`, `status`, `code`(아래 닫힌 목록), `detail`(선택 — 리소스 종류와 id 정도이고 사용자 글은 넣지 않는다), `errors[]`(선택, `{path, message}`), `violations[]`(선택, 최대 1,000개 — `constraint_violation`에만), `traceId`(선택).
- `errors[].path`: 스키마 오류는 JSON 포인터(`/title`, 최상위·필수 필드 누락은 `/`), 도메인 오류도 대개 포인터(`/blocks/3`, `/editedBlocks/0`, `/to`, `/cursor`)지만 `updateProject`처럼 슬래시 없는 필드 이름(`archived`, `title`)을 쓰는 곳이 있다. 클라이언트는 `message` 문구에 기대지 않는다.
- 400은 요청 형태(스키마·헤더 형식), 422는 형태는 맞지만 도메인 규칙 위반이다.
- `violations[]` 원소: `code`(`H1`–`H8`), `taskId`?, `message`(영어, 로그용, ≤500), `messageCode`?(닫힌 목록), `params`?(소문자 시작 이름 → 수 또는 공백·따옴표 없는 토큰, 최대 12개). H 코드의 뜻: H1 겹침(같은 작업·작업끼리·약속·기존 활성 블록), H2 가용 시간 밖, H3 의존 순서, H4 시작 가능 시각·마감·마감 버퍼, H5 분할 불가·세션 길이 경계, H6 하루 집중 한도·휴식, H7 부족분·과배정, H8 입력 자체의 결함(시간대·범위·시각·격자). `h1_active_block_overlap`은 스케줄러가 아니라 API가 승인 경합에서 낸다. 범위·작업 범위 밖 블록(H0)은 위반이 아니라 422 `validation_failed`로 온다.

**문제 `code` 전체**(21개)

| `code` | 상태 | 뜻 |
|---|---|---|
| `validation_failed` | 400 / 422 | 400 = 스키마·헤더 형식 위반, 422 = 도메인 검증 실패(`errors[]`) |
| `version_conflict` | 412 / 428 | 412 = `If-Match`가 낡음, 428 = `If-Match` 없음 |
| `availability_changed` | 412 | availability 태그가 현재 `availability_version`과 다름(승인·가용 시간 PUT) |
| `constraint_violation` | 422 | 승인하려는 일정이 H1–H8을 어김(`violations[]`) |
| `idempotency_mismatch` | 422 | 같은 `Idempotency-Key`를 다른 요청에 다시 씀 |
| `provider_unavailable` | 503 | 외부 제공자(작업 제공자 Vikunja, Google)에 닿지 못함, 또는 인테이크 승인의 작업 생성 실패 |
| `llm_unavailable` | 503 | AI 제공자 없음·동의 없음·시간 초과·취소 |
| `budget_exceeded` | 503 | AI 일·월 예산 소진 |
| `dependency_cycle` | 422 | 의존 관계가 순환을 만든다 |
| `illegal_transition` | 409 | 지금 상태에서 허용되지 않는 동작(인테이크 상태, 계획 경합, 만료·승인된 오늘 제안, 시작된 블록 잠금, Google 상태, 가져온 약속 수정, 이미 옮긴 설명 등) |
| `approval_in_progress` | 409 | 같은 인테이크 초안의 승인이 이미 진행 중(일시적이면 `Retry-After`가 붙고 멱등 기록을 남기지 않는다) |
| `not_found` | 404 | 없는 id, 남의 리소스, 없는 경로 |
| `forbidden` | 403 | CSRF 검사 실패 |
| `rate_limited` | 429 | 로그인 시도 한도 초과 |
| `unauthenticated` | 401 | 세션 없음·만료, 로그인 자격 불일치 |
| `idempotency_in_progress` | 409 | 같은 키의 요청이 아직 처리 중(`Retry-After: 1`) |
| `active_session_exists` | 409 | 활성 집중 세션이 이미 있음(소유자당 하나) |
| `session_state_conflict` | 409 | 집중 세션 상태에서 허용되지 않는 전이 |
| `replan_suppressed` | 409 | 재계획 요청이 24시간 억제 중이거나 하루 한도(2건)에 닿음(`Retry-After` 초) |
| `proposal_state_conflict` | 409 | 재계획 제안이 대기(`pending`)가 아니거나 기준 계획이 바뀜 |
| `internal_error` | 500 | 예상하지 못한 오류 |

### 3.3 인증·내 정보

업무 규칙: 로그인·세션은 → §2.8, AI 동의·예산 설정은 → §7.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `login` | POST `/auth/login` | 세션 쿠키 발급 | `email`(≤320), `password`(1–1024) | 본문 없음 + 쿠키 | — | 204 / 400 401 429 |
| `logout` | POST `/auth/logout` | 현재 세션 삭제, 쿠키 지움 | — | 본문 없음 | CSRF | 204 / 401 403 |
| `getMe` | GET `/me` | 내 계정·설정 | — | `User` | INM? | 200 304 / 400 401 |
| `updateMySettings` | PATCH `/me/settings` | 시간대·로캘·AI 동의·예산 | `timeZone`, `locale`(2–35자), `llm.consent.granted`, `llm.budget.dailyUsd`·`monthlyUsd`(≥0) | `User` | IM, IK | 200 / 400 401 403 409 412 422 428 |

- `login`은 멱등 키가 없고 `sid`(HttpOnly)와 `csrf`(스크립트가 읽는다) 두 쿠키를 심는다. 한도는 IP+정규화한 이메일마다 60초에 5회(`Retry-After` 없음).
- `getMe`는 `Cache-Control: private, no-store`와 `Vary: Cookie`를 붙인다.
- `User`의 읽기 전용: `id`, `email`, `version`, 시각들, `llmProvider`(`fake`|`deepseek` — 동의 대화상자는 `deepseek`일 때만 필요), `llm.consent.at`·`provider`(동의 패치 때 서버가 지금 시각과 현재 제공자를 찍는다).
- 예산 패치에서 빠진 한도는 기존 값, 그것도 없으면 서버 설정의 기본값으로 채운다. 받아들인 패치는 비어 있어도 버전이 오른다.

### 3.4 프로젝트(폴더)

업무 규칙: → §4.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `listProjects` | GET `/projects` | 프로젝트 목록 | `cursor`, `limit` | `PageProject` | INM? | 200 304 / 400 401 422 |
| `createProject` | POST `/projects` | 일반 프로젝트 만들기 | `title`(1–200) | `Project` | IK | 201 / 400 401 403 409 422 |
| `updateProject` | PATCH `/projects/{id}` | 이름 바꾸기·보관·되살리기 | `title`?, `archived`? | `Project` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |

- `kind`(`inbox`|`normal`)는 읽기 전용이다. Inbox는 소유자당 하나이고, `projectId` 없이 할 일을 만들면 서버가 Inbox를 확보해 넣는다.
- 삭제 operation은 없다. Inbox 보관은 422(`errors[].path` = `archived`), 보관된 프로젝트는 같은 패치에서 `archived: false`로 되살릴 때만 이름을 바꿀 수 있다(아니면 422, path `title`). 빈 본문은 200으로 현재 상태와 현재 ETag를 그대로 준다. 보관은 안의 할 일을 옮기거나 지우지 않는다.

### 3.5 할 일

업무 규칙: → §4.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `listTasks` | GET `/tasks` | 할 일 목록 | `projectId`, `status`, `cursor`, `limit` | `PageTask` | INM? | 200 304 / 400 401 422 503 |
| `createTask` | POST `/tasks` | 할 일 만들기 | `title`(1–200), `projectId`, `description`(≤20,000), `status`, `dueAt`, `splittable`, `session`, `priority`(1–4), `dependsOn[]` | `Task` | IK | 201 / 400 401 403 404 409 422 503 |
| `getTask` | GET `/tasks/{id}` | 할 일 하나 | — | `Task` | INM? | 200 304 / 400 401 404 503 |
| `updateTask` | PATCH `/tasks/{id}` | 부분 수정 | 만들기 필드 전부 선택 | `Task` | IM, IK | 200 / 400 401 403 404 409 412 422 428 503 |
| `completeTask` | POST `/tasks/{id}:complete` | 완료 처리 | — | `Task` | IM, IK | 200 / 400 401 403 404 409 412 422 428 503 |
| `deleteTask` | DELETE `/tasks/{id}` | 소프트 삭제 | — | 본문 없음 | IM, IK | 204 / 400 401 403 404 409 412 422 428 503 |
| `createTaskDependency` | POST `/tasks/{id}/dependencies` | 선행 작업 하나 추가 | `dependsOnTaskId` | `TaskDependency` | IM, IK | 201 / 400 401 403 404 409 412 422 428 503 |

- 만들기 기본값: `status` `todo`, `priority` 2, `splittable` false, `dependsOn` `[]`. `status`는 `todo`|`in_progress`|`done`. `session`은 `{minMinutes, maxMinutes}`(각 1–1440).
- PATCH에서 `description`·`dueAt`·`session`은 `null`로 지운다. `dependsOn`은 목록 전체를 바꾼다. 순환이 생기면 422 `dependency_cycle`.
- 읽기 전용: `id`, `ownerId`, `version`, `createdAt`, `updatedAt`, `deletedAt`, `external[]`(`provider` = `vikunja`, `externalId`).
- 이미 끝난 할 일에 `:complete`는 200이고 버전이 그대로다.
- 503 `provider_unavailable`은 작업 저장소가 외부 제공자(`PROVIDER=vikunja`)일 때 그쪽에 닿지 못한 경우다. 메모리 제공자에서는 나오지 않는다.
- `createTaskDependency`의 응답 `ETag`는 바뀐 할 일의 새 버전이다.

### 3.6 계획 세우기(인테이크)·템플릿·목표

업무 규칙: → §7(인테이크·템플릿), 목표는 → §5.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `createIntakeSession` | POST `/intake-sessions` | 인터뷰 시작(유형 판별 포함) | `input.title`(1–200) + 선택 입력, `goalId`? | `IntakeSession` | IK | 201 / 400 401 403 409 422 |
| `getIntakeSession` | GET `/intake-sessions/{id}` | 세션 읽기(이어하기) | — | `IntakeSession` | INM? | 200 304 / 400 401 404 |
| `answerIntakeQuestions` | POST `/intake-sessions/{id}/answers` | 질문에 답하기 | `answers[]`(1–5) | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 503 |
| `confirmIntakeType` | POST `/intake-sessions/{id}/type-confirmation` | 비슷한 유형 확인·거절 | `similar` + `templateId` | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 503 |
| `getIntakeDraft` | GET `/intake-sessions/{id}/draft` | 분해 초안 읽기 | — | `DecompositionDraft` | INM? | 200 304 / 400 401 404 |
| `updateIntakeDraft` | PATCH `/intake-sessions/{id}/draft` | 초안 고치기 | `steps[]`, `assumptions[]`, `questionsRemaining[]` | `DecompositionDraft` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `approveIntakeDraft` | POST `/intake-sessions/{id}/draft:approve` | 초안 승인 → 할 일 생성 | — | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 503 |
| `pauseIntakeSession` | POST `/intake-sessions/{id}:pause` | 멈춤(`needs_input`) | — | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `resumeIntakeSession` | POST `/intake-sessions/{id}:resume` | 이전 상태로 재개 | — | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `cancelIntakeSession` | POST `/intake-sessions/{id}:cancel` | 취소 | — | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `enterManualIntakeMode` | POST `/intake-sessions/{id}:manual` | 수동 모드로 전환 | — | `IntakeSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `listTaskTemplates` | GET `/templates` | 템플릿 검색 | `query`(≤200), `cursor`, `limit` | `PageTaskTemplate` | INM? | 200 304 / 400 401 422 |
| `getTaskTemplate` | GET `/templates/{id}` | 템플릿 하나 | — | `TaskTemplate` | INM? | 200 304 / 400 401 404 |
| `listGoals` | GET `/goals` | 목표와 승인된 할 일 id | `cursor`, `limit` | `GoalPage` | INM? | 200 304 / 400 401 422 |

- 상태(`state`): `created`, `type_detection`, `clarification`, `needs_input`, `decomposition`, `feasibility_check`, `plan_proposals`, `awaiting_approval`, `scheduled`, `cancelled`, `failed`. 전이 규칙은 인테이크 절에 있다. 허용되지 않는 동작은 409 `illegal_transition`.
- `IntakeInput`: `title`만 필수, 그 밖은 `description`(≤4,000), `deliverable`(≤2,000), `dueAt`, `estimatedScope`(`small`|`medium`|`large`), `currentProgress`(0–1 수 또는 ≤100자 글), `availabilityConfirmed`, `prerequisites`, `priority`(1–4), `maxFocusMinutes`(5–1,440), `reviewNeeded`. 모르는 필드는 400. 인터뷰가 채우려는 필수 항목은 `deliverable`, `dueAt`, `estimatedScope`, `currentProgress`, `availabilityConfirmed`.
- 답(`answers[]`)은 `action`으로 갈린다: `answer`는 `value`가 필수, `skip`·`idk`는 `value`가 있으면 안 된다. `questionKey`는 위 입력 필드 이름 중 하나. 한 번에 최대 5개.
- `confirmIntakeType` 본문은 `{similar: true, templateId}` 또는 `{similar: false}` 둘 중 하나다.
- 초안: `steps` 1–12개, `key`는 `s` + 숫자 한두 자리, `title` ≤120, `deliverable`·`doneCriteria` ≤300, `kind`(`prep`|`work`|`review`|`buffer`), `estimate.p50Minutes` 5–2,400, `p90Minutes` 5–4,800, `dependsOn`은 같은 초안의 key. `questionsRemaining` ≤5. `evidence[]`(노트 근거, ≤12)는 서버만 쓰고 PATCH로 넣을 수 없다.
- `goalId` 생략 → 입력 제목으로 새 목표를 만든다. 주어졌는데 내 목표가 아니면 422(`/goalId`). `getIntakeDraft`는 초안이 아직 없으면 404이고, 그 `ETag`는 세션 버전이다.
- `createIntakeSession`은 `Location: /api/v1/intake-sessions/<id>`를 붙이는 유일한 operation이다.
- AI 대기: 만들기(유형 판별)·답하기·유형 확인·재개(분해 재시도)는 AI 호출이 끝날 때까지, 승인은 할 일 생성(작업 제공자 호출)이 끝날 때까지 요청이 열린 채 기다린다(긴 동기 요청이며 롱폴링·푸시는 없다). 그동안 같은 키의 재요청은 409 `idempotency_in_progress`. 연결이 끊겨도 호출은 취소되지 않는다. 취소는 `:manual`만 한다. 다른 탭은 `getIntakeSession`으로 상태를 읽는다.
- AI 실패의 모양: `createIntakeSession`은 AI가 실패해도 201이고 `manual: true`와 `error{code, message}`(`llm_unavailable`, `budget_exceeded`, `ai_interrupted`, `ai_cancelled` 등)를 싣는다(그래서 503을 선언하지 않는다). 나머지 AI 단계는 503(`llm_unavailable`, `budget_exceeded`; 승인의 작업 생성 실패는 `provider_unavailable`)을 낼 수 있다. 서버 재시작으로 끊긴 호출은 세션 `error.code = ai_interrupted`가 되고 `:resume`이 다시 부른다(새 비용). `getIntakeSession`은 고아가 된 호출을 발견하면 그 표시를 쓰는 부수효과가 있다.
- 같은 초안의 동시 승인은 409 `approval_in_progress`. 앞선 승인이 아직 제공자 호출 중일 수 있으면 `Retry-After`가 붙고 멱등 기록이 남지 않아 같은 키로 다시 시도할 수 있다.
- `TaskTemplate`: `source`(`user`|`system`), `confidence` 0–1, `stats`(`sampleCount`, `meanRatio`, `p90Ratio`), `steps`는 초안 단계와 같은 모양. 템플릿을 만들거나 고치는 operation은 없고, 서버 코드에도 `task_template`에 행을 넣는 경로가 없다(테스트 픽스처만 넣는다) — 읽기 전용 카탈로그다.
- `GoalSummary`: `status`(`active`|`completed`|`archived`), `taskIds`는 그 목표의 승인이 만든 할 일을 단계 순서로 — `{goalId}` 계획 범위가 가리키는 집합과 같다. 나중에 지운 할 일의 id가 남을 수 있다. 최신 순(`createdAt`, id 내림차순).

### 3.7 계획·블록

업무 규칙: → §5.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `createPlan` | POST `/plans` | 일정안(최대 3개) 생성 | `scope`, `horizon{start,end}`, `policies[]`? | `Plan` | IK | 201 / 400 401 403 422 |
| `getPlan` | GET `/plans/{id}` | 계획·일정안·지표 읽기 | — | `Plan` | INM? | 200 304 / 400 401 404 |
| `previewPlanCandidateEdit` | POST `/plans/{id}/candidates/{cid}:preview-edit` | 고친 일정안 검증(부수효과 없음) | `blocks[]`(≤5,000) | `PreviewEditResponse` | IM, IK | 200 / 400 401 403 404 412 422 428 |
| `approvePlanCandidate` | POST `/plans/{id}/candidates/{cid}:approve` | 일정안을 새 계획 버전으로 확정 | `editedBlocks[]`? | `PlanVersion` | IMa, IK | 201 / 400 401 403 404 409 412 422 428 503 |
| `regeneratePlan` | POST `/plans/{id}:regenerate` | 일정안 다시 생성 | — | `Plan` | IM, IK | 201 / 400 401 403 404 409 412 422 428 |
| `listScheduleBlocks` | GET `/schedule-blocks` | 기간과 겹치는 확정 블록 | `from`, `to`(필수), `cursor`, `limit`(1–500) | `ScheduleBlockPage` | INM? | 200 304 / 400 401 422 |
| `lockScheduleBlock` | POST `/schedule-blocks/{id}:lock` | 미래 블록 잠금 | — | `ScheduleBlock` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `unlockScheduleBlock` | POST `/schedule-blocks/{id}:unlock` | 잠금 풀기 | — | `ScheduleBlock` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |

- `scope`는 `{goalId}` 또는 `{taskIds[]}`(1–100개) 중 하나. `policies`는 `front_loaded`|`balanced`|`focus_blocked`에서 1–3개, 중복 없음; 생략하면 셋 다. `horizon`은 최대 366일. 클라이언트는 스케줄러 입력을 보내지 않는다 — 서버가 할 일·가용 시간·약속에서 조립한다.
- `Plan`: `status`(`draft`|`active`|`superseded`), `availabilityVersion`(생성 때 본 값), `currentVersionId`?, `horizon`, `timeZone`, `candidates[]`. 일정안: `policy`, `blocks[]`(`taskId`, `startAt`, `endAt`), `metrics`, `feasible`, `deficitMin`, `capacityDeficitMin`, `explanation[]`(영어, 로그·예전 행용) + `explanationItems[]`(같은 순서의 `{code, params}`), `diversityNote`(+`diversityNoteItems`), `generatorVersion`, `inputHash`. `metrics.minSlackMin`은 부호 있고 소수일 수 있다 — 반올림·자르기 금지.
- 미리보기: 위반은 422가 아니라 200 응답의 `violations[]`로 온다. 계획 범위·작업 범위 밖 블록은 422 `validation_failed`(`/blocks/<i>`). 낡은 계획 버전은 412.
- 승인: `If-Match`는 사용자 전체의 availability 태그다. 그동안 가용 시간이나 약속이 바뀌었으면 412 `availability_changed` → `regeneratePlan` 후 다시 고른다. 범위 밖 블록은 422 `validation_failed`(`/editedBlocks/<i>`), 스케줄 위반은 422 `constraint_violation`, 다른 승인과 경합하면 409 `illegal_transition`. `PlanVersion`: `seq`, `candidateId`?, `createdBy`(`user`|`replan`), `availabilityVersion`, `blocks[]`(`ScheduleBlock`).
- 다시 생성은 계획에 저장된 원래 범위·시간대로 돈다(응답의 `horizon`·`timeZone`은 그대로).
- 블록 목록: `[from, to)`와 겹치는 소유자의 확정 블록 중 `superseded`가 아닌 것(삭제되지 않은 모든 계획의 것), `startAt`·id 순. 범위는 양수이고 366일 이하(아니면 422).
- 잠금·풀기: `If-Match`는 블록 버전. 시작 전(`startAt >= now`)인 활성 계획의 `planned` 블록만 가능하고 아니면 409 `illegal_transition`. 시각은 바뀌지 않는다. 바뀌면 블록 버전과 계획 revision(= `Today.version`)이 함께 올라 그 revision에 묶인 오늘 동작·미리보기·오늘 제안은 412/409가 된다. 이미 원하는 상태면 그대로 돌려준다. 잠긴 블록은 재계획·다시 생성·오늘 동작이 옮기지 않는다.
- `ScheduleBlock.status`: `planned`, `done`, `skipped`, `moved`, `superseded`.

### 3.8 가용 시간·약속·종일 일정

업무 규칙: 가용 시간·약속·반복은 → §5, 종일 일정의 내용(구글)은 → §8.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `getAvailability` | GET `/availability` | 주간 창·예외·선호 읽기 | — | `Availability` | INM? | 200 304 / 400 401 |
| `putAvailability` | PUT `/availability` | 전체 교체(버전 +1) | `timeZone`, `rules[]`, `exceptions[]`, `prefs` | `Availability` | IMa, IK | 200 / 400 401 403 409 412 422 428 |
| `listCommitments` | GET `/commitments` | 기간 안 약속과 전개된 발생 | `from`, `to`(필수), `cursor`, `limit` | `CommitmentPage` | INM? | 200 304 / 400 401 422 |
| `createCommitment` | POST `/commitments` | 고정 약속 만들기 | `title`(1–200), `startAt`, `endAt`, `timeZone`, `rrule`?, `source`? | `Commitment` | IK | 201 / 400 401 403 422 |
| `updateCommitment` | PATCH `/commitments/{id}` | 약속 고치기 | 만들기 필드 전부 선택, `rrule: null`로 반복 해제 | `Commitment` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `deleteCommitment` | DELETE `/commitments/{id}` | 소프트 삭제 | — | 본문 없음 | IM, IK | 204 / 400 401 403 404 409 412 422 428 |
| `listCalendarDayEvents` | GET `/calendar-day-events` | 가져온 종일 일정 | `from`, `to`(지역 날짜, 필수) | `CalendarDayEventPage` | INM? | 200 304 / 400 401 422 |

- `rules[]`(≤50): `weekday` 1–7(ISO, 월요일 = 1), `startLocal`, `endLocal`(`24:00` 가능), `kind`(`work`|`focus`). `exceptions[]`(≤400): `date`, `kind`(`off`|`extra`), 선택 `startLocal`·`endLocal`. `prefs`: `maxDailyFocusMin`, `breakAfterMin`, `breakMin`(각 0–100,000분), `dayStartLocal`, `dayEndLocal`, `riskLevel`(`p50`|`p90`). PUT의 `version`은 본문이 아니라 `If-Match`에서 온다. 아무것도 정하지 않았으면 version 1과 기본값을 준다.
- **약속을 만들거나 고치거나 지우면 `availability_version`이 같은 트랜잭션에서 오른다.** 그 뒤의 계획·오늘·재계획 승인은 새 태그를 써야 한다(아니면 412 `availability_changed`).
- `rrule`: 5–500자, `FREQ=`로 시작하는 RFC 5545 부분집합. 서버가 전개하며 한 조회의 기간은 366일, 발생은 모두 합쳐 2,000개까지(넘으면 422, `/to`). 규칙 있는 약속은 기간에 발생이 없어도 `occurrences: []`로 나온다.
- `source`: `manual`|`caldav`|`vikunja`|`google`. 클라이언트는 `google`을 쓸 수 없다. `google` 약속은 수정·삭제가 409 `illegal_transition`(Google 연동이 가져온 것).
- 종일 일정: `from`·`to` 모두 포함, 최대 92일 차이(아니면 422). 응답의 `endDate`는 Google처럼 배타적. 시간을 막지 않고 약속도 아니다. `startDate` 순, 페이지 없음, 최대 2,000개. `source`는 항상 `google`, `calendarName`은 목록에서 사라진 달력이면 `null`.

### 3.9 오늘

업무 규칙: → §6.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `getToday` | GET `/today` | 그날의 블록·여유·위험 | `date`(지역 날짜, 필수) | `Today` | INM? | 200 304 / 400 401 422 |
| `acceptToday` | POST `/today:accept` | 오늘 추천 수락 | `date`, `blockIds[]`?(1–3) | `Today` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `shrinkToday` | POST `/today:shrink` | 블록 줄이기 제안 | `date`, `blockId`, `targetMin`(1–100,000) | `TodayProposal` | IM, IK | 201 / 400 401 403 404 409 412 422 428 |
| `rescheduleToday` | POST `/today:reschedule` | 블록 옮기기 제안 | `date`, `blockIds[]`(1–50), `toDate`? | `TodayProposal` | IM, IK | 201 / 400 401 403 404 409 412 422 428 |
| `approveTodayProposal` | POST `/today/proposals/{id}:approve` | 제안 적용 → 새 계획 버전 | — | `PlanVersion` | IMa, IK | 201 / 400 401 403 404 409 412 422 428 |

- `Today`: `date`, `timeZone`(활성 계획의 것, 없으면 가용 시간의 것), `blocks[]`(그날 시작하는 활성 계획 블록 중 시작 순 앞의 최대 3개; `id`, `taskId`, `title`, `startAt`, `endAt`, `status`), `slackMin`(부호 있는 정수, 음수 = 마감 위험), `risk{level: low|medium|high, reasons[] ≤20}`, `version`. 활성 계획이 없으면 빈 블록·`slackMin` 0·`low`·version 1.
- `risk.reasons`는 번역용 토큰이다: `task_overdue:<taskId>`, `negative_slack:<분>`, `daily_focus_cap_exceeded:<분>`.
- `acceptToday`는 지금 구현에서 `If-Match`가 현재 revision과 같은지만 보고 `Today`를 그대로 돌려준다 — 아무것도 저장하지 않고 `blockIds`도 읽지 않는다.
- 줄이기·옮기기는 아무것도 적용하지 않고 제안만 만든다. 제안은 기준 계획 버전(`basePlanVersionId`)과 그때의 `availabilityVersion`을 저장하고 24시간 뒤 만료된다(`expiresAt`). `toDate`를 빼면 같은 날 안에서 다시 배치한다. 잠긴 블록·시작한 블록·활성 계획 밖 블록은 422(`/blockIds`).
- 적용: 만료·이미 승인·활성 계획이나 그 버전이 바뀜 → 409 `illegal_transition`, availability 태그가 제안의 값이나 현재 값과 다름 → 412 `availability_changed`. 한 트랜잭션에서 다시 검증하고 이전 블록을 대체한다.

### 3.10 집중 세션

업무 규칙: → §6.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `createSession` | POST `/sessions` | 집중 시작 | `taskId`, `blockId`?, `clientStartedAt`, `clientId`(1–200) | `WorkSession` | IK | 201 / 400 401 403 404 409 422 |
| `getSession` | GET `/sessions/{id}` | 세션 하나 | — | `WorkSession` | INM? | 200 304 / 400 401 404 |
| `listSessions` | GET `/sessions` | 세션 목록 | `state`, `cursor`, `limit` | `WorkSessionPage` | INM? | 200 304 / 400 401 422 |
| `pauseSession` | POST `/sessions/{id}:pause` | 일시정지 | `clientAt` | `WorkSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `resumeSession` | POST `/sessions/{id}:resume` | 재개 | `clientAt` | `WorkSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `completeSession` | POST `/sessions/{id}:complete` | 완료 | `clientAt` | `WorkSession` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `reviewSession` | POST `/sessions/{id}/review` | 끝난 뒤 회고 | `outcome`, `reasonChips[]`, `note`? | `EstimationFeedback` | IM, IK | 201 / 400 401 403 404 409 412 422 428 |

- `state`: `active`, `paused`, `completed`, `abandoned`. 소유자당 활성 세션은 하나(두 번째는 409 `active_session_exists`). 허용되지 않는 전이는 409 `session_state_conflict`.
- 오프라인 재생: `clientStartedAt`은 [서버 지금 − 24시간, 서버 지금 + 2분]으로, `clientAt`은 [세션 `startedAt`, 서버 지금 + 2분]과 세션 안의 단조 증가로 잘라 받고 자른 사실을 기록한다(거부하지 않는다). 같은 `Idempotency-Key`로 다시 보내면 정확히 한 번 반영된다.
- `WorkSession`의 `focusedSec`·`pausedSec`·`startedAt`·`endedAt`은 서버가 계산한다.
- 회고: `outcome`(`done`|`partial`|`blocked`), `reasonChips`는 `focus_lost`, `interrupted`, `task_larger`, `task_smaller`, `blocked_dependency`, `low_energy`, `other`에서 최대 10개·중복 없음, `note` ≤2,000자(개인 글 — 로그에 남기지 않는다). 응답 `EstimationFeedback`: `taskId`, `estimatedP50`, `actualFocusMin`, `quality`(`ok`|`outlier`|`excluded`).

### 3.11 알림·푸시

업무 규칙: → §6.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `listNotifications` | GET `/notifications` | 알림 목록 | `state`, `cursor`, `limit` | `NotificationPage` | INM? | 200 304 / 400 401 422 |
| `dismissNotification` | POST `/notifications/{id}:dismiss` | 알림 닫기 | — | `Notification` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `createPushSubscription` | POST `/push-subscriptions` | 브라우저 푸시 구독 등록 | `endpoint`(https, ≤2,048), `keys{p256dh, auth}`, `deviceLabel`?(1–100) | `PushSubscription` | IK | 201 / 400 401 403 409 422 |
| `deletePushSubscription` | DELETE `/push-subscriptions/{id}` | 구독 지우기 | — | 본문 없음 | IM, IK | 204 / 400 401 403 404 409 412 422 428 |

- `Notification`: `kind`(`due_soon`, `deadline_risk`, `schedule_conflict`, `session_reminder`, `daily_summary`, `replan_proposal`), `dedupeKey`, `scheduledAt`, `sentAt`?, `channel`(`in_app`|`push`), `state`(`scheduled`, `sent`, `dismissed`, `failed`, `expired`), `version`. 알림은 서버 작업이 만들고 만드는 operation은 없다.
- 푸시 키(`p256dh`, `auth`: base64url 16–200자)는 암호화해 저장하고 응답에 다시 싣지 않는다.

### 3.12 내보내기

업무 규칙: → §2.11.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `createExport` | POST `/exports` | 데이터 내보내기 요청 | 본문 없음 | `ExportStartResponse{exportId}` | IK | 202 / 400 401 403 409 422 |
| `getExport` | GET `/exports/{id}` | 상태와 내려받기 주소 | (계약 밖 `?download=1`) | `Export` | INM? | 200 304 / 400 401 404 |

- `Export.state`: `queued`, `running`, `ready`, `failed`. `ready`일 때만 `downloadUrl`이 있고, `failed`면 `failureReason`이 있으며 새 키로 다시 요청해야 한다.
- 실제 동작은 계약 설명과 다르다: 작업은 POST 안에서 끝까지 돌고(그래도 202), 산출물은 zip이 아니라 JSON 하나다. `downloadUrl`은 서명된 주소가 아니라 요청의 프로토콜·`Host`로 만든 `<origin>/api/v1/exports/<id>?download=1`이고 세션 쿠키가 있어야 받는다. 그 응답은 `Content-Disposition: attachment; filename="ohmydate-export-<id>.json"`.
- 보관은 24시간(`expiresAt`), 지나면 메타데이터 조회도 404다.

### 3.13 재계획

화면에서는 "다시 맞추기". 업무 규칙: → §6.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `listReplanProposals` | GET `/replan-proposals` | 제안 목록 | `state`, `cursor`, `limit` | `ReplanProposalPage` | INM? | 200 304 / 400 401 422 |
| `getReplanProposal` | GET `/replan-proposals/{id}` | 제안 하나 | — | `ReplanProposal` | INM? | 200 304 / 400 401 404 |
| `approveReplanProposal` | POST `/replan-proposals/{id}:approve` | 제안을 새 계획 버전으로 | `editedBlocks[]`? | `PlanVersion` | IMa, IK | 201 / 400 401 403 404 409 412 422 428 503 |
| `rejectReplanProposal` | POST `/replan-proposals/{id}:reject` | 거절(같은 사유 24시간 억제) | `reason`?(≤500, 개인 글) | `ReplanProposal` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `requestReplanProposal` | POST `/replan-proposals:request` | 사용자가 재계획 요청 | `planId`, `reason`?, `affectedTaskIds[]`?(1–500) | `ReplanProposal` | IK | 201 / 400 401 403 404 409 422 |

- 제안 `state`: `pending`, `approved`, `rejected`, `expired`, `superseded`. 대기가 아니거나 기준 계획이 바뀌었으면 승인·거절이 409 `proposal_state_conflict`. 제안은 24시간 뒤 만료된다(`expiresAt` 필수).
- `trigger`: `kind`(`deadline_risk`, `commitment_conflict`, `early_completion`, `user_request`), `reason`(억제 키: `deadline_slack_negative`, `commitment_overlap`, `early_completion_capacity`, `dependency_change`, `user_request`), `detectedAt`, `affectedTaskIds[]`(움직여도 되는 작업, ≤500). 요청 operation은 `kind`를 `user_request`로 고정하고 `reason`은 억제 키만 바꾼다.
- `candidate`: `blocks[]`, `metrics`, `changedBlocks`(대칭 차), `bound`(2 × 영향받은 블록 + 2), `flags[]`(`infeasible`, `bound_exceeded`, `scope_extended`, `capacity_deficit`), `explanation[]` + `explanationItems[]`.
- `before`(선택): 제안 계산 시점의 "전" 쪽 — `capturedAt`, 대체하거나 유지하는 블록 전체, `metrics`(`totalFocusMin`, `minSlackMin`, 작업별 `taskSlack[]`). 클라이언트는 `candidate.blocks`를 이 집합과 비교한다. 없으면(예전 행) 차이를 추측하지 않는다.
- 승인은 계획 승인과 같은 원자성 계약이다(availability 태그, 412 `availability_changed`, 422 `constraint_violation`). 만들어지는 계획 버전의 `createdBy`는 `replan`.
- 요청이 24시간 억제 안이거나 그날 이미 제안 2건을 받았으면 409 `replan_suppressed` + `Retry-After`(다음 허용까지의 초). 이 409도 멱등 기록에 저장돼 재생 때 같은 `Retry-After`를 싣는다 — 기다린 뒤에는 새 키로 보낸다.
- 요청·승인 응답의 `ETag`는 제안 버전(요청) 또는 계획 버전(승인)이다. `basePlanVersion`은 제안이 계산된 `Plan.version`.

### 3.14 추정 학습

업무 규칙: → §6.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `getEstimationProfile` | GET `/estimation/profile` | "내 패턴" 통계 | — | `EstimationProfile` | INM? | 200 304 / 400 401 |
| `patchEstimationFeedback` | PATCH `/estimation/feedback/{id}` | 학습 항목 하나 제외·재포함 | `excluded`(필수) | `EstimationProfileItem` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `resetEstimation` | POST `/estimation:reset` | 학습 보정 초기화 | `scope`(`template` 또는 `all`), `templateId`? | `EstimationProfile` | IK | 200 / 400 401 403 422 |

- 프로필: `generatedAt`, `sampleCount`, `confidence`, `method`, `shrinkageK`(5), `outlierZThreshold`(2.5), `groups[]`(≤200; `dimension` `template`|`kind`, 비율 통계 `logRatioMean`·`logRatioStdDev`·`p50Ratio`·`p90Ratio`), `items[]`(≤2,000; `feedbackId`, `ratio`, `zScore`, `quality`, `excluded`, `version`). 사전값은 언제나 근거(`method`, 표본 수, 신뢰도)와 함께 나온다.
- `scope: template`인데 `templateId`가 없으면 422 `validation_failed`.

### 3.15 노트(문서)

업무 규칙: → §8, AI 사용 기록과 근거로 쓰는 규칙은 → §7.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `listDocuments` | GET `/documents` | 목록·검색 | `q`(1–200), `targetKind`+`targetId`, `cursor`, `limit` | `ContextDocumentPage` | INM? | 200 304 / 400 401 422 |
| `createDocument` | POST `/documents` | 노트 만들기 | `title`(1–200), `bodyMd`(≤65,536), `sensitivity`, `llmAllowed`, `links[]`(≤50) | `ContextDocument` | IK | 201 / 400 401 403 404 409 422 503 |
| `getDocument` | GET `/documents/{id}` | 노트 하나 | — | `ContextDocument` | INM? | 200 304 / 400 401 404 |
| `updateDocument` | PATCH `/documents/{id}` | 노트 고치기 | `title`, `bodyMd`, `sensitivity`, `llmAllowed`(최소 하나) | `ContextDocument` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `deleteDocument` | DELETE `/documents/{id}` | 소프트 삭제 | — | 본문 없음 | IM, IK | 204 / 400 401 403 404 409 412 422 428 |
| `addDocumentLink` | POST `/documents/{id}/links` | 목표·프로젝트·할 일에 연결 | `targetKind`, `targetId` | `ContextDocument` | IM, IK | 201 / 400 401 403 404 409 412 422 428 503 |
| `removeDocumentLink` | DELETE `/documents/{id}/links/{linkId}` | 연결 끊기 | — | `ContextDocument` | IM, IK | 200 / 400 401 403 404 409 412 422 428 |
| `listDocumentAiUsage` | GET `/documents/{id}/ai-usage` | 이 노트를 받은 AI 호출 | `cursor`, `limit` | `NoteAiUsagePage` | INM? | 200 304 / 400 401 404 422 |
| `promoteTaskDescription` | POST `/tasks/{id}:promote-description` | 할 일 설명을 연결된 새 노트로 한 번 복사 | — | `ContextDocument` | IM(할 일), IK | 201 / 400 401 403 404 409 412 422 428 503 |

- `bodyMd`는 Markdown 원문 그대로 저장·반환하고 서버는 HTML을 만들지 않는다. 길이는 코드 포인트 기준. `sensitivity`는 `P1`|`P2`(기본 `P2`), `llmAllowed` 기본 false(노트마다 AI 사용 동의), `source`(`manual`|`task_description`)와 `sourceTaskId`는 읽기 전용.
- 목록은 최신 순. `q`는 제목+본문을 토큰별 접두 일치로 찾는다(PostgreSQL `simple` 설정, 한국어 형태소 분석 없음, `ts_rank` 순). `targetKind`(`goal`|`project`|`task`)와 `targetId`는 함께 주거나 둘 다 빼야 한다(아니면 422, `/targetId`).
- 연결 대상은 내 것이어야 한다(아니면 404). 중복 연결이나 50개 초과는 422. 연결을 더하거나 빼면 노트 버전이 오른다. 지운 노트는 목록·조회·AI 전송에서 빠진다.
- 제목이나 본문을 고치면 본문 해시가 바뀌어 이전 AI 사용 기록이 `stale: true`가 된다. AI 사용 항목에는 id·해시·바이트 수만 있다(`purpose`, `promptIdVersion`, `status` `pending`|`succeeded`|`failed`|`budget_exceeded`, `provider`, `model`, `documentVersion`, `bodyHash`, `sectionHashes[]` 1–64개, `sentBytes`) — 보낸 글은 저장하지 않는다.
- 설명 옮기기: 제공자의 현재 설명을 한 번 읽어 편집기 HTML을 태그 없는 Markdown으로 바꾼 뒤 노트를 만들고, 그 뒤로는 동기화하지 않는다. 빈 설명은 422(`/description`), 살아 있는 옮긴 노트가 이미 있으면 409 `illegal_transition`.

### 3.16 Google 캘린더 연동

업무 규칙: → §8.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `getGoogleIntegration` | GET `/integrations/google` | 연결 상태·달력·내보내기 설정 | — | `GoogleIntegration` | INM? | 200 304 / 400 401 |
| `connectGoogleIntegration` | POST `/integrations/google:connect` | OAuth 동의 시작(PKCE) | 본문 없음 | `GoogleConnectResponse{authorizationUrl}` | IK | 200 / 400 401 403 409 422 |
| `updateGoogleIntegrationSettings` | PUT `/integrations/google/settings` | 가져올 달력·내보내기 설정 교체 | `selectedCalendarIds[]`(≤250, 중복 없음), `settings` | `GoogleIntegration` | IM, IK | 200 / 400 401 403 409 412 422 428 |
| `syncGoogleIntegration` | POST `/integrations/google:sync` | 지금 가져오기+내보내기 한 번 | 본문 없음 | `GoogleSyncResult` | IK | 200 / 400 401 403 409 422 503 |
| `disconnectGoogleIntegration` | DELETE `/integrations/google` | 연결 해제·토큰 삭제·가져온 것 제거 | 쿼리 `removeExported`(`true` 또는 `false`) | 본문 없음 | IM, IK | 204 / 400 401 403 409 412 422 428 |

- `status`: `not_configured`(서버에 OAuth 클라이언트 파일이나 토큰 키가 없음 — 정상 상태, 모든 동작이 409), `disconnected`, `connected`, `needs_reauth`(Google이 `invalid_grant`; 동기화가 멈추고 아무것도 지우지 않았다). 상태가 동작을 허용하지 않으면 409 `illegal_transition`(멱등 기록에 저장). 허용 상태: 연결 = `disconnected`·`connected`·`needs_reauth`, 설정·해제 = `connected`·`needs_reauth`, 동기화 = `connected`.
- 조회는 설정이 없어도 항상 200이고 `Cache-Control: private, no-store`. `ETag`는 연결 버전이다. 연결 상태에서는 동기화가 버전 없이 `lastSyncAt`·`lastError`를 바꾸므로 304를 내지 않는다. `importAvailable`·`exportAvailable`은 Google이 실제로 준 범위를 반영한다.
- `settings`: `exportBlocks`(확정 블록 → "OhMyDate" 달력), `exportCommitments`(수동 약속, 반복은 반복 일정으로; 가져온 약속은 절대 내보내지 않음), `dailySummary`(블록이 있는 날마다 요약 일정 하나), `reminderMinutes`(0–40,320 또는 `null` = 알림 없음). 모르는 달력 id는 422. 바뀐 설정은 다음 동기화부터 적용된다.
- `calendars[]`(≤250): `id`(OhMyDate 쪽 id), `name`, `primary`, `accessRole`(`freeBusyReader`, `reader`, `writerWithoutPrivateAccess`, `writer`, `owner`), `selected`. 내보내기 달력은 목록에 나오지 않는다. `lastError`는 닫힌 코드(`auth_revoked`, `rate_limited`, `google_unavailable`, `google_rejected`, `too_many_events`, `run_deadline`, `internal_error`) 또는 `null`.
- 동기화: 한 달력이 실패해도 `lastError`에 남기고 200. Google에 닿지 못하거나 재시도 끝에도 한도에 걸리면 503 `provider_unavailable`, 권한이 취소됐으면 상태를 `needs_reauth`로 바꾸고 409. 결과: `imported{created, updated, removed, dayEvents}`, `exported{created, updated, removed}`, `lastSyncAt`.
- 연결: 응답에 `Cache-Control: no-store`. `state`는 1회용, 호출자에 묶이고 10분 뒤 만료된다. 브라우저는 `authorizationUrl`로 최상위 이동한다.
- 콜백(계약 밖): `GET /api/v1/integrations/google/callback?code&state&error`는 CSRF 없이 `sid` 쿠키로 소유자를 확인하고, 결과와 상관없이 언제나 302로 `/settings/calendar?google=connected|denied|error`에 보낸다(`Cache-Control: no-store`, `Referrer-Policy: no-referrer`, 문제 본문 없음).
- 해제: Google 쪽 권한 취소(최선 노력), 저장한 갱신 토큰 삭제, 가져온 약속(`source` `google`)과 종일 일정 소프트 삭제, `removeExported`가 `false`가 아니면 "OhMyDate" 달력 삭제(최선 노력). 설정은 다시 연결할 때를 위해 남긴다. 쿼리는 멱등 해시에 들어가지 않으므로 같은 키로 `removeExported`만 바꿔 보내면 앞의 응답이 재생된다.
- 내보내기 자극: `approvePlanCandidate`, `approveReplanProposal`, `acceptToday`, `shrinkToday`, `rescheduleToday`, `approveTodayProposal`, `createCommitment`, `updateCommitment`, `deleteCommitment`가 2xx로 끝나면 응답을 보낸 뒤 내보내기를 깨운다. 응답을 바꾸거나 늦추지 않는다.

### 3.17 자연어 읽기(담기)

업무 규칙: → §7.

| operationId | 메서드·경로 | 무엇을 하나 | 요청 핵심 필드 | 응답 | 필수 헤더 | 선언된 상태 |
|---|---|---|---|---|---|---|
| `parseTasks` | POST `/tasks:parse` | 할 일 메모 → 할 일 초안(저장 안 함) | `text`(1–500, 공백만은 안 됨), `timeZone`? | `TaskParseResponse` | IK | 200 / 400 401 403 409 422 503 |
| `parseCommitments` | POST `/commitments:parse` | 약속 메모 → 약속 초안(저장 안 함) | `text`(1–500), `timeZone`? | `CommitmentParseResponse` | IK | 200 / 400 401 403 409 422 503 |

- 둘 다 아무것도 쓰지 않는다. 초안은 제안이고 클라이언트가 `createTask`·`createCommitment`로 추가한다. 리소스 버전이 없어 `If-Match`가 없다. 응답은 `drafts[]`(최대 10개)와 `leftover`(읽지 못한 부분, 최대 3,000자, 다 읽었으면 빈 문자열).
- 시간대 기본값: `parseTasks`는 `User.timeZone`(없으면 가용 시간의 것), `parseCommitments`는 가용 시간의 시간대.
- 할 일 초안: `title`, `dueAt`?(없으면 마감 없는 할 일), `notes[]` — `due_time_defaulted`(날짜만 있어 그날 23:59 지역 시각), `date_assumed`, `meridiem_assumed`(7–11시를 오전으로 읽음), `due_dropped`(실제 날짜가 아니거나 하루 넘게 과거·2년 넘게 미래라 마감을 버림).
- 약속 초안: `title`, `timeZone`, `date`(지역 시작 날짜), `startAt`·`endAt`(둘 다 있거나 둘 다 없음 — 없으면 클라이언트가 시각을 물어야 한다), `rrule`?, `notes[]` — `duration_defaulted`(끝이 없어 시작 + 60분), `date_assumed`, `repeats_weekly`, `meridiem_assumed`. 검증할 수 없는 초안(실제 날짜 아님, 끝이 시작보다 앞, 하루 넘게 과거·2년 넘게 미래)은 `leftover`로 간다.
- 200은 멱등 기록에 저장돼 재생 때 AI를 다시 부르지 않는다. 503(`llm_unavailable`, `budget_exceeded`)은 저장하지 않으므로 같은 키로 다시 시도할 수 있다. 인테이크와 달리 클라이언트가 연결을 끊으면 AI 호출도 취소된다.

### 3.18 쓰지 않거나 Rust 코어가 서빙하지 않는 operation

- `login` — Rust 코어 제외(404 `not_found`): 데스크톱에는 계정이 없고 실행 토큰이 로그인을 대신한다.
- `logout` — Rust 코어 제외, 같은 이유.
- `createPushSubscription` — Rust 코어 제외: Web Push 대신 OS 알림.
- `deletePushSubscription` — Rust 코어 제외, 같은 이유.
- `createExport` — 웹 클라이언트가 부르지 않는다(모의 핸들러에만 있다).
- `getExport` — 웹 클라이언트가 부르지 않는다. `?download=1`은 Rust 코어도 유지한다.
- `createTaskDependency` — 웹 클라이언트가 부르지 않는다. 의존 관계는 `createTask`·`updateTask`의 `dependsOn`으로 정한다.
- `acceptToday` — 웹이 부르지만 서버는 버전 확인만 하고 아무것도 저장하지 않는다(`blockIds` 무시).
- 계약 안의 예전 형식 필드: `explanation[]`·`diversityNote`(영어 문장 — 화면은 `explanationItems`·`diversityNoteItems`를 쓴다), `ReplanProposal.before`(예전 행에는 없음).
- Rust 코어는 85개 중 81개를 유지한다(동작이 같은 54개 + 적어 둔 차이가 있는 27개, `docs/blueprint/15-DESKTOP-RUST-CORE.md` §2.2).

**이식 시 주의**(계약 전반)
- 모르는 쿼리 파라미터는 쿼리 스키마가 있는 operation에서만 400이다. 스키마가 없는 operation(`getExport` 등)은 쿼리를 보지 않는다 — `?download=1`이 계약 밖인데도 동작하는 이유다.
- TypeScript 서버는 깨진 JSON, JSON이 아닌 본문, 1 MiB(Fastify 기본값)를 넘는 본문에 500 `internal_error`로 답한다. 기준 구현의 결함이다. Rust 코어는 400으로 고쳤다.
- 세션·알림·재계획 제안·약속 목록은 커서를 그대로 id 비교에 쓰므로 uuid가 아닌 커서가 오면 422가 아니라 500이 될 수 있다(블록·목표·노트 목록은 422 `/cursor`).
- 계약의 설명문과 구현이 다른 곳: `createExport`(zip이 아니라 JSON, 동기 처리, 서명 없는 주소 — §3.12), `acceptToday`(위 항목).

---

## 4. 도메인 모델, 데이터, 작업·프로젝트 저장소

이 절은 순수 도메인 패키지(`packages/domain`), PostgreSQL 관계형 모델(`services/api/migrations/0001…0016`, `services/api/src/db/types.ts`), 그리고 작업(Task)·프로젝트(Project)를 저장하는 포트와 그 두 구현(메모리 기준 구현, 운영 중인 Vikunja 어댑터)을 다룬다. HTTP 처리·멱등 키·ETag 헤더 규칙은 §2, 오퍼레이션 목록은 §3, 계획 테이블의 동작은 §5, 오늘·세션은 §6, AI·인테이크·작업 파싱은 §7, 노트·Google은 §8이 맡는다.

이식하는 사람을 위해 규칙마다 출처를 표시한다.
- **[제품]**: 저장소와 상관없이 제품이 지켜야 하는 규칙. 공유 계약 스위트(§4.13)나 `ProjectService`가 강제한다.
- **[Vikunja]**: 작업 저장소가 Vikunja v2.8.0이기 때문에만 존재하는 동작. Rust 코어(SQLite)로 옮기면 버리거나 단순화한다.

### 4.1 한눈에 보기: 무엇이 제품이고 무엇이 Vikunja인가

| 주제 | [제품] 규칙 | [Vikunja] 때문에 생긴 것 |
|---|---|---|
| 식별자 | 모든 id는 앱이 만든 UUIDv7 | Vikunja 숫자 id ↔ UUID 매핑(`vikunja_mapping`) |
| 버전 | 엔터티마다 양의 정수 `version`, 쓰기마다 +1, `If-Match`로 낙관적 동시성 | Vikunja ETag·`updated`(초 단위)·내용 지문으로 외부 변경을 추정해 버전을 올림 |
| 작업 필드 | `title`·`description`·`status`·`dueAt`·`splittable`·`session`·`priority`·`dependsOn` | 앞의 넷과 의존 관계는 Vikunja에, 나머지는 `vikunja_planner_fields`에 나눠 저장 |
| 상태 | `todo`/`in_progress`/`done` | Vikunja는 `done` 불리언뿐이라 `in_progress`는 planner 필드에서 복원 |
| 완료 | `complete`는 완료된 작업에 대해 버전 불변 no-op | 반복 작업 재개방, `completedOccurrenceAt`, 완료 의도(`pending_completion`) |
| 삭제 | 소프트 삭제, 이후 get/list에서 숨김 | Vikunja 휴지통 이동, 휴지통 스캔으로 외부 삭제 감지 |
| Inbox | 소유자당 정확히 하나, 보관 불가, 이름 변경 가능 | Vikunja 기본 프로젝트·`is_inbox` 표식·제목 'Inbox' 채택 규칙 |
| 보관 프로젝트 | 보관은 작업을 지우거나 옮기지 않는다 | 보관하면 목록에서 사라지고 그 안의 작업 쓰기가 503 |
| 변경 피드 | 포트에 `listChangedSince`가 있다 | 실제 소비자는 Vikunja 리컨실러뿐(저널·epoch·스냅샷) |
| planner `task`/`project` 테이블 | 계획 테이블의 FK 대상 | Vikunja 모드에서는 처음 쓴 값으로 굳는 식별·캐시 행 |

### 4.2 값 타입·시간·ID (`brand.ts`, `time.ts`, `uuid.ts`)

- **위치**: `packages/domain/src/brand.ts`, `time.ts`, `uuid.ts`.
- **책임**: 브랜드 타입(`Id`, `Instant`, `IanaTimeZone`, `Version`)과 그 검증, epoch 밀리초 ↔ `Instant` 변환, UUIDv7 생성.
- **규칙·불변식**
  - `Id`: UUIDv7 문자열(버전 니블 7, variant `8–b`, 대소문자 무시). `assertUuidV7` 실패는 `ValidationFailedError`.
  - `Instant`: `Z`로 끝나는 ISO-8601 UTC 문자열, 소수 초 1–9자리 허용. 범위 `1970-01-01T00:00:00.000Z` ~ `9999-12-31T23:59:59.999Z`(`MIN_INSTANT_MS`/`MAX_INSTANT_MS`). 달력상 불가능한 날짜(2월 30일 등)는 거부. 도메인은 epoch 숫자를 저장하지 않는다.
  - `epochMsToInstant`는 정수·범위를 검사하고 `toISOString` 형식(밀리초 3자리 고정)으로 만든다. 위반은 `RangeError`(도메인 오류가 아니므로 HTTP로 새면 500).
  - `IanaTimeZone`: Node `Intl.supportedValuesOf('timeZone')` 목록에 `UTC`, `Etc/UTC`를 더한 집합. 런타임 ICU 버전에 따라 허용 목록이 달라진다.
  - `Version`: 1 이상의 정수.
  - `uuidV7(rand, nowMs)`: 48비트 ms 타임스탬프 + 무작위. `createUuidV7Generator({rand, clock})`는 단조 증가 생성기다. 같은 ms(또는 시계 역행)면 직전 ms를 유지하고 `rand_a` 12비트를 순번으로 쓴다. 순번이 4095를 넘으면 ms를 1 올린다. 시계는 `Clock` 포트로만 읽는다.
- **이식 시 주의**: 생성기의 단조성(같은 ms 안의 정렬 보장)은 목록 커서가 `(createdAt, id)` 순서를 쓰므로 중요하다. 시스템 시계·난수 어댑터의 조립은 §2.

### 4.3 엔터티와 포트 (`entities.ts`, `ports.ts`)

**Project**: `id`, `ownerId`, `title`, `kind`(`inbox`|`normal`), `archived`, `version`, `createdAt`, `updatedAt`. 생성 입력은 `title`만, 패치는 `title?`·`archived?`. 프로젝트 삭제 연산은 없다.

**Task**

| 필드 | 타입·제약 | 생성 기본값 | 패치 |
|---|---|---|---|
| `projectId` | 소유자의 살아 있는 프로젝트 id | 생략하면 Inbox | 다른 프로젝트로 이동 |
| `title` | 1–200자, 공백만은 불가 | 필수 | 변경 |
| `description` | ≤ 20,000자 | 없음 | `null`이면 지움 |
| `status` | `todo`/`in_progress`/`done` | `todo` | 자유 변경(전이 제한 없음) |
| `dueAt` | `Instant`(오프셋 입력 허용, UTC로 정규화) | 없음 | `null`이면 지움 |
| `splittable` | 불리언 | `false` | 변경 |
| `session` | `{minMinutes, maxMinutes}`, 각 1–1440 정수, min ≤ max | 없음 | `null`이면 지움 |
| `priority` | 1–4 정수(작을수록 먼저, §5 스케줄러) | `2` | 변경 |
| `dependsOn` | UUIDv7 배열, 중복은 첫 순서를 지키며 제거 | `[]` | 배열 전체를 바꿈 |
| `version`, `createdAt`, `updatedAt`, `deletedAt?`, `external[]` | 읽기 전용. `external`은 `{provider:'vikunja', externalId}` 목록(메모리 구현에서는 `[]`) | — | — |

길이 검사는 저장소에서 JS 문자열 길이(UTF-16 단위)로 한다. 계약 스키마(Ajv)의 `maxLength`는 코드 포인트를 센다. 둘은 서로게이트 쌍에서만 다르다.

**포트**(`ports.ts`)

| 포트 | 연산 | 핵심 계약 |
|---|---|---|
| `TaskRepository` | `create(owner, input, idemKey, {plannedId?})`, `get`, `list(owner, {projectId?, status?, cursor?, limit?})`, `update(owner, id, patch, expectedVersion)`, `complete(owner, id, expectedVersion)`, `softDelete(owner, id, expectedVersion) → Version`, `listChangedSince(owner, cursor\|null)` | 모든 연산이 소유자 범위. `plannedId`는 호출자가 미리 정한 UUID로, 같은 `plannedId`로 다시 만들면 중복을 만들지 않는다. 같은 `plannedId`의 create는 호출자가 직렬화해야 한다(인테이크 승인은 세션별 advisory lock, §7) |
| `ProjectRepository` | `create`, `get`, `list(owner, {cursor?, limit?})`, `update(owner, id, patch, expectedVersion)`, `getInbox(owner)` | `getInbox`는 처음 부를 때 만들고 동시 호출에도 하나만 만든다 |
| `Clock` | `now(): Instant` | 시간은 이 포트로만 읽는다 |
| `IdGenerator` | `next(): Id` | UUIDv7 |

- `Page<T>` = `{items, nextCursor|null}`. `TaskChange` = `{id, version, deletedAt?, completedOccurrenceAt?}`, `TaskChangePage` = `{changes, cursor}`.
- `RepositoryCapabilities` = `{strictConcurrency, idempotentCreate}`. 메모리 구현은 둘 다 `true`, Vikunja는 둘 다 `false`. API 코드는 이 값을 읽지 않는다. 계약 스위트만 이 값으로 일부 시험을 건너뛴다. Vikunja의 멱등성 부재는 API의 `idempotency_record`가 메운다(§2).

### 4.4 도메인 오류와 problem 코드 (`errors.ts`, `services/api/src/http/problem.ts`)

모든 도메인 오류는 `DomainError`(`code` 필드)를 상속한다. `app.ts`의 오류 처리기가 `domainErrorToProblem`으로 변환한다.

| 오류 클래스 | `code` | HTTP | 주 발생 지점 |
|---|---|---|---|
| `NotFoundError(resource, id?)` | `not_found` | 404 | 없는 id, **다른 소유자의 id**(403을 쓰지 않는다), 없는/남의 의존 대상, Vikunja 계정 없는 소유자의 쓰기(`owner`) |
| `VersionConflictError(expected, actual?)` | `version_conflict` | 412 | `If-Match` 버전이 현재와 다름. Vikunja에서는 외부 변경이 감지된 쓰기 |
| `ValidationFailedError(issues[])` | `validation_failed` | 422(`errors[]`에 `path`·`message`) | 도메인 검증 실패. 요청 스키마(Ajv) 실패는 같은 코드라도 400(§2) |
| `ProviderUnavailableError(provider?, reason?)` | `provider_unavailable` | 503 | Vikunja 5xx·타임아웃·네트워크, 401이면 `reason='provider_auth'`(detail에 노출되는 비밀 아닌 값) |
| `DependencyCycleError(cycle[])` | `dependency_cycle` | 422 | 의존 순환(자기 자신 포함) |
| `IdempotencyMismatchError` | `idempotency_mismatch` | 422 | 같은 키에 다른 본문 |
| `CursorInvalidatedError` | `cursor_invalidated` | 매핑 없음 → 500 `internal_error` | 내부 전용. 변경 피드 커서가 무효(epoch·소유자·head). HTTP로 노출되는 경로가 없다 |

- `detail`에는 오류 메시지가 그대로 들어간다(예: 리소스 이름과 id). 500으로 떨어지는 도메인 오류는 일반 문구로 바뀌고 로그에는 코드·이름·경로만 남는다.
- `IntakeTransitionError`(코드 `illegal_transition`)는 `DomainError`가 아니다. 매핑은 §7.

### 4.5 작업 의존 그래프 (`dag.ts`)

- **책임**: `assertAcyclic(edges)`. `{taskId, dependsOnTaskId}` 간선 집합에 순환이 있으면 `DependencyCycleError`를 던진다. 오류에는 순환 경로(시작 노드를 끝에 반복)가 담긴다.
- **규칙**: 반복형(스택) 3색 DFS라 깊은 그래프에서도 재귀 한계가 없다. 자기 간선도 순환이다. 노드 방문 순서는 간선 삽입 순서를 따르므로 보고되는 경로는 입력 순서에 따라 결정적이다.
- **사용처**: 메모리 저장소(소유자의 살아 있는 모든 작업 + 제안된 변경으로 그래프를 만든다), 분해 초안 검증(§4.7). Vikunja 어댑터는 원격 관계를 따라가는 자체 DFS를 쓴다(§4.11).

### 4.6 시간 추정 수학 (`estimation.ts`)

순수 함수 모음이다. 표본을 읽고 저장하는 쪽은 §7의 추정 서비스다. 결과는 결정적이며 입력 순서와 무관하다.

| 항목 | 값·규칙 |
|---|---|
| 버전 태그 | `estimation-priors@1`, `estimator@1` |
| 사전분포(로그정규 μ=ln m, σ) | `prep` 30분/0.5, `work` 90/0.6, `review` 45/0.5, `buffer` 30/0.4, 종류 없음 60/0.6 |
| 격자 | 모든 분 단위 출력은 5분 격자로 올림, 범위 [5, 100,000], P90 ≥ P50 |
| 콜드 스타트 우선순위 | 사용자 수정값(`method=personal`, 신뢰도 0.5) > 템플릿(`template`, 0.6) > LLM 값 × 1.3(`llm`, 0.3) > 종류 사전분포(`prior`, 0.2) |
| 학습 표본 | `ln(actualFocusMin / estimatedP50)`. 작업마다 제외되지 않은 최신 피드백 하나만 센다(정렬 키는 `createdAt` 다음 `id`). P50이나 실제값이 0 이하이면 쓸 수 없는 표본(`outlier`) |
| 이상치 | 표본의 가장 구체적인 그룹(template > kind > all) 안에서 leave-one-out z 점수. 나머지 표본이 3개 미만이면 검사하지 않음. 퍼짐 하한 0.1, \|z\| > 2.5면 `outlier` |
| 개인 보정 | 축소 m = n·평균/(n+5), τ = 표준편차·√(n/(n+5)). P50 = 기준 P50·e^m, P90 = max(P50, 기준 P90·e^(m+1.2816·τ)). 신뢰도는 기준값에서 0.9 쪽으로 n/(n+5)만큼 이동 |
| 보정 선택 | 템플릿 그룹에 표본이 있으면 그것, 없으면 종류 그룹. 소유자 전체(`all`) 그룹은 적용하지 않음 |
| 근거(`evidence`) | 숫자와 참조만 담고 개인 글은 담지 않는다 |

### 4.7 인테이크·노트 도메인 타입 (동작은 §7, §8)

- `intake/state-machine.ts`: 상태 11개 `created → type_detection → clarification ⇄ needs_input → decomposition → feasibility_check → plan_proposals → awaiting_approval → scheduled`, 종료 상태 `cancelled`·`failed`. `transition(state, event)`은 다음 상태와 수행할 효과 목록(`agent_run`, `generate_questions`, `load_template`, `apply_conservative_defaults`, `create_tasks`, `store_plan_candidates`, `schedule_blocks`, `notify`, `regenerate_plan`, `enter_manual_mode`)을 돌려준다. 허용되지 않은 쌍은 `IntakeTransitionError`. `user_cancelled`와 `unrecoverable_error`는 종료 상태가 아니면 어디서나 허용된다. `create_tasks`는 (세션, 단계 키)마다 멱등이어야 한다.
- `intake/questions.ts`: 필수 필드 5개(`deliverable`, `dueAt`, `estimatedScope`, `currentProgress`, `availabilityConfirmed`), 선택 필드 4개, 라운드당 질문 ≤ 5개, 라운드 ≤ 2번. `skip`/`idk` 답과 끝까지 답이 없는 필드는 보수적 기본값(`CONSERVATIVE_DEFAULTS`)을 가정(`assumptions[]`)으로 기록한다.
- `intake/decomposition.ts`: LLM 분해 초안의 결정적 사후 검증. 단계 3–12개, 단계 키 중복 금지, 단계 P50 ≤ 240분(넘으면 분할 요청), P90 ≥ P50, `review`나 `buffer` 단계가 하나 이상, 의존 순환 금지. 초안에 없는 키를 가리키는 `dependsOn`은 제거하고 `hallucinated_ref`로 보고한다.
- `notes/document.ts`: `ContextDocument`(`title` ≤ 200 코드 포인트·공백만 불가, `bodyMd` ≤ 65,536 코드 포인트이면서 ≤ 262,144 UTF-8 바이트, U+0000 금지, `sensitivity` `P1`|`P2`(기본 `P2`), `llmAllowed` 기본 false, `source` `manual`|`task_description`, 링크는 노트당 ≤ 50개이고 대상 종류는 `goal`|`project`|`task`). `taskDescriptionToMarkdown`은 Vikunja 설명(HTML)을 `<`가 하나도 없는 Markdown 텍스트로 한 번 바꾼다(설명 승격, §8).

### 4.8 작업 규칙 — 모든 저장소 공통 [제품]

- **소유자 격리**: 모든 읽기·쓰기는 `ownerId` 범위다. 남의 id는 없는 것처럼 다룬다: `get`은 null, 쓰기는 404. 남의 `projectId`로 목록을 거르면 404가 아니라 빈 페이지가 나온다.
- **생성**: 검증 → 프로젝트 확인(없거나 남의 것이면 404 `project`) → 의존 대상 확인(소유자의 살아 있는 작업이 아니면 404 `task`) → 순환 검사 → 저장(`version` 1). 실패하면 아무것도 쓰지 않고 변경 피드에도 남지 않는다. `projectId`를 생략하면 소유자의 Inbox(§4.9)에 넣는다. HTTP 핸들러도 생성 전에 `ensureInbox`를 부른다.
- **수정**: `expectedVersion`이 현재와 다르면 412. 성공하면 `version`이 정확히 1 오르고 `updatedAt`이 바뀐다. **빈 패치나 값이 같은 패치도 버전을 올린다**(프로젝트와 다르다). 검증 실패는 원자적이다: 아무 필드도 바뀌지 않고 피드 기록도 없다. `null`은 `description`·`dueAt`·`session`을 지운다.
- **상태**: `update`로 `todo`/`in_progress`/`done` 사이를 자유롭게 바꿀 수 있다(전이표 없음). 전용 연산 `complete`는 `done`으로 만들고 버전 +1. 이미 `done`인 작업을 **현재 버전으로** 다시 완료하면 버전이 그대로인 no-op이다. 낡은 버전이면 완료된 작업이라도 412. HTTP는 버전이 바뀐 경우에만 `task.completed` outbox 행을 쓴다.
- **삭제**: `softDelete`는 tombstone을 남기고 새 버전을 돌려준다. 이후 `get`은 null, `list`에서 빠지고, 다시 지우거나 고치면 404. 되살리는 연산은 없다. 지운 작업을 가리키는 다른 작업의 `dependsOn` 처리는 구현마다 다르다(§4.10, §4.11). Rust 코어는 Vikunja 쪽 동작(같은 트랜잭션에서 간선 제거, 해당 작업 version +1)을 택했다.
- **의존**: `dependsOn`은 "이 작업은 저 작업이 끝나야 시작"(finish-to-start)을 뜻한다. 대상은 소유자의 살아 있는 작업이어야 한다(아니면 404). 소유자의 살아 있는 작업 전체에서 순환이 생기면 422 `dependency_cycle`이다. `createTaskDependency`는 `TaskService.addDependency`가 처리한다. 작업을 읽고(없으면 404), 간선이 없으면 덧붙이고, 전체 배열로 `update`한다. **이미 있는 간선을 다시 더해도 `update`가 돌기 때문에 버전이 오르고 201을 돌려준다.** 의존을 지우는 전용 연산은 없다. `updateTask`에 줄인 `dependsOn`을 보낸다.
- **마감**: 도메인에는 "날짜만 있는 마감"이 없다. `dueAt`은 언제나 완전한 시각이다. 오프셋이 붙은 입력(`+09:00`)은 같은 순간의 UTC로 정규화되고(시험이 순간의 동일성을 확인), 오프셋 없는 시각은 저장소가 422로 거부한다(HTTP 스키마 `format: date-time`이 먼저 400을 낼 수 있다). 날짜만 있는 문장을 23:59 현지 시각으로 바꾸는 것은 작업 파싱(`TASK_DUE_DEFAULT_TIME`, §7)이다.
- **프로젝트 이동**: `update`의 `projectId`는 소유자의 살아 있는 프로젝트여야 한다(아니면 404, 작업 불변).
- **목록**: 정렬은 `createdAt` 오름차순, 같으면 `id` 오름차순. 커서는 base64url JSON `{c: createdAt, i: id}`이고 위치 기반이라, 넘기는 도중에 새 작업이 생겨도 중복이나 누락이 없다. `limit` 기본 20, 최대 100. 범위 밖 `limit`과 망가진 커서는 저장소에서 422다(HTTP 스키마가 먼저 400으로 막을 수 있다). `status`·`projectId`로 거를 수 있다. 지운 작업은 나오지 않는다.

### 4.9 프로젝트 규칙과 Inbox

- **Inbox (ADR-018)** [제품]: 소유자마다 `kind = 'inbox'`인 프로젝트가 정확히 하나 있다. 기본 제목은 `Inbox`이고 이름을 바꿀 수 있다. 식별은 언제나 `kind`로 하고 제목으로 하지 않는다. `getInbox`가 처음 부를 때 만들고 동시 호출은 하나로 합친다. 프로젝트 생성 입력으로는 Inbox를 만들 수 없다: `kind`가 들어 있으면 422(HTTP에서는 스키마가 먼저 400으로 막는다). 서버는 `listProjects`와 프로젝트 없는 `createTask`에서 Inbox를 보장한다. CLI 사용자 생성(`UserService`)은 프로젝트 저장소 없이 돌기 때문에 Inbox를 미리 만들지 않는다.
- **생성**: 제목 1–200자(공백만 불가), `kind = normal`, `archived = false`, version 1.
- **`updateProject` (FOLD-01, `ProjectService.update`)** [제품]. 검사 순서는 모든 저장소에서 같다.
  1. 프로젝트가 없거나 남의 것 → 404.
  2. `expectedVersion`이 다름 → 412.
  3. Inbox에 `archived: true` → 422(`path: archived`, 보관과 삭제를 같은 것으로 본다). `archived: false`는 허용된다.
  4. 보관된 프로젝트에 `title`이 있는데 같은 패치에 `archived: false`가 없음 → 422(`path: title`). 이름은 되살리는 패치와 함께만 바꿀 수 있다.
  5. 필드가 하나도 없는 패치 → 현재 프로젝트를 그대로 200으로 돌려주고 버전도 그대로다. 저장소까지 가지 않는다.
  6. 그 밖에는 저장소 `update`(저장소가 소유자·버전을 다시 확인한다) → version +1. 값이 같아도 오른다.
  - 보관은 작업을 지우지도, 옮기지도, 버전을 올리지도 않는다. `updateProject`는 outbox 행을 쓰지 않는다.
- **보관 이후의 차이** [Vikunja]: 메모리 구현과 Rust 코어에서는 보관한 프로젝트가 목록에 `archived: true`로 남고 그 안의 작업도 읽고 쓸 수 있다. Vikunja 경로에서는 보관한 프로젝트가 `listProjects`에서 빠지고(단건 조회는 된다), 그 작업들은 범위 없는 `listTasks`에서 빠지며, 그 안의 쓰기는 Vikunja가 거부해 503이 된다. 되살리면 원래대로 돌아온다.

### 4.10 애플리케이션 서비스와 메모리 기준 구현

**`TaskService`** (`services/api/src/application/task-service.ts`): 저장소를 그대로 위임하고(`create`, `get`, `list`, `update`, `complete`, `remove = softDelete`), 위의 `addDependency`만 직접 구현한다. 트랜잭션은 없다. 호출자는 HTTP 핸들러(§3)다. 계획·오늘·인테이크·노트·Google 서비스(§5–§8)는 `TaskRepository`/`ProjectRepository`를 직접 읽는다.

**`ProjectService`** (`project-service.ts`): `list`(먼저 `ensureInbox`), `create`, `update`(§4.9의 규칙), `ensureInbox = getInbox`.

**메모리 저장소** (`packages/provider-native/src/in-memory/*`, 내보내기 `@ohmydate/provider-native/in-memory`, `createInMemoryRepositories({clock, ids})`)
- **책임**: 계약의 기준 구현. 시험과 `PROVIDER=memory` 주입에서 쓴다. `PROVIDER=memory`는 저장소를 직접 주입해야만 부팅되므로 운영 경로가 아니다.
- **데이터**: 프로세스 메모리의 `Map`(작업, 프로젝트, 소유자별 변경 로그, 멱등 기록).
- **규칙**: `strictConcurrency`·`idempotentCreate`가 true다. 같은 `(owner, idemKey)`로 같은 정규화 본문을 다시 만들면 처음 응답을 돌려주고, 진행 중인 생성은 같은 promise를 기다린다. 본문이 다르면 `IdempotencyMismatchError`이고 실패한 생성은 키를 풀어 준다. `plannedId`가 이미 있으면 기존 작업을 돌려준다. 변경 로그의 순번은 전역 하나이고 커서는 base64url `{s: seq}`다(epoch가 없고 `completedOccurrenceAt`도 내지 않는다). 프로젝트는 보관해도 목록에 남는다.
- **이식 시 주의**: 지운 작업을 가리키는 `dependsOn`이 그대로 남는다. 그래서 그 의존 작업을 `dependsOn` 없이 고치면 404가 난다. 이것은 기준 구현의 결함으로 보고, Vikunja와 Rust 쪽 동작(간선 제거)을 따른다.

### 4.11 운영 저장소: Vikunja 어댑터 [Vikunja]

**위치**: `packages/provider-vikunja/src/*`(클라이언트, 어댑터, 저장소 포트와 메모리 구현), `services/api/src/adapters/vikunja/*`(PostgreSQL 저장소, 계정·토큰, 조립, 리컨실러). `PROVIDER=vikunja`일 때 `app.ts`가 `createVikunjaRepositories`로 조립한다. 매핑·planner 필드·저널 저장소 인스턴스를 작업·프로젝트 어댑터가 함께 쓴다.

**설정**

| 변수 | 기본 | 뜻 |
|---|---|---|
| `PROVIDER` | `memory` | `vikunja`이면 이 어댑터 |
| `VIKUNJA_URL` | 없음(필수) | 기본 URL, 요청 경로는 `<url>/api/v2/...` |
| `VIKUNJA_TOKEN_FILE` | 없음 | 소유자 id → 토큰 JSON(`{"tokens":{…}}` 형태도 허용). `token_secret_ref = default`가 쓴다 |
| `VIKUNJA_SECRETS_DIR` | 없음 | `file:` 참조가 가리킬 수 있는 디렉터리 |
| `VIKUNJA_RECONCILE_INTERVAL_MS` | `vikunja` + `DATABASE_URL`이면 300000, 아니면 0 | 리컨실러 주기, 0은 끔 |
| `DATABASE_URL` | — | 리컨실러 리더 잠금 전용 연결에도 쓴다 |

**4.11.1 소유자 계정과 토큰** (`owner-accounts.ts`)
- `vikunja_owner_account` 행이 planner 소유자와 Vikunja 사용자·토큰 참조를 잇는다. 행은 API가 아니라 외부 도구(`scripts/local/stack.mjs`가 `default` 참조로 upsert)가 만든다.
- 참조 형식은 셋이다. `env:VIKUNJA_TOKEN_*`(이 접두사만, `VIKUNJA_TOKEN_FILE`은 제외), `file:<경로>`(realpath가 `VIKUNJA_TOKEN_FILE`이거나 `VIKUNJA_SECRETS_DIR` 안이어야 한다. `O_NOFOLLOW`로 연 뒤 dev/ino와 `/proc/self/fd` 경로를 다시 확인한다), `default`. 맨 경로는 받지 않는다. 평문 토큰은 메모리에만 있고 DB·로그·오류 메시지에 남지 않는다.
- **부팅 시 한 번만 읽는다.** 토큰 하나라도 풀지 못하면 부팅이 실패한다. 새 계정을 반영하려면 재시작해야 한다. 계정이 없는 소유자는 `get` → null, `list` → 빈 페이지, 쓰기와 `getInbox` → 404(`owner`). 그래서 그 사용자의 `listProjects`도 404다.

**4.11.2 클라이언트** (`client.ts`)
- 시도마다 타임아웃 10초. 재시도는 GET에만 최대 2회(5xx·타임아웃·네트워크 오류), 대기 100·200ms. 한 호출의 상한은 `vikunjaCallBudgetMs()` = 30.3초이고, 인테이크 승계 창(`PROVIDER_MAX_CALL_MS`, 기본 40초, §7)은 이보다 길어야 한다. 쓰기는 merge-patch이고, 쓰기에 대한 304는 성공한 no-op으로 본다. 목록은 페이지당 50개씩 끝까지 읽는다.
- 오류 매핑: 404·403·Vikunja 코드 4002/4040/3001 → `NotFoundError`(403도 404로 숨긴다). 400·422·코드 2002 → `ValidationFailedError`. 401 → `ProviderUnavailableError(reason=provider_auth)`. 그 밖 → `ProviderUnavailableError`. 2xx인데 본문이 JSON이 아니어도 503.
- 취소: `AsyncLocalStorage`로 요청·종료 신호와 인테이크 승인 펜스(`runWithProviderRequestGuard`의 `beforeRequest`)를 시도마다 확인한다. 끊긴 뒤에는 새 요청을 시작하지 않는다(§7).

**4.11.3 매핑·planner 필드·마커**
- `MappingStore`(`PgMappingStore` → `vikunja_mapping`): planner UUID ↔ Vikunja id, 소유자, `localVersion`(**planner가 버전의 주인**), 마지막 ETag, `externalUpdatedAt`(내려가지 않는 워터마크), `contentFingerprint`(제목·마커를 뺀 설명·done·마감·프로젝트·정렬한 `blocked` 관계의 JSON), `needsReconcile`, `pendingCompletion`, `inbox`, `deletedAt`. `put(…, {expectedLocalVersion})`은 조건부 UPDATE(CAS)이고, 실패하면 `VersionConflictError`. `markInbox`는 한 트랜잭션에서 다른 표식을 지우고 대상에 표식을 단다.
- `PlannerFieldStore`(`PgPlannerFieldStore` → `vikunja_planner_fields`): Vikunja에 없는 `splittable`, `session`, `priority`(Vikunja의 priority 열은 일부러 쓰지 않는다), `status`(`in_progress` 복원용), `dependsOn`(관계의 거울, 읽을 때는 원격 관계가 기준). 행이 없으면 기본값 `{splittable:false, priority:2, status:'todo', dependsOn:[]}`. 쓸 때 매핑에서 `owner_id`를 복사하고, 매핑이 없으면 거부한다.
- 필드 대응: `title` ↔ `title`, `description` ↔ `description` + 꼬리 마커 `<!-- ohmydate:<uuid> -->`(읽을 때 제거, 고아 복구용), `dueAt` ↔ `due_date`(`0001-01-01T00:00:00Z`는 없음으로 본다), `status` ↔ `done`(done이면 `done`, 아니면 planner 필드가 `in_progress`일 때만 `in_progress`, 그 밖은 `todo`), `dependsOn` ↔ `related_tasks.blocked`(매핑된 살아 있는 작업만), `projectId` ↔ `project_id`의 매핑. `createdAt`/`updatedAt`은 Vikunja 값이 아니라 매핑의 planner 시각이다.

**4.11.4 작업 쓰기 흐름**
- **공통 전처리**: 소유자의 첫 사용이면 저널 스냅샷(§4.11.6). 매핑에 `needsReconcile`나 `pendingCompletion`이 있으면 먼저 원격을 읽어 정리한다. 그다음 버전을 확인한다. 그다음 원격을 읽어 매핑 기준과 다르면(ETag 이동이나 지문 변화. 단, 자기 관계 쓰기 직후의 ETag 이동은 제외) 외부 변경으로 보고 버전 +1을 커밋하고 저널에 쓴 뒤 412를 던진다. **조회는 이 감지를 하지 않는다**: Vikunja에서 직접 고친 내용이 다음 쓰기나 리컨실러 전까지 옛 버전 번호로 보일 수 있다.
- **create**: POST(제목, 마커 붙은 설명, done, 마감) → GET(ETag) → 매핑 v1 → planner 필드 → 관계 생성. 관계 생성이 실패하면 원격 작업을 삭제한 뒤 완전 삭제한다. 그것도 실패하면 마커와 매핑을 남겨 고아 복구에 맡긴다. 끝으로 저널. `plannedId`가 있으면 먼저 매핑을 찾고, 없으면 대상 프로젝트의 작업에서 마커가 같은 고아를 찾아 채택한다(빠진 관계만 추가). 사용자가 Vikunja에서 마커를 지우면 중복이 생길 수 있는데, 알려진 한계로 받아들였다(ADR-020 §3).
- **update**: PATCH와 관계 차이(지울 것 먼저, 더할 것 나중)를 적용 → 다시 GET → CAS로 매핑 version +1 → planner 필드 → 저널. planner 필드는 원격 쓰기가 다 성공한 뒤에만 커밋된다(staging). 원격 쓰기가 일부만 됐거나 503이면 `needsReconcile`을 표시하고, 다음 읽기나 쓰기가 원격 상태로 정리한다. 4xx이고 아무 쓰기도 적용되지 않았으면 표시하지 않는다.
- **complete**: 이미 done이면 no-op. 아니면 `pending_completion`(expectedVersion, 시각, 이전 마감)을 먼저 저장하고 `done:true`를 PATCH한다. 반복 작업은 Vikunja가 곧바로 다시 열고 마감을 미룬다. 그러면 결과 상태는 `todo`에 다음 마감이고 버전은 +1이다. 저널에는 `completedOccurrenceAt`(이전 마감, 마감이 없었으면 완료 시각)이 남는다. 응답을 잃으면 정리 과정이 원격의 done이나 마감 이동을 보고 완료 기록을 정확히 한 번 남긴다. 반복 설정은 planner API에 없고 Vikunja UI에서만 생긴다.
- **softDelete**: Vikunja DELETE(휴지통) → 매핑 tombstone(version +1, `deletedAt`) → 저널. 그다음 매핑 지문이 지운 작업을 가리키는 의존 작업들을 다시 읽어 정리한다(최대 50개, `DELETED_DEPENDENT_RESCAN_LIMIT`). 그 작업들은 `dependsOn`에서 빠지고 version +1이 된다. 이 후속 처리는 최선 노력이고 실패하면 다음 폴링이 다시 한다(FU-81).
- **CAS 경쟁**(`#putWithPrecondition`): 매핑 쓰기는 모두 `localVersion` CAS다. 지면 현재 행을 다시 읽어, 같은 원격 상태(지문·삭제 표식이 같음)면 그 버전을 채택하고 저널을 쓰지 않는다. 다르면 현재 버전 +1로 한 번 더 시도한다. 버전은 되돌아가거나 재사용되지 않는다.
- **동시성 한계**: Vikunja는 쓰기에 전제 조건이 없다. 읽기와 쓰기 사이의 경쟁 창은 닫을 수 없고, 작업마다 planner 쪽 작성자가 하나라고 가정한다(`strictConcurrency: false`).
- **수치**: 자기 관계 쓰기 뒤 ETag 이동 유예 10초(`SELF_TOUCH_GRACE_MS`, FU-73), 원격 스캔 겹침 1초.

**4.11.5 프로젝트와 Inbox** (`project-repository.ts`)
- create: Vikunja `POST /projects` 후 매핑 v1. `idemKey`는 무시한다. 제목 검사는 250자까지만 한다(HTTP 스키마가 200으로 먼저 막는다).
- get과 list는 **매핑된** 프로젝트만 보여 준다. Vikunja UI에서 만든 프로젝트와 가상 프로젝트(음수 id)는 보이지 않는다. 버전은 매핑의 `localVersion`이고, Vikunja에서 직접 이름을 바꾸면 버전 변화 없이 다음 조회에 보인다.
- Inbox 결정 순서: ① Vikunja 사용자 설정의 `default_project_id`(API 토큰은 401이라 대개 건너뛴다. 5xx는 503으로 올린다) ② `is_inbox` 표식이 있는 매핑 ③ 제목이 대소문자 무시로 `inbox`인 첫 살아 있는 프로젝트 ④ 새로 `Inbox` 생성. 기본 프로젝트 설정 쓰기는 최선 노력이다. 매핑에 `markInbox`를 하고, 기존 normal 프로젝트가 Inbox가 되면 kind가 바뀌므로 버전을 +1 한다. 조회할 때마다 kind를 다시 계산한다(결정된 기본 프로젝트가 표식보다 우선). 동시 생성은 프로세스 안에서는 합치고, 프로세스 사이에서는 부분 유니크 인덱스로 막은 뒤 다시 읽는다. **프로젝트 조회 한 번마다 설정·프로젝트 조회가 따라간다**(성능 주의).

**4.11.6 변경 저널과 `listChangedSince`** (`change-journal-store.ts`, `pg-change-journal-store.ts`, `cursor.ts`)
- 어댑터가 하는 모든 변경(생성, 수정, 완료, 삭제, 외부 변경의 정리)이 `vikunja_change_journal`에 `(owner, epoch, seq)`로 쌓인다. `seq`는 소유자의 epoch 행을 `FOR UPDATE`로 잠근 뒤 max+1로 정한다.
- epoch: DB 전체 epoch를 0으로 채운 소유자 id(`00000000-…`) 행에 저장한다. 소유자 행의 epoch가 다르면 그 소유자의 저널을 지우고 초기화한다. 소유자가 epoch 안에서 처음 쓰일 때 매핑된 모든 작업의 스냅샷(tombstone 먼저, 그다음 살아 있는 작업, 현재 버전)을 한 트랜잭션에서 정확히 한 번 넣는다.
- 커서: base64url JSON `{s, r, e, q, ep, o}`(저널 초, 원격 워터마크 초, 외부 id, seq, epoch, 소유자). 형식 오류, 다른 epoch, 다른 소유자, head를 넘는 seq이면 `CursorInvalidatedError`가 나고, 소비자는 `cursor = null`로 전체를 다시 동기화해야 한다.
- 호출할 때마다 원격 정리를 먼저 한다. `updated >= 워터마크`(커서가 null이면 0, 곧 전체)로 작업을 훑어 매핑된 작업마다 GET으로 비교·정리하고, `/tasks/deleted`로 외부 삭제를 tombstone하며, 지운 작업의 의존 작업을 정리한다. 다음 워터마크는 관측된 최대 `updated` − 1초이고, planner 시계로는 정하지 않는다(FU-14).
- **소비자는 리컨실러 하나뿐이다.** HTTP로 노출되지 않고 제품 기능도 `completedOccurrenceAt`을 읽지 않는다. 저널은 epoch가 바뀔 때 말고는 지워지지 않는다.

**4.11.7 리컨실러** (`reconciler.ts`)
- 주기(기본 5분)마다 소유자 목록(계정 행 + `needs_reconcile` 매핑이 있는 소유자)을 구한다. 그다음 전용 연결에서 세션 수준 `pg_try_advisory_lock(5196101)`을 얻은 리더만 소유자마다 `listChangedSince(owner, null)`을 부른다. 곧 매 주기가 **전체 원격 스캔과 전체 저널 읽기**다.
- 소유자 사이마다 잠금 연결에 질의 한 번을 보내 리더십을 확인하고, 잃으면 중단한다. 잠금 질의 타임아웃 5초, 서버 keepalive 30/10/3. 실행 중인 주기가 있으면 건너뛴다. 소유자 하나의 실패는 경고만 남긴다. 종료 시 진행 중인 주기를 기다린다.

**4.11.8 Vikunja 경로의 관찰된 특성**(이식 때 버릴 것)
- Vikunja에서 직접 만든 작업과 프로젝트는 planner에 보이지 않는다(가져오기 없음). 휴지통에서 되살린 작업도 planner에서는 삭제된 상태로 남는다.
- 작업 목록은 원격 전체 목록 + 매핑된 작업마다 GET(N+1)을 한 뒤 메모리에서 거르고 페이지를 자른다. 순환 검사도 노드마다 GET을 한다.
- 작업이 Vikunja UI에서 매핑 없는 프로젝트로 옮겨지면 그 작업을 만드는 과정에서 `NotFoundError('project')`가 나서 목록 전체가 404가 된다(코드에서 추론).
- `in_progress`·우선순위·세션은 PostgreSQL에만 있어서, Vikunja만 보는 사용자는 이 값을 볼 수 없다.

### 4.12 planner 측 작업 식별 행 (`planner-task-identity.ts`)

- **책임**: 계획·인테이크 테이블의 FK(`estimate.task_id`, `schedule_block.task_id`, `work_session.task_id`, `estimation_feedback.task_id`)가 가리킬 `task`·`project` 행을 만든다.
- **호출자**: 계획 승인(`pg-planning-store`), 재계획 승인(`pg-replan-store`), 인테이크 초안 승인(`pg-intake-approval-repository`). 셋 다 각자의 트랜잭션 안에서 부른다.
- **규칙**: 같은 `id`의 행이 이미 있으면 아무것도 쓰지 않는 삽입이다(처음 한 번만 들어간다). 프로젝트 행은 제목을 알면 그 제목, 모르면 `planner cache`로, `kind = normal`로 만든다. 작업 행에는 그 순간의 제목·상태·마감·분할·세션·우선순위를 넣는다. 다른 소유자와 id가 겹치면 복합 FK가 실패하고, 호출자가 409로 바꾼다.
- **이식 시 주의**: 코드 어디에서도 이 행을 **UPDATE하지 않는다**. 그래서 `title_cache`·`status_cache`·`deleted_at`은 처음 쓴 값으로 굳는다. 그런데도 계획·오늘 저장소는 `status_cache = 'done'`이나 `deleted_at`으로 "더 이상 배치할 수 없는 작업"을 거르고, Google 내보내기는 `title_cache`를 제목으로 쓴다(§5, §6, §8). 한 번도 계획에 들어간 적 없는 작업에는 행이 없어서, 그 작업으로 세션을 시작하면 FK 실패 → 422가 된다(§6). Rust 코어에서는 `task`가 진짜 저장소이므로 이 캐시 계층은 없어진다.

### 4.13 공유 저장소 계약 스위트 (`packages/testkit`)

`describeTaskRepositoryContract(name, factory)`(`task-repository-contract.ts`)를 메모리 구현, Vikunja 라이브, Vikunja + PostgreSQL 저장소가 모두 통과한다. 함께 주는 것은 `FakeClock`(수동으로 시계를 진행)과 결정적 `IdGenerator`다. 모든 작업 저장소가 지켜야 하는 불변식은 다음과 같다.
- 생성한 작업: UUIDv7 id, 요청 소유자·프로젝트, `status = todo`, version 1, `dependsOn = []`. `dueAt`은 다른 오프셋으로 넣어도 같은 순간으로 저장되고, `get` 결과가 생성 응답과 같다.
- 같은 `plannedId`로 두 번 만들어도 작업은 하나다.
- 목록: 소유자 범위. 프로젝트·상태로 거른 결과가 정확하다. 남의 프로젝트로 거르면 빈 페이지. 커서로 넘기는 도중에 끼어든 생성과 같은 ms에 생긴 작업도 중복·누락 없이 나온다.
- update: version +1, `updatedAt` 변경, `null`로 지우기. 검증 실패(빈 제목, 오프셋 없는 시각)는 상태와 변경 피드를 바꾸지 않는다. 낡은 버전은 `VersionConflictError`.
- complete: 첫 완료는 +1, 반복 완료는 버전 불변. 낡은 버전, 완료 후 옛 버전, 남의 소유자는 상태도 피드도 바꾸지 않고 거부된다.
- softDelete: 낡은 버전이면 거부. 성공하면 version +1을 돌려주고 `get`·`list`에서 사라진다.
- 순환은 `DependencyCycleError`. 남의 작업에 대한 의존, 남의·없는 프로젝트 참조(생성과 이동)는 `NotFoundError`이고 아무것도 쓰지 않는다. 소유자 격리는 403이 아니라 404다.
- Inbox: `projectId` 없이 만든 작업들은 같은 Inbox에 들어간다(`kind inbox`, 제목 `Inbox`, 목록에 보이고 남에게는 null). 동시 `getInbox`도 하나만 만든다. 목록에 Inbox는 하나뿐. `ProjectCreate`로는 만들 수 없다. Inbox 보관은 422이고 이름 변경은 된다.
- 프로젝트 이름 변경·보관·복원: 변경마다 +1. 낡은 버전 412, 남의 소유자 404, 공백 제목 422. 보관과 복원이 작업의 프로젝트·버전을 바꾸지 않는다. 보관한 프로젝트의 목록 표시와 이름 변경은 Vikunja 때문에 일부러 시험하지 않는다.
- 변경 피드: 소유자 범위. 생성·수정·삭제가 순서대로 정확히 한 번 나오고, 삭제에는 `deletedAt`이 붙는다. 같은 ms의 변경도 빠지지 않는다. 비운 뒤 다시 읽으면 빈 결과이고, 그 커서에서 이어서 읽을 수 있다. null 커서는 처음부터 다시 준다.
- `strictConcurrency`일 때만: 같은 버전의 동시 수정 중 하나만 성공한다. 동시 수정과 삭제, 수정과 완료가 서로를 덮어쓰지 않는다. 동시에 순환을 만드는 두 의존 패치 중 하나만 성공한다.
- `idempotentCreate`일 때만: 같은 키·같은 본문의 동시 생성은 하나의 응답과 하나의 변경 기록. 다른 본문은 `IdempotencyMismatchError`이고 아무것도 쓰지 않는다. 수정·완료·삭제 뒤에 다시 보내도 처음 응답을 그대로 준다.

### 4.14 관계형 데이터 모델 — 공통 규약

- **위치**: `services/api/migrations/NNNN_name.sql`(+ `.down.sql`), 실행기 `services/api/src/db/migrate.ts`, Kysely 스키마 `services/api/src/db/types.ts`.
- **실행기**: `schema_migrations(filename, sha256, down_sha256, applied_at)`. 아직 적용하지 않은 파일을 한 트랜잭션에서 `pg_advisory_xact_lock(5196100, 1)` 아래 적용한다. 이미 적용한 파일(down 파일 포함)의 체크섬이 바뀌었거나 파일이 사라졌거나, 적용된 번호보다 작은 새 파일이 있으면 거부한다(앞으로만 간다). `rollbackLatest`는 마지막 것 하나를 되돌린다. 시험은 스키마를 하나씩 따로 쓴다(`search_path`).
- **`types.ts`**: 손으로 쓴 Kysely 인터페이스와 런타임 목록 `databaseTables`(열마다 종류·nullable·기본값 유무). 시험이 이 목록을 `information_schema`와 대조한다. JSONB는 `jsonb()` 헬퍼로만 쓴다. `date` 열은 `YYYY-MM-DD` 문자열로 읽는다(호스트 시간대 때문에 날짜가 밀리는 것을 막으려고 pg 파서를 전역으로 바꾼다).
- **표준 열**(아래 표에서 따로 적지 않으면 있다): `id uuid PK`(앱의 UUIDv7, DB 기본값 없음), `owner_id → user(id)`, `created_at`/`updated_at timestamptz DEFAULT now()`, `version int DEFAULT 1 CHECK > 0`, `UNIQUE(id, owner_id)`. 자식 FK는 `(부모_id, owner_id)` 복합키라 **다른 소유자의 행을 가리킬 수 없다**.
- **ON DELETE**: `owner_id → user`는 기본이 동작 없음(사용자 삭제를 막는다)이고, `auth_session`, `user_availability_version`, `replan_suppression`, Google 네 테이블만 CASCADE다. 부모 → 자식 CASCADE는 표에 적는다.
- **시간**: 모두 `timestamptz`(UTC). 현지 시각은 `HH:MM` 텍스트, 날짜는 `date`. DB 기본값 `now()`는 DB 시계라서 앱 `Clock`과 다를 수 있다. 이식할 때는 `Clock`에서 채운다.
- **PostgreSQL 전용 기능**: `btree_gist` 확장과 EXCLUDE 제약, 생성 `tsvector` 열과 GIN, 부분 유니크 인덱스, DEFERRABLE FK, 단조 증가 트리거, `text[]`, `bytea`. 0002의 백필만 DB `uuidv7()`(PostgreSQL 18)을 쓴다.
- **코드가 읽지 않는 테이블**: `outbox_event`(트랜잭션 안에서 쓰기만 하고 소비자 없음), `audit_event`, `estimate_evidence`(쓰기만), `job`, `inbox_event`, `task_dependency`, `external_provider_mapping`(읽기·쓰기 모두 없음). `user.llm_consent`, `task.earliest_start_at`, `task.provider_etag`도 쓰이지 않는다.

### 4.15 테이블 참조 (53개 + `schema_migrations`)

**계정·인증**

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `user` | 계정 | `email`, `password_hash`, `time_zone`(기본 `UTC`), `locale`(기본 `en`), `settings` jsonb(`settings.llm` 동의·예산) | `UNIQUE(email)`. `owner_id` 없음 | `llm_consent` 미사용 |
| `auth_session` | 로그인 세션(0015) | PK `id_hash`, `user_id`, `csrf_token_hash`, `last_seen_at`, `expires_at` | 두 해시가 SHA-256 소문자 hex. `user` ON DELETE CASCADE | 원문 쿠키는 저장하지 않음. id·version 없음. 동작은 §2 |

**작업·프로젝트(planner 측)**

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `project` | 프로젝트. Vikunja 모드에서는 FK용 식별·캐시 | `title`, `kind`, `archived`, `deleted_at` | `kind ∈ {inbox, normal}`. 부분 유니크: 소유자당 살아 있는 inbox 1개 | 식별 행은 언제나 `normal`로 만든다 |
| `task` | 작업. Vikunja 모드에서는 식별·캐시(§4.12) | `project_id`(NOT NULL, 0002), `title_cache`, `status_cache`, `due_at`, `splittable`(기본 true), `min/max_session_min`, `priority`(기본 2), `deleted_at` | FK `(project_id, owner_id) → project`(동작 없음). 상태 3값, 우선순위 1–4, 세션 > 0이고 min ≤ max | 처음 쓴 값으로 굳음. DB 기본값 `splittable = true`는 도메인 기본값 false와 다르다(식별 행은 값을 늘 넣으므로 쓰이지 않는다) |
| `task_dependency` | 의존 간선 | PK `(task_id, depends_on_task_id)`, `kind` | 자기 간선 금지, `kind = finish_to_start`. 두 복합 FK가 같은 `owner_id`를 공유하고 CASCADE | 코드에서 쓰지 않음. Rust에서는 진짜 저장소 후보 |
| `external_provider_mapping` | 범용 외부 매핑(초기 설계) | `entity_type`, `entity_id`, `provider`, `external_id`, `local_version` | `UNIQUE(provider, entity_type, external_id)`, `UNIQUE(entity_type, entity_id, provider)` | 미사용. `vikunja_mapping`이 대신함 |

**Vikunja 어댑터** [Vikunja] — 모두 `owner_id`에 FK가 없다(계약 스위트가 합성 소유자를 쓰기 때문).

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `vikunja_mapping` | UUID ↔ Vikunja id | PK `(entity_type, entity_id)`, `external_id`, `local_version`, `external_etag`, `external_updated_at`, `content_fingerprint`, `needs_reconcile`, `pending_completion` jsonb, `is_inbox`, `deleted_at` | `UNIQUE(entity_type, external_id)`. `is_inbox`는 project만. 부분 유니크 `(owner_id) WHERE is_inbox`(삭제된 행 포함) | §4.11.3 |
| `vikunja_planner_fields` | Vikunja에 없는 작업 필드 | PK `task_id`, `owner_id`, `fields` jsonb | — | §4.11.3 |
| `vikunja_change_journal` | 변경 피드 | PK `(owner_id, epoch, seq)`, `task_id`, `external_id`, `version`, `deleted_at`, `completed_occurrence_at`, `at` | `seq > 0`, `version > 0` | 덧붙이기만 함. 압축 없음 |
| `vikunja_journal_epoch` | epoch와 스냅샷 표식, 덧붙이기 잠금 행 | PK `owner_id`, `epoch`, `snapshot_done` | 0으로 채운 소유자 id = DB 전체 epoch | §4.11.6 |
| `vikunja_owner_account` | 소유자 ↔ Vikunja 계정 | PK `owner_id`, `vikunja_user_id`, `token_secret_ref` | `vikunja_user_id > 0`, 참조는 비어 있지 않음 | 비밀 자체는 저장하지 않음 |

**공통 인프라**

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `idempotency_record` | 멱등 키 예약·응답 | `key`, `route`, `request_hash`, `response`, `status`, `expires_at` | `UNIQUE(owner_id, key)`, `status ∈ {pending, completed}` | 동작은 §2 |
| `outbox_event` | 변경 이벤트 | `topic`, `payload`, `available_at`, `attempts`, `processed_at` | `attempts ≥ 0`. 처리 안 된 행만 담는 부분 인덱스 | 주제: `task.created/updated/completed/deleted`, `plan.approved`, `intake.draft_approved`, `replan.proposed`. 소비자 없음 |
| `inbox_event` | 웹훅 중복 제거 | `provider`, `event_hash` | `UNIQUE(provider, event_hash)` | 미사용 |
| `audit_event` | 감사 기록 | `actor`, `action`, `entity`, `entity_id`, `diff_summary` | `actor ∈ {user, system, agent}` | 계획·노트 저장소가 씀. 읽는 곳 없음 |
| `job` | 작업 큐 | `kind`, `run_at`, `lease_until`, `attempts`, `unique_key`, `status` | 상태 4값. 부분 유니크 `unique_key WHERE status = 'pending'` | 미사용(배경 작업은 프로세스 안 타이머, §2) |

**목표·템플릿·인테이크·추정·AI** (동작은 §7)

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `goal` | 목표 | `title`, `target_date` date, `status`, `deleted_at` | `status ∈ {active, completed, archived}` | |
| `task_template` | 작업 템플릿 | `name`, `steps` jsonb, `stats` jsonb, `source`, `confidence`, `deleted_at` | `source ∈ {user, system}`, 신뢰도 0–1 | |
| `task_type_fingerprint` | 유사 작업 감지 | `template_id`, `tags` text[], `keywords` tsvector(GIN), `meta`, `false_positive_count` | → `task_template` CASCADE, 오탐 수 ≥ 0 | |
| `intake_session` | 인테이크 세션 | `state`, `input`, `detected_type`, `goal_id`, `template_id`, `round`, `manual`, `error` | 상태 11값(§4.7), `round > 0`. goal·template 복합 FK(동작 없음) | |
| `intake_answer` | 질문 답 | `session_id`, `question_key`, `question_text`, `answer`, `skipped` | → 세션 CASCADE | |
| `intake_approval` | 정확히 한 번 승인하는 원장 | PK `session_id`, `draft_version`, `state`, `lease_expires_at`, `idempotency_key`, `holder_token`, `last_call_started_at` | → 세션 CASCADE. `state ∈ {in_progress, completed, failed}`, `draft_version > 0` | id·version 없음 |
| `intake_approval_step` | 단계별 생성 상태 | PK `(session_id, step_key)`, `planned_task_id`, `state`, `task_id`, `dependency_state` | → `intake_approval` CASCADE. `state ∈ {pending, created, unknown}` | `owner_id` 없음 |
| `estimate` | 작업 추정 | `task_id`, `p50_min`, `p90_min`, `method`, `confidence`, `is_current` | → `task` CASCADE. P50 ≥ 0, P90 ≥ P50, `method ∈ {prior, template, personal, llm}`, 신뢰도 0–1. 부분 유니크: 작업당 현재 추정 1개 | |
| `estimate_evidence` | 추정 근거 | `estimate_id`, `kind`, `ref`, `summary` | → `estimate` CASCADE | 쓰기만 함 |
| `agent_run` | LLM 호출 메타데이터 | `purpose`, `prompt_id_version`, `model`, `provider`, 토큰, `cost_usd`, `latency_ms`, `status`, `redaction_report` | 수치 ≥ 0. `status ∈ {pending, succeeded, failed, budget_exceeded, cancelled}`(0014) | 프롬프트·응답 본문 없음 |
| `agent_proposal` | LLM 제안 | `run_id`, `kind`, `payload`, `schema_ok`, `policy_ok`, `constraint_ok`, `decision` | → `agent_run` CASCADE. `decision ∈ {pending, approved, rejected, expired}` | |
| `llm_spend` | 비용 예약·정산 원장(0011) | `agent_run_id`(FK 없음), `purpose`, `state`, `reserved_usd`, `actual_usd`, 토큰, `settled_at`, `settle_reason` | `state ∈ {reserved, settled, released}`. 정산 ⇔ `settled_at` ⇔ `settle_reason ∈ {actual, reserved_fallback, recovered}`. cached ≤ input | version·updated_at 없음 |

**가용 시간·계획·재계획** (동작은 §5)

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `commitment_event` | 고정 약속 | `title`, `start_at`, `end_at`, `rrule`, `time_zone`, `source`, `external_calendar_id/event_id/etag`, `deleted_at` | 제목 1–200, `end > start`, rrule 5–500자. `source ∈ {manual, caldav, vikunja, google}`. 외부 참조는 `google`일 때만 있고 반드시 있음(그때 rrule 없음). 부분 유니크: 살아 있는 Google 참조 | GiST 범위 인덱스 |
| `availability_rule` | 주간 가용 규칙 | `weekday`, `start_local`, `end_local`, `time_zone`, `kind` | 요일 1–7, `HH:MM`(끝은 `24:00` 허용), 시작 < 끝, `kind ∈ {work, focus, rest}` | |
| `availability_exception` | 날짜 예외 | `date`, `kind`, `start_local`, `end_local` | `kind ∈ {off, extra}`. `extra`면 창이 필수 | |
| `user_availability_version` | 가용 버전·설정 | PK `owner_id`, `version`, `time_zone`, `prefs` jsonb | `user` CASCADE. 트리거가 버전을 엄격 증가로 강제(위반은 23514). `prefs` 기본값: 하루 집중 ≤ 240분, 60분마다 15분 휴식, 08:00–18:00, `riskLevel p50` | 계획 승인 `If-Match: W/"availability:<n>"` |
| `plan` | 계획 | `scope` jsonb, `status`, `current_version_id`, `availability_version`, `horizon_start/end`, `time_zone`, `deleted_at` | `status ∈ {draft, active, superseded}`, 기간 끝 > 시작. `(current_version_id, id, owner_id) → plan_version`은 DEFERRABLE INITIALLY DEFERRED | |
| `plan_candidate` | 후보안 | `plan_id`, `policy`, `blocks`, `metrics`, `explanation`, `feasible`, `deficit_min`, `input_hash`, `generator_version` | → `plan` CASCADE. `policy ∈ {front_loaded, balanced, focus_blocked}`, 부족분 ≥ 0 | |
| `plan_version` | 승인된 버전 | `plan_id`, `seq`, `candidate_id`, `reason`, `created_by`, `availability_version` | → `plan` CASCADE. `UNIQUE(plan_id, seq)`, `UNIQUE(id, plan_id, owner_id)`, `created_by ∈ {user, replan}` | `candidate_id`는 일부러 FK 없음(후보 보존 기간 30일) |
| `schedule_block` | 배치된 시간 블록 | `plan_version_id`, `task_id`, `start_at`, `end_at`, `locked`, `status` | → 버전 CASCADE, → `task`(동작 없음). `end > start`, 상태 5값. **EXCLUDE: 소유자별로 `superseded`가 아닌 블록끼리 시간이 겹치면 안 됨** | |
| `schedule_approval` | 승인 기록 | `plan_version_id`, `approved_at`, `idempotency_key`, `availability_version` | → 버전 CASCADE. `idempotency_key`는 **전역** 유니크 | |
| `replan_proposal` | 재계획 제안 | `plan_id`, `base_plan_version_id`, `result_plan_version_id`, `trigger_kind`, `reason_code`, `payload`, `state`, `expires_at` | 계획·기준 버전 CASCADE(같은 계획을 묶는 삼중 FK). 트리거 4값, 사유 5값, 상태 5값. 승인 ⇔ 결과 버전 있음. 만료 > 생성. 부분 유니크: 소유자·사유마다 pending 1개 | |
| `replan_suppression` | 거절된 사유 억제 | PK `(owner_id, reason_code)`, `until` | `user` CASCADE. `until > created_at` | |

**오늘·세션·피드백·알림·내보내기** (동작은 §6)

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `work_session` | 집중 세션 | `task_id`, `block_id`, `state`, `started_at`, `ended_at`, `focused_sec`, `paused_sec`, `client_id` | → `task`·`schedule_block`(동작 없음). 상태 4값. 끝난 상태 ⇔ `ended_at`, `ended ≥ started`, 초 ≥ 0, `client_id` 1–200. **부분 유니크: 소유자당 active 세션 1개** | |
| `task_completion_review` | 세션 회고 | `session_id`, `outcome`, `reason_chips` text[], `note` | → 세션 CASCADE. 세션당 1개. `outcome ∈ {done, partial, blocked}`, 칩은 정해진 7값의 부분집합, 노트 ≤ 2000 | |
| `estimation_feedback` | 추정 학습 표본 | `task_id`, `estimated_p50`, `actual_focus_min`, `quality`, `excluded`(0012) | → `task`(동작 없음). 값 ≥ 0, `quality ∈ {ok, outlier, excluded}` | §4.6의 입력 |
| `notification` | 알림 | `kind`, `dedupe_key`, `scheduled_at`, `sent_at`, `channel`, `state` | 종류 6값. `UNIQUE(owner_id, dedupe_key)`. 채널 `in_app`/`push`. `sent` ⇒ `sent_at` 있음, `scheduled/failed/expired` ⇒ 없음 | |
| `push_subscription` | 웹 푸시 구독 | `endpoint`, `p256dh_ciphertext`, `auth_ciphertext`, `key_id`, `device_label` | `https://`, 9–2048자, **전역** 유니크. 암호문은 비어 있지 않음 | 평문 키 열 없음 |
| `export_job` | 데이터 내보내기 | `state`, `artifact` bytea, `content_type`, `size_bytes`, `failure_code`, `expires_at` | 상태 4값. `ready` ⇒ 산출물 키, `failed` ⇒ 실패 코드. 크기 ≤ 50 MiB | |
| `today_proposal` | 오늘 재조정 제안(0010) | `base_plan_version_id`, `availability_version`, `payload`, `state`, `expires_at` | → 버전 CASCADE. `state ∈ {pending, approved, expired}` | version·updated_at 없음 |

**노트** (동작은 §8)

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `context_document` | Markdown 노트 | `title`, `body_md`, `body_tsv`(생성 열), `sensitivity`, `llm_allowed`, `source`, `source_task_id`, `deleted_at` | 제목 1–200이고 공백만 불가. 본문 ≤ 262,144바이트. `source = task_description` ⇔ `source_task_id` 있음. 부분 유니크: 작업당 살아 있는 승격 노트 1개 | `tsvector`는 `simple` 설정(제목 가중치 A, 본문 B), GIN |
| `document_link` | 노트 ↔ 목표·프로젝트·작업 | `document_id`, `target_kind`, `target_id` | → 노트 CASCADE. `UNIQUE(owner, document, kind, target)` | 대상에 FK 없음(앱이 저장소로 확인) |
| `note_ai_usage` | 노트가 AI에 보내진 기록 | `document_id`, `agent_run_id`, `purpose`, `document_version`, `body_hash`, `section_hashes`, `sent_bytes` | 노트·실행 CASCADE. `UNIQUE(agent_run_id, document_id)`. 해시는 hex 형식(64자, 16자 × 1–64개) | 본문 없음 |

**Google 캘린더** (동작은 §8)

| 테이블 | 목적 | 주요 열 | 업무 규칙 제약 | 비고 |
|---|---|---|---|---|
| `google_calendar_connection` | 연결 | `status`, `refresh_token_ciphertext`, `token_key_id`, `granted_scopes`, `export_calendar_id`, `settings`, `last_sync_at`, `last_error` | `UNIQUE(owner_id)`. `disconnected` ⇔ 토큰 없음, 키 id ⇔ 토큰, 암호문 > 28바이트, `last_error`는 7값 | 액세스 토큰은 저장하지 않음 |
| `google_calendar` | 소유자의 캘린더 목록 | `connection_id`, `google_calendar_id`, `name`, `access_role`, `is_primary`, `selected`, `time_zone` | → 연결 CASCADE. `UNIQUE(owner, google_calendar_id)`, 권한 5값 | |
| `calendar_day_event` | 종일 일정 | `title`, `start_date`, `end_date`, 외부 참조, `deleted_at` | 시작 < 끝(날짜), `source = google`. 부분 유니크: 살아 있는 외부 참조 | 시간을 막지 않음 |
| `google_export_mapping` | 내보낸 이벤트 | `local_kind`, `local_key`, `google_calendar_id`, `google_event_id`, `fingerprint`, `ends_at` | `local_kind ∈ {block, commitment, summary}`. `UNIQUE(owner, kind, key)`, `UNIQUE(owner, calendar, event)`. fingerprint는 SHA-256 hex | |

---

## 5. 계획과 스케줄러

이 절은 계획을 만드는 순수 엔진 `packages/scheduler`와, 저장된 데이터를 그 엔진에 먹이고 결과를 저장·승인하는 API 모듈(계획 서비스, 저장 어댑터, 가용 시간, 약속, 반복 규칙)을 다룬다. 헤더·멱등 저장은 §2, operation 목록은 §3, 테이블 정의는 §4, Today·작업 세션·재계획 감지는 §6, AI는 §7, Google 가져오기는 §8이 맡는다.

### 5.1 모듈 지도와 흐름

| 모듈 | 위치 | 책임 |
|---|---|---|
| 공개 API | `packages/scheduler/src/index.ts` | `generate`, `validate`, `validateInput`, `deficit`, `computeAvailableSlots`, `maxLegalSessionMin`, `autoSplitMinSessionMin`, `taskRequiredMinutes`, 코드 목록, 상수 `GENERATOR_VERSION`(`m3-02.8`)·`POLICY_VERSION`(`1.0.0`)·`MAX_HORIZON_DAYS`(366)·`MAX_INPUT_MINUTES`(100000) |
| 입력·출력 타입 | `types.ts` | `ScheduleInput`, `PlanCandidate`, `PlanMetrics`, `Violation`, `InputIssue` |
| 시간 | `time.ts` | 시각 파싱, 로컬 날짜 분할(ADR-017), 5분 그리드 |
| 가용 슬롯 | `slots.ts` | 가용 규칙·예외·약속·잠금 블록 → 병합된 UTC 슬롯 |
| 요구량·세션 | `requirements.ts`, `sessions.ts` | 남은 분, H6가 허락하는 가장 긴 블록 |
| 정책 | `policies.ts` | 세 정책의 가중치·작업 순서·슬롯 규칙 |
| 생성기 | `generate.ts` | 탐욕 배치 + 수리 패스 + 국소 개선 + 재계획 + 지표·설명·다양성 |
| 검증기 | `validate.ts` | 입력 검사와 H0–H8 감사(생성기와 별개 구현) |
| 용량 | `explain.ts` | `deficit()`: 생성 전 용량 부족의 상한 |
| 코드 | `codes.ts` | 설명·위반·입력 문제·다양성 문장의 닫힌 코드와 파라미터 모양 |
| 해시·난수 | `hash.ts`, `prng.ts` | 의존성 없는 SHA-256과 정규 JSON, mulberry32 |
| 계획 서비스 | `services/api/src/application/plan-service.ts` | 입력 조립, 생성·재생성·편집 미리보기·승인, 가용 시간·약속·블록·목표 진입점 |
| 포트·오류 | `planning-ports.ts`, `planning-errors.ts` | `PlanningStore` 계약, 계획 전용 오류 3종 |
| 세션 경계 매핑 | `session-bounds.ts` | 작업 → 스케줄러 세션 경계(FU-96) |
| 반복 전개 | `rrule.ts` | 약속 RRULE 파싱·전개·자르기 |
| 저장 어댑터 | `adapters/pg-planning-store.ts` | PostgreSQL 구현, 승인·잠금 트랜잭션 |
| 설명 직렬화 | `adapters/explanation-json.ts` | 설명 코드의 jsonb 저장·복원 |

흐름: 가용 시간 + 약속(전개·기간으로 자름) + 승인 블록(이력/기존/잠금 분류) + 현재 추정 + 작업 → `assembleScheduleInput` → `generate`(정책마다 후보 1개) → `plan_candidate` 저장 → 편집 미리보기는 `validate`만 → 승인 트랜잭션이 최신 스냅샷으로 다시 조립·`validate` → `plan_version` + `schedule_block`.

`packages/scheduler` 전체에 대한 요약:
- **데이터**: 없음. 순수 함수이고 상태는 호출 하나의 메모리 안에만 있다. 의존성은 `temporal-polyfill` 하나(시간대 규칙은 그 안의 tzdata), Node 내장(`crypto` 포함)을 쓰지 않는다.
- **실패**: `generate`와 `validate`는 잘못된 입력에 예외를 던지지 않는다 — 각각 `input_rejected` 후보와 H8 위반을 돌려준다. `deficit`·`computeAvailableSlots`는 검사되지 않은 시각에서 파싱 `RangeError`를 던질 수 있다(생성기는 `validateInput`을 통과한 입력에만 부른다). 그 밖의 예외는 프로그래밍 오류 가드(전환 탐색 4096회)뿐이다.
- **설정**: 런타임 환경 변수 없음. 테스트만 `SCHED_PROPERTY_RUNS`·`SCHED_PROPERTY_HEAVY`·`SCHED_PERF_ASSERT`를 읽는다.
- **의존받음**: `plan-service`, `replan-service`, `today-service`(→ §6), 오라클 내보내기 스크립트.

### 5.2 스케줄러 입력 `ScheduleInput`

공통 규약: 시각은 ISO-8601(Temporal.Instant 규칙으로 파싱, ms보다 가는 값은 거부), 출력은 항상 UTC 표기. 로컬 시계는 `HH:mm`이고 `24:00`은 끝 값에서만 다음 날 자정. 날짜는 `YYYY-MM-DD`. 분 값은 전부 0–100000 정수. 입력 하나에 IANA 시간대 하나.

| 필드 | 뜻 |
|---|---|
| `now` | 현재. 새 배치는 `max(horizon.start, now)` 이후에서만 시작한다 |
| `timeZone` | 로컬 날짜·요일·시계 해석의 기준 |
| `horizon` | 계획 기간 `[start, end)`, 최대 366일 |
| `tasks[]` | 아래 표 |
| `availability[]` | 주간 규칙: `weekday`(ISO, 1=월 … 7=일), `startLocal` < `endLocal`, `kind`(`work`/`focus` — 스케줄러는 구분하지 않는다). 자정을 넘는 창은 지원하지 않으므로 두 규칙으로 나눈다 |
| `exceptions[]` | 날짜 예외: `date`, `kind`(`off`/`extra`), 시작·끝은 둘 다 있거나(시간 범위) 둘 다 없다(종일) |
| `commitments[]` | 약속 구간. 반복은 호출자가 미리 전개한다 |
| `lockedBlocks[]` | 움직이지 않는 블록. 감사(H1–H8)되고 작업 요구량에서 공제되며, 기간 검사(`H0_horizon`)만 면제 |
| `existingBlocks[]` | 선택. 이전 계획 블록. `start < now`면 **이력**(시간만 차지), 아니면 재계획이 유지하거나 옮길 수 있는 블록 |
| `affectedTaskIds[]` | 선택. 재계획이 반드시 풀어 줄 작업(FU-59). 모르는 id는 무시 |
| `prefs` | `maxDailyFocusMin`, `breakAfterMin`(0이면 휴식 규칙 끔), `breakMin`, `riskLevel`(`p50`/`p90`), `dayStartLocal`·`dayEndLocal`(스케줄러는 읽지 않고 해시에만 들어간다) |
| `seed` | 난수 시드. 옵션의 `seed`가 있으면 그것이 이긴다 |

| 작업 필드 | 뜻 |
|---|---|
| `id` | 입력 안에서 유일 |
| `estimate.p50Min`, `estimate.p90Min` | 추정 |
| `remainingMin` | 선택. 앞으로 필요한 분. 있으면 권위이고 이력을 공제하지 않는다. 없으면 위험 수준의 추정 전체를 다시 배치한다 |
| `splittable`, `minSessionMin`, `maxSessionMin` | 세션 규칙. 분할 가능이면 `minSessionMin ≥ 1` |
| `priority` | 1–4, 작은 수가 먼저 |
| `dependsOn[]` | 선행 작업 id |
| `dueAt`, `earliestStartAt`, `bufferBeforeDueMin`, `preferredWindows` | 선택. 선호 창은 중점의 로컬 시가 `morning` 6–12, `afternoon` 12–18, `evening` 18–24 |
| `autoSplit` | FU-96 표시(`break_after`/`daily_cap`). 설명 줄만 만든다 |

API(§5.13)가 채우는 것은 `id`, `dueAt`, `estimate`, `remainingMin`, 세션 경계, `autoSplit`, `priority`, `dependsOn`뿐이다. `earliestStartAt`·`bufferBeforeDueMin`·`preferredWindows`는 엔진만 지원하며 제품 경로에서는 늘 비어 있다.

`GenerateOptions`: `policies`(없으면 세 정책. 모르는 이름·중복은 빼고 **호출자 순서 유지**), `seed`, `maxLocalImprovement`(0–200으로 자름, 기본 200).

### 5.3 스케줄러 출력

`GenerateResult`는 `candidates[]`(요청 순서, 다양성 필터 뒤), 선택 `diversityNote`(영어, 500자 이하)와 `diversityNoteItems`(같은 순서의 코드)다.

| `PlanCandidate` 필드 | 뜻 |
|---|---|
| `policy` | 정책 이름 |
| `blocks[]` | 새로 놓거나 시드로 유지한 블록만. 잠금·이력 블록은 되풀이하지 않는다. 정렬은 (시작, `taskId` UTF-16, 끝) |
| `feasible` | 검증기 위반이 0개 |
| `deficitMin` | 이 후보의 H7 부족분(= `metrics.deficitMin`) |
| `capacityDeficitMin` | 생성 전 `deficit()`의 합계(상한) |
| `explanation[]`, `explanationItems[]` | 영어 문장과 그 코드. 길이가 같고 i번째끼리 짝 |
| `inputHash` | §5.12 |
| `generatorVersion` | `m3-02.8` |

blueprint 06 §1은 "validator를 통과한 후보만 반환"이라고 적지만, 코드는 불가능 후보도 부분 블록·위반·이유와 함께 `feasible=false`로 돌려준다(위반을 숨기지 않기 위해).

`resultHash`는 출력에 없다. 그 이름은 오라클 팩(§5.12)에서 결과 전체의 정규 JSON SHA-256을 가리킨다.

지표(`metrics`) — "점유 구간"은 잠금 + 이력 + 후보 블록 전부:

| 지표 | 정의 |
|---|---|
| `totalFocusMin` | 점유 구간 길이의 합(잠금·이력 포함) |
| `maxDailyLoadMin`, `avgDailyLoadMin` | 로컬 날짜별 부하(블록을 날짜 경계에서 쪼갬)의 최댓값, 그리고 부하가 0이 아닌 날짜 수로 나눈 평균 |
| `contextSwitches` | 시작순 점유 구간에서 이웃한 두 구간의 작업이 다르고 같은 로컬 날짜(앞 구간은 끝-1ms 기준)일 때의 수 |
| `minSlackMin` | 마감 있는 작업마다 `(dueAt − buffer − 그 작업의 마지막 점유 끝) / 분`의 최솟값(블록이 없으면 끝 대신 기간 시작). 마감이 하나도 없으면 기간 끝 − 마지막 점유 끝. 음수 가능 |
| `changedBlocks` | 후보 블록과 "옮길 수 있는 기존 블록"(미래·비잠금) 사이 키(작업 id·시작 ms·끝 ms의 조합)의 대칭차 크기 |
| `deficitMin` | 작업마다 `max(0, 요구 − (후보 + 잠금 분))`의 합. 이력은 배치로 치지 않는다 |
| `capacityDeficitMin` | §5.11 `deficit()` 합계 |
| `p90CoverageRatio` | Σmin(요구, 배치) / Σ요구, 요구가 0이면 1. 이름과 달리 선택된 위험 수준의 요구를 쓴다 |

### 5.4 시간: 로컬 날짜 분할과 가용 슬롯 (`time.ts`, `slots.ts`)

- **책임**: 로컬 벽시계 규칙을 DST를 포함해 UTC 구간으로 바꾼다.
- **로컬 날짜 분할(ADR-017)**: 구간을 ① IANA **오프셋이 바뀌는** 전환마다 자르고(약어만 바뀌는 전환은 무시), ② 각 일정 오프셋 조각을 그 오프셋으로 계산한 로컬 자정마다 자른다. 조각마다 날짜·요일·오프셋·로컬 자정 시각(건너뛴 자정이면 가상 시각)을 갖는다. 거꾸로 가는 전환 뒤에는 같은 날짜가 여러 조각에 나온다. 전환 탐색은 4096번에서 `RangeError`(현실 입력으로는 닿지 않는 프로그래밍 오류 가드).
- **슬롯 계산 순서**: 조각마다 — 그 날짜에 종일 `off`가 있으면 건너뜀 → 요일이 같은 규칙을 조각의 오프셋으로 투영해 조각과 교차 → 그 날짜의 `extra`(종일이면 조각 전체) 더함 → 시간 범위 `off` 뺌. 그 뒤 전체에서 약속과 잠금 블록을 빼고(이력 블록은 빼지 않는다 — 생성기의 점유 검사가 막는다), 기간으로 자르고, 안쪽으로 5분 그리드에 맞추고(시작 올림, 끝 내림, UTC epoch 기준), 병합한다. 시작·끝 중 하나만 있는 예외는 무시된다(입력 검사가 이미 거부).
- **DST 결과**: 봄에 건너뛰는 시각에 걸친 규칙은 그날 실제 시간이 줄고, 가을에 되풀이되는 시각은 두 조각이 모두 기여해 실제 시간이 늘어난다.
- **셀**: 생성기는 슬롯을 5분 셀로 나누고 셀마다 시작 시각의 로컬 날짜를 붙인다. 날짜별 부하·일일 상한은 이 날짜로 센다.
- **이식 시 주의**: 예외의 `date`는 문자열 비교다. 시계 파서는 `^(\d{1,2}):(\d{2})$`이고 `24:00`만 24시로 받는다. 검증기는 같은 분할을 **다른 방법**으로 다시 구현한다(§5.10).

### 5.5 요구량과 세션 크기

- **요구량** (`taskRequiredMinutes`): `remainingMin`이 있으면 `max(0, remainingMin)`, 없으면 `riskLevel`에 맞는 추정. 시작이 `now` 이전인 블록은 `now` 뒤 부분까지 통째로 이력이다. 그래서 호출자는 `remainingMin = 요구 − 이력 분`을 보내고, 진행 중인 분할 불가 작업은 0이 된다.
- **가장 긴 합법 블록** (`maxLegalSessionMin`, FU-96): `min(breakAfterMin(0 이하면 무한), maxDailyFocusMin)`을 5분으로 내린 값. 동률이면 이유는 `break_after`. 5분 미만이거나 무한이면 없음.
- **자동 분할 최소 세션** (`autoSplitMinSessionMin`): `max(5, min(기본 최소, cap/2를 5분으로 내림))`. 그래서 cap보다 긴 어떤 남은 분도 [최소, cap] 세션으로 나뉜다.
- **API 매핑** (`session-bounds.ts`의 `schedulingSessionBounds`) — 계획 생성·미리보기·승인·재생성·재계획·Today가 모두 이 하나를 쓰므로 생성된 후보가 그대로 승인된다:

| 작업 | 스케줄러에 보내는 경계 |
|---|---|
| 분할 가능(또는 작업 없음) | 작업의 `session.minMinutes`/`maxMinutes`, 없으면 30/90분 |
| 분할 불가, 남은 분 ≤ cap(또는 cap 없음) | 분할 불가, 최소 = 최대 = 남은 분 |
| 분할 불가, 남은 분 > cap | **스케줄링에서만** 분할 가능, [자동 분할 최소, cap], `autoSplit` 표시. 저장된 작업은 그대로 분할 불가 |
| 계획 집합 밖(잠금·이력만 감사용) | 분할 가능, 1–100000분 |

- **덩어리 나누기** (생성기 내부): 남은 분을 5분 단위 수 u로 내린다(나머지가 있으면 `estimate_not_grid_aligned`, 버린 분은 H7 부족이 된다). 분할 불가면 덩어리 1개. 분할 가능이면 minU = max(1, ⌈min/5⌉), maxU = max(minU, ⌊max/5⌋), 개수 k = max(1, ⌈u/maxU⌉). k·minU > u면 통째 1개(`session_bounds_infeasible`), 아니면 거의 같은 크기 k개 — 앞의 `u mod k`개가 한 단위 크다. 큰 덩어리부터 놓는다.

### 5.6 하드 제약과 소프트 목적

| 코드 | 규칙 | 생성기 | 검증기 판정 대상 |
|---|---|---|---|
| `H0_horizon` | 후보 블록은 기간 안 | 창으로 보장 | 후보만(잠금 면제) |
| `H0_unknown_task` | 블록의 작업이 `tasks`에 있음 | — | 후보 + 잠금 |
| H1 | 겹침 없음: 블록끼리, 약속과 | 점유 검사 | 후보·잠금끼리, 이력은 후보와만, 후보·잠금 대 약속 |
| H2 | 가용 시간 안 | 슬롯에서만 고름 | 후보 + 잠금 |
| H3 | 선행의 마지막 블록 끝 ≤ 후행의 첫 블록 시작 | 의존 완료 시각을 창 시작으로 | 후보 + 잠금(마지막·첫은 시작순) |
| H4 | `earliestStartAt` ≤ 첫 시작, 마지막 끝 ≤ `dueAt − buffer` | 창으로 보장 | 후보 + 잠금 |
| H5 | 분할 가능: 세션 ∈ [min, max]. 분할 불가: 블록 1개 = 요구 전체, 요구 0이면 블록 없음 | 덩어리로 보장 | 후보 + 잠금 |
| H6 | 날짜별 집중 합 ≤ `maxDailyFocusMin`. 연속 집중(간격 < `breakMin`인 블록을 합친 길이, 사이 간격 포함) ≤ `breakAfterMin` | 배치마다 검사 | 이력 포함해 세되 감사 대상 분이 있는 날·연속만 보고 |
| H7 | 배치(후보 + 잠금) = 요구, 부족·초과 모두 위반 | 부족만 생길 수 있음 | 후보 + 잠금 |
| H8 | 유효한 시간대·시각, ms 정밀도, 5분 그리드, 끝 > 시작 | — | 모든 블록 |

**소프트 목적**(국소 개선만 쓴다). 점수 = w1·S1 + w2·S2 + w3·S3 + w4·S4 + w5′·S5 + w6·S6, 이 순서로 더한다.

| 항 | 정의 |
|---|---|
| S1 조기 완료 | 1 − (블록이 있는 작업마다 마지막 끝의 기간 내 위치(0–1로 자름)의 평균). 블록 있는 작업이 없으면 0 |
| S2 일일 분산 | 1 − 최대 일일 부하 / 전체 부하(0이면 0) |
| S3 선호 창 | 선호 창이 있는 작업의 배치 분 중 창에 맞는 분의 비율, 없으면 1 |
| S4 전환 | 1 − 전환 수 / (점유 구간 수 − 1), 구간이 1개 이하면 1 |
| S5 기존 유지 | 기존 블록(이력 포함 전부)과 같은 작업 점유 구간의 겹침 분 / 기존 분, 기존이 없으면 1. 기존 분이 있으면 가중치를 **3배** |
| S6 최소 여유 | clamp(`minSlackMin`, 0, 기간 분) / 기간 분 |

### 5.7 세 정책 (`policies.ts`, `POLICY_VERSION` 1.0.0)

| 정책 | 가중치 S1–S6 | 작업 순서 | 위치 고르기 | PRNG 오프셋 | 빈틈 맞춤의 구간 순서 |
|---|---|---|---|---|---|
| `front_loaded` | 1.0, 0.1, 0.2, 0.3, 0.5, 0.6 | `edf`: 마감 오름(없음=∞), 우선순위, id | 시작순 슬롯에서 통과하는 첫 위치 | 0 | 시간순 |
| `balanced` | 0.2, 1.0, 0.3, 0.3, 0.5, 0.4 | 우선순위, 요구 내림, 마감, id | 모든 통과 위치 중 (최대 일일 부하, 일일 부하 제곱합)이 가장 작은 것. 먼저 슬롯 시작에서 6셀(30분) 간격으로 보고, 없으면 1셀 간격으로 다시 | 7919 | 그날 부하가 작은 순, 다음 시간순 |
| `focus_blocked` | 0.3, 0.3, 0.8, 1.0, 0.5, 0.4 | 요구 내림, 우선순위, 마감, id | 긴 슬롯부터(동률은 이른 것), 그 슬롯 안에서 앞뒤 이웃 작업이 다른 수(전환 증가)가 가장 작은 첫 위치. 통과 위치가 있는 첫 슬롯에서 끝낸다 | 15486 | 긴 구간 먼저, 다음 시간순 |

모든 비교는 엄격한 `<`라 동률이면 먼저 만난 것이 이긴다. 가중치·순서·슬롯 규칙 중 하나라도 바꾸면 `POLICY_VERSION`을 올린다. blueprint 06 §4의 "인접 스왑·병합"과 달리 코드의 국소 개선은 블록을 ±30/±60분 미는 것뿐이다.

### 5.8 생성 알고리즘 (`generate.ts`)

1. **해시와 입력 검사**: `inputHash`를 계산(§5.12)하고 `validateInput`을 돈다. 문제가 하나라도 있으면 정책마다 블록 없는 후보를 낸다: `feasible=false`, `deficitMin` = `capacityDeficitMin` = 유한한 요구의 합(포화 덧셈), 다른 지표 0, `p90CoverageRatio` 1, 설명은 정책 줄 + `input_rejected` + 앞 5개 문제.
2. **문맥 만들기**: 슬롯 → 셀, 시작순 슬롯 목록과 길이순 목록(길이 내림, 시작 오름). 잠금 구간, 이력(시작 < now이고 잠금과 키가 같지 않은 기존 블록), 작업별 미래 기존 블록, 직속 후행 목록, 마감·버퍼. `repairPlausible` = (작업마다 요구 − 잠금 분, 양수만 더한 합) ≤ (로컬 날짜마다 min((그날 배치 가능 셀 수 + 1)·5, maxDailyFocusMin + 5)의 합); 거짓이면 수리 패스를 건너뛴다.
3. **재계획 준비**: §5.9. 기존 블록이 없으면 영향 집합이 비고 시드 없이 돈다.
4. **용량 부족**: 이력을 약속으로 더한 입력에 `deficit()`. 예외가 나면 요구 합으로 대신한다.
5. **정책마다** 재계획 단계 루프(§5.9) 안에서 "배치 시도"를 돈다. 배치 시도 = 평범한 패스 → (위반이 있고, 고칠 만한 막힘이 있었고, `repairPlausible`이면) 수리 패스(후속 여유 0, 자기 블록 유지) → (아직 위반이 있고 수리 패스에서 의존 작업이 굶었으면) 간격 수리 패스(휴식 규칙이 켜져 있으면 후속 여유 = `breakMin`, 자기 블록 유지 안 함). 수리 결과는 엄격히 나을 때만 채택한다.
6. **한 패스**(`placeTasks`):
   - 상태 = 잠금 + 이력 + 시드 블록(점유 구간 정렬 목록과 날짜별 부하). 작업별 완료 시각 = 이 점유의 최대 끝.
   - 작업을 정책 순서로 위상 정렬한다: 준비 목록(선행이 없는 작업, 입력 순)을 매번 정책 비교자로 안정 정렬하고 맨 앞을 꺼낸다. 새로 준비된 후행은 목록 끝에 붙인 뒤 다시 정렬. 닿지 못한 작업은 입력 순으로 뒤에 붙인다.
   - 작업마다: 남은 분 = 요구 − 잠금 − 시드. 창 시작 = max(기간 시작, now, `earliestStartAt`, 선행 완료 시각들), 창 끝 = min(기간 끝, `dueAt − buffer`). 수리 패스이고 후행이 있으면 창 끝을 **후속 상한**으로 더 줄인다.
   - 창이 비면 이유 `insufficient_available_time`(선행이 블록을 하나도 못 받아 완료가 ∞면 `blocked_by_predecessor`).
   - 아니면 덩어리를 차례로 정책의 위치 고르기로 놓는다. 하나라도 못 놓으면 수리 패스에서는 **빈틈 맞춤**을 시도하고, 실패하면 이유(분할 가능: `insufficient_available_time`, 불가: `no_contiguous_window`)를 남기고 놓인 덩어리는 그대로 둔다.
   - 완료 시각 갱신: 놓인 블록의 최대 끝. 하나도 없으면 남은 분이 있을 때 +∞(후행이 굶는다), 없을 때 창 시작.
   - 탐욕 결과에 위반이 없고 개선 상한 > 0이면 국소 개선을 하고, 개선 결과도 위반이 없을 때만 받는다. 마지막으로 다시 `validate`.
7. **통과 검사** (`passes`): 점유 구간과 겹치지 않음, 휴식 규칙(간격 < `breakMin`인 이웃을 더 붙일 게 없을 때까지 합친 연속 길이 ≤ `breakAfterMin`, 겹치거나 포함된 이력도 처리), 걸친 로컬 날짜마다 기존 부하 + 블록 분 ≤ `maxDailyFocusMin`. 위치 후보는 슬롯의 셀 시작이고 창 시작보다 이르면 건너뛰며, 끝이 창 끝이나 슬롯 끝을 넘으면 그 슬롯을 끝낸다.
8. **빈틈 맞춤** (FU-69, 수리 패스만): 분할 가능하고 남은 분이 5의 배수이며 [min, max] 세션으로 표현 가능(⌈u/maxU⌉·minU ≤ u)할 때. 상태 사본에서 이미 놓인 덩어리를 빼고 — (자기 블록 유지면) 이 작업의 미래 기존 블록 중 세션 범위·창·통과 검사를 지나고 나머지가 표현 가능하게 남는 것을 앞에서부터 유지 → 나머지를 탐색, 실패하면 유지한 것을 풀고 전체를 탐색. 완전한 답일 때만 실제 상태에 반영한다.
   - 빈 구간: 창 안의 빈 셀 구간을 로컬 날짜가 바뀌는 곳에서 자르고, 구간마다 쓸 수 있는 셀 = min(휴식 규칙과 이웃 연속을 고려한 상한, ⌈(일일 상한 − 그날 부하)/5⌉). 최소 세션도 못 담는 구간은 버린다. 구간 순서는 §5.7 표.
   - 깊이 우선 탐색: 구간을 순서대로, 구간 안은 왼쪽부터. 다음 세션의 시작 후보는 최대 셋(현재 위치, 앞 연속에서 휴식만큼 뗀 첫 셀, 뒤 연속과 이어도 되는 첫 셀). 시작마다 통과하는 가장 긴 길이를 이분 탐색(통과 검사는 길이에 단조)으로 구하고, 길이를 긴 것부터, 같은 길이면 이른 시작부터, 나머지가 표현 가능한 것만 시도한다. 남은 요구 > 이후 구간들이 담을 수 있는 셀이면 가지치기.
   - 예산: 통과 검사와 시험 배치를 합쳐 탐색 한 번에 512회(`GAP_FIT_BUDGET`). 정책 순서로 못 찾고 그 순서가 시간순과 다르면 시간순으로 한 번 더. 예산 소진은 실패다.
9. **후속 상한** (FU-69): 작업의 전이적 후행마다, 위상 순서를 뒤에서부터 걸으며 "아직 못 놓은 분이 자기 마감·자기 후행의 상한 전에 들어갈 수 있는 가장 늦은 시작"을 빈 셀 구간을 뒤에서부터 모아 구한다(분할 불가면 연속으로, 분할 가능이면 최소 세션 조각 단위). 이미 블록이 있으면 그 첫 시작도 상한. 결과에서 후속 여유를 뺀다. 직속 후행들의 상한 중 최솟값이 작업의 창 끝이 된다. 들어갈 수 없는 후행은 상한을 만들지 않는다.
10. **국소 개선**: 시드가 아닌 블록을 PRNG(시드 + 정책 오프셋)로 Fisher–Yates 섞는다(뒤에서부터, `nextInt(i+1)`). 앞에서부터 최대 `maxLocalImprovement`(기본 200)개 블록에 대해: 블록을 빼고 창(작업의 `earliestStartAt`·선행 블록 끝 이후, `dueAt − buffer`·후행 블록 시작 이전)을 구한 뒤, 같은 슬롯 안에서 −12, −6, +6, +12셀 위치(인덱스 오름차순) 중 통과하는 것의 점수가 현재보다 1e-9 넘게 크면 가장 좋은 것으로 옮긴다.
11. **설명 줄 순서**: `policy_summary` → `placement_summary`(배치 분, 요구 분, 블록 수, 유지된 기존 블록 수) → `constraints_satisfied` 또는 `infeasible_summary`(위반 수, 정렬된 고유 코드) → (불가면) 앞 4개 위반 문장 → `auto_split_long_task`(입력 순, 최대 20줄) → 이유 `heuristic_*`(이유 이름 정렬) → `unplaced_minutes` → `capacity_deficit` → (재계획이고 변경 상한 초과면) `replan_bound_exceeded`. 최대 3 + 4 + 20 + 6 + 3 = 36줄로 계약의 50줄 안.
12. **다양성** (`finalize`): 두 후보의 거리 = 1 − Σ작업(병합한 구간끼리의 교집합 분) / Σ작업 max(A 분, B 분), 합이 0이면 0. 요청 순서로 훑으며 거리 < 0.15인 "비슷한" 이전 후보가 없으면 남긴다. 있으면 새 후보가 불가능일 때 버리고, 비슷한 것 중 가능한 것이 있으면 버리고, 아니면 비슷한 불가능 후보들을 전부 빼고 새 후보를 넣는다. 버린 것이 있으면 `diversity_dropped` 문장, 없고 후보가 둘 이상이면 `diversity_distinct`, 하나면 메모 없음. 후보들의 `replan_bound_exceeded` 문장은 중복을 빼고 500자를 넘지 않는 한 메모 뒤에 붙인다. 붙인 문장 중 짝 코드가 없는 것이 있으면 코드 목록을 통째로 뺀다(FU-88, 전부 아니면 없음).

**이식 시 주의**: 시도 비교(`isBetterAttempt`)는 가능 여부 → 작은 H7 부족 → 적은 위반 수 → 많은 유지 시드 순이다. 자료 구조의 순서가 결과에 닿는다 — 점유 목록은 (시작, 끝) 이분 삽입(같으면 뒤에), 날짜별 부하 맵은 삽입 순이며 값이 0으로 돌아오면 키를 지운다. 성능 목표: 50작업·14일·3정책 p95 500ms 미만(`performance.test.ts`). 생성은 요청 처리 중 동기로 돈다.

### 5.9 재계획 모드

**받는 것**: 재계획은 따로 함수가 없다. `existingBlocks`에 미래 블록이 있으면 같은 `generate`가 재계획으로 돈다. API(§5.13의 조립)는 현재 계획에 속한 계획 집합 작업의 비잠금 미래 블록과 모든 과거 블록(이력)을 `existingBlocks`로, 모든 미래 잠금 블록과 다른 계획·집합 밖 작업의 미래 블록을 `lockedBlocks`로, 재계획 제안일 때는 감지된 영향 작업(계획 집합 안의 것)을 `affectedTaskIds`로 보낸다(감지와 후보 선택은 → §6). 활성 계획의 재생성(§5.13)도 같은 이유로 재계획처럼 동작한다.

1. **옮길 수 있는 기존 블록**: 시작 ≥ now, 잠금 블록과 키가 다른 기존 블록. (시작, `taskId`, 끝)으로 정렬.
2. **처음 영향 집합**: 호출자의 `affectedTaskIds`(아는 것만) ∪ 기존 블록이 무효인 작업(모르는 작업, 슬롯 하나에 들어가지 않음, 세션 길이가 5의 배수가 아니거나 범위 밖, 분할 불가인데 요구와 다름, 창 `[max(기간 시작, now, earliest), min(기간 끝, due − buffer)]` 밖) ∪ 잠금 + 기존 분이 요구와 정확히 같지 않은 작업. 시드 예행(아래 3)을 한 번 돌리고 전이적 후행을 더해 기본 영향 집합으로 삼는다.
3. **시드 만들기**(작업 수 + 3회까지 반복): 영향 밖의 기존 블록을 시드로 놓는다(동결 블록은 검사 없이, 나머지는 슬롯 안 + 통과 검사, 실패하면 그 작업을 영향에 넣고 처음부터). 이어서 시드가 선행 완료(선행의 잠금·이력·시드의 최대 끝)보다 이르면 그 작업과 **선행 둘 다**, 남은 분이 있는데 분할 불가이거나 최소 세션 미만이거나 덩어리 이유가 있으면 그 작업, 시드된 후행이 있으면 그 후행 시작 전 빈 분이 남은 분보다 적을 때 그 작업을 영향에 넣는다. 후행을 더하고 동결 작업은 빼며, 집합이 그대로면 끝. 상한에 닿으면 시드 없음.
4. **동결**: 영향 밖 작업의 옮길 수 있는 블록 전부. 정확히 그대로 남고 절대 풀리지 않는다.
5. **단계 루프**(작업 수 + 3단계까지): 영향 집합으로 한 단계를 돌리고 가장 좋은 시도를 기억한다. 위반이 없으면 끝. 아니면 영향 작업들의 직속 선행(아직 영향 아닌 것)과 그 후행을 더해 한 단계 넓힌다. 넓어지지 않으면 설명이 붙은 불가능 후보로 끝.
6. **한 단계 안**: 시드로 배치 시도 → 위반이 남으면 위반의 주인 작업(동결 아님)을 영향에 더해 다시 시드·시도(주인 없는 위반, 예컨대 H6만 남으면 멈춤) → 그래도 위반이면 동결 블록만 시드로 한 시도(영향 작업은 전부 새로 배치) → 그래도 위반이면 시드 없이 처음부터 시도하되 동결 블록을 **정확히** 재현할 때만(그 작업에 다른 블록도 없을 때) 받는다.
7. **변경 상한**: 옮길 수 있는 기존 블록이 있으면 상한 = 2 × (선택된 영향 집합에 속한 기존 블록 수) + 2. `changedBlocks`가 넘으면 `Replan change bound exceeded:`로 시작하는 줄(`replan_bound_exceeded`)을 붙이고 같은 문장을 다양성 메모에도 단다. 조용히 넘기지 않는다.
8. **이력 규칙**(06 §7.1): 이력은 H1/H6 점유에만 쓰이고, 요구에서 자동 공제되지 않으며(호출자가 `remainingMin`으로), H2/H4/H5/H7 감사 대상이 아니다. 새 배치는 now 이후.

### 5.10 검증기 (`validate.ts`)

- **책임**: 생성기와 독립적으로 입력을 검사하고 계획을 감사한다. 생성기 결과를 믿지 않는 "두 번째 의견"이며 API의 미리보기·승인이 직접 부른다.
- **독립 구현**: 자기 분할(`partitionByLocalDateOracle`)을 가지며 날짜·요일 라벨을 벽시계 산술이 아니라 Temporal의 로컬 변환으로 얻는다. H2는 구간 합집합을 만들지 않는다: 블록을 조각 경계·규칙/예외 경계·자정·전환에서 자르고, 각 조각의 중점(내림)을 로컬 시각으로 바꿔 "종일 off 아님, (요일 규칙 또는 extra 안) 그리고 시간 범위 off 밖"을 직접 판정한다.
- **입력 검사** (`validateInput`, `code` → `messageCode`): `invalid_timezone`; `invalid_instant`(기간·now·약속·블록 시각); `invalid_window`(기간 순서, 작업 창이 비거나 시각이 잘못됨, 요일 1–7 밖, 규칙/예외 창, 예외 날짜, 한쪽만 있는 예외 창, 약속·블록 끝 ≤ 시작); `invalid_input`(기간·약속(기간으로 자른 길이)·블록이 366일 초과, `prefs`의 분 값); `duplicate_task`; `invalid_estimate`(추정·남은 분·버퍼·세션 분이 0–100000 정수 아님); `invalid_session`(min < 0, max < min, 분할 가능인데 min = 0); `unknown_dependency`; `dependency_cycle`; `unknown_task`(잠금·기존 블록); `invalid_precision`(블록이 ms보다 가늚, 그리드 밖). 문장 코드 29개는 `codes.ts`의 `INPUT_ISSUE_MESSAGE_CODES`.
- **감사** (`validate(input, blocks, { riskLevel, historyBlocks })`): 시간대가 잘못되면 `h8_invalid_time_zone` 하나만 낸다. 그 밖의 순서: 블록 파싱 오류(H8: 후보 → 잠금 → 이력 순) → `H0_unknown_task` → `H0_horizon`(기간이 잘못되면 `h8_invalid_horizon`) → H1 블록 쌍(시작·끝 정렬 후 쓸기) → H1 약속 → H2 → H3 → H4 → H5 → H6 일일(날짜 맵 삽입 순) → H6 휴식 → H7. 위반 문장 코드 24개는 `VIOLATION_MESSAGE_CODES`이고, API 전용 25번째 `h1_active_block_overlap`(§5.14)이 계약에 더 있다.
- **이식 시 주의**: H6 연속 길이는 짧은 간격을 포함한 (끝 − 시작)이다. H3의 "마지막"은 시작순 마지막 블록이지 끝이 가장 늦은 블록이 아니다. H7은 정확한 같음 비교다. 위반의 `message`(영어)와 `messageCode` + `params`(숫자, id, UTC 시각, 날짜, 닫힌 enum만 — 사용자 글 없음)는 항상 짝이다.

### 5.11 용량 부족과 설명 코드 (`explain.ts`, `codes.ts`)

- **`deficit()`**: 작업을 위상 순서(FIFO, 입력 순)로 돈다. 잠금 분은 이미 배치로 친다. 창 = [max(기간 시작, earliest, 선행 완료), 마감 − 버퍼 또는 기간 끝] (now는 보지 않는다). 창과 슬롯의 겹침 분 + 잠금 분 = 쓸 수 있는 분, 부족 = max(0, 요구 − 쓸 수 있는 분). 완료는 슬롯을 앞에서부터 남은 분만큼 소비한 시각이고, 다 못 쓰면 +∞라 후행은 0분을 받는다. 작업 사이 경쟁·일일 상한·휴식을 무시하므로 합계는 설명용 상한이다.
- **코드 체계** (FU-62/68): 생성기 문장 15개(`policy_summary`, `placement_summary`, `constraints_satisfied`, `infeasible_summary`, `heuristic_*` 6개, `unplaced_minutes`, `capacity_deficit`, `replan_bound_exceeded`, `input_rejected`, `auto_split_long_task`) + 입력 문제 29개 + 위반 24개가 `EXPLANATION_CODES`(이 순서가 계약 순서), 다양성 3개(`diversity_dropped`, `diversity_distinct`, `replan_bound_exceeded`). 영어 문장은 로그·옛 클라이언트용이고 코드가 계약이다. `heuristic_estimate_below_grid`는 실제로 도달하지 않는다(5분 미만 남은 양은 항상 `estimate_not_grid_aligned`가 먼저).

### 5.12 결정론 계약과 Rust 포팅

- **같은 입력 → 같은 바이트**: 스케줄러는 시계·`Math.random`·I/O를 쓰지 않는다. 난수는 mulberry32 하나(시드 `ToUint32(trunc(seed))`, 0이면 `0x9e3779b9`)이고 쓰는 곳은 국소 개선의 섞기뿐이다.
- **`inputHash`**: 정규 JSON의 SHA-256(소문자 hex). 대상: `now`·기간·마감·`earliestStartAt`·약속·블록 시각을 UTC로 다시 쓴 입력, `timeZone`, 작업(그 밖의 필드는 받은 그대로), `availability`, `exceptions`, `lockedBlocks`, `existingBlocks`(없으면 빈 배열), `affectedTaskIds`(**준 경우에만**, 중복 제거·정렬), `prefs`, 실제 쓰인 `seed`와 `maxLocalImprovement`. 정규 JSON = 키 UTF-16 정렬, 배열 순서 유지, `undefined` 생략, 수와 문자열은 `JSON.stringify` 표기.
- **API 시드** (`deriveSeed`): 키 객체의 정규 JSON(API 쪽 `canonical.ts`, 같은 규칙)을 SHA-256하고 앞 8 hex를 부호 없는 32비트로 읽는다. 키의 필드(`kind` 값과 나머지):

| `kind` | 나머지 필드 |
|---|---|
| `create` | `ownerId`, `scope`, `horizon`, `timeZone`, `availabilityVersion`, 정렬한 `taskIds`(계획 집합 + 확장 작업) |
| `regenerate` | `ownerId`, `planId`, `horizon`, `availabilityVersion`, `timeZone`, 정렬한 `taskIds` |
| `preview` | `planId`, `horizon` |
| `approve` | `planId`, `candidateId`, `horizon` |
| `replan` | `planId`, `basePlanVersionId`, `availabilityVersion`, `reason`, 정렬한 `affected`(→ §6) |

같은 저장 상태는 같은 계획을 다시 만들고, 가용 시간이나 범위가 바뀌면 다른(그러나 재현 가능한) 계획이 나온다. 미리보기·승인은 `validate`만 부르므로 그 시드는 결과에 닿지 않는다.

- **이식 규칙**(blueprint 15 §5.2가 정본): 정렬은 안정 정렬만, 문자열 순서는 UTF-16 코드 유닛, 맵·집합은 삽입 순, 수 → 글자는 JavaScript `Number::toString`(설명 문장과 정규 JSON), `Math.max/min/round`의 NaN·절반 처리, 마감 없는 두 작업 비교의 ∞ − ∞ = NaN을 "같음"으로, 생성기 안의 시각은 ±∞를 담는 double, 목적함수는 같은 순서의 같은 연산, 상한(개선 200, 빈틈 512, 전환 4096)과 순회 순서까지 같게, 시간대 전환은 오프셋이 바뀌는 것만.
- **오라클 대조**: `packages/scheduler/scripts/export-oracle.mts`가 기준 구현으로 팩(원시값, 입력 문제, 슬롯, `deficit`, 결과, 후보마다의 `validate`, 망가뜨린 계획 4개의 판정, `resultHash`)을 쓰고, `core/crates/scheduler`(Rust)가 건별·층별로 대조한다. 허용 불일치 0. 커밋된 표본은 `core/crates/scheduler/tests/oracle/sample.json`, 큰 대조는 `core:diff`(AGENTS.md 명령). 반복 전개도 같은 방식으로 `core/crates/recurrence`가 대조한다(§5.17).

### 5.13 계획 서비스 (`plan-service.ts`)

- **위치**: `services/api/src/application/plan-service.ts`(클래스 `PlanService`와 내보낸 함수 `assembleScheduleInput`, `deriveSeed`, `resolveExtraTasks`, `withoutLockedEchoes`, `validateRRule`, `validateCommitment`).
- **책임**: 저장된 상태를 스케줄러 입력으로 바꾸고 계획의 생성·재생성·편집 미리보기·승인을 조율한다. 가용 시간·약속·블록 목록·목표 목록의 얇은 진입점이기도 하다.
- **데이터**: 직접 SQL을 하지 않는다. `PlanningStore`(→ §5.14)와 `TaskRepository`(`@ohmydate/domain`의 작업 공급자 포트)만 읽고 쓴다.
- **의존**: `@ohmydate/scheduler`(`generate`, `validate`), `rrule.ts`, `session-bounds.ts`, `Clock`. 호출자: HTTP 라우트, `replan-service`(조립·시드·확장 작업·잠금 메아리 제거를 재사용), Today는 자기 조립을 하며 `schedulingSessionBounds`만 공유한다(스케줄러의 `validate`·`computeAvailableSlots`는 직접 부른다, → §6).
- **설정**: 환경 변수 없음. 상수: 기간 366일, 기본 세션 30/90분, 새 RRULE `COUNT` ≤ 1000, 약속 시작 10×366일 전까지.

**계획 작업 집합** (`#planningTaskSet`): 범위(`taskIds` 1–100개, 또는 `goalId` → 그 목표의 인테이크 승인이 만든 작업)에서 출발해 의존을 따라 BFS로 닫고 `done` 작업은 뺀다(그 작업으로 가는 의존 간선도 사라진다). 매 호출마다 저장된 범위에서 다시 계산한다. 모르는 작업·작업 없는 목표는 생성(`create` 모드)에서 422, 이후(`conflict` 모드: 미리보기·승인·재생성)에서는 409.

**확장 작업** (`resolveExtraTasks`): 활성 블록(대체되지 않은 블록, 삭제되지 않은 계획)의 주인 중 계획 집합 밖의 작업을 읽는다. 사라진 작업과 `done` 작업의 블록은 과거 것까지 통째로 버린다(그 시간을 차지하지 않는다). 사라진 작업 id는 승인 트랜잭션이 그 미래 블록을 대체하도록 넘긴다.

**`assembleScheduleInput`** — 활성 블록 분류:

| 블록 | 들어가는 곳 |
|---|---|
| 시작 < now | 이력: `existingBlocks`(이력 통로)와 `historyBlocks` |
| 미래, 집합 밖 작업이 없거나 `done` | 버림 |
| 미래, 계획 집합 작업, 현재 계획(`currentPlanId`)의 비잠금 블록 | `existingBlocks`(옮길 수 있음) |
| 그 밖의 미래(집합 밖 살아 있는 작업, 다른 계획의 블록, 모든 잠금 블록) | `lockedBlocks` |

- 작업: 계획 집합 작업은 현재 추정이 없으면 422(`missing_estimate for task …`, 경로 `/scope/<id>`). `remainingMin` = max(0, 위험 수준 추정 − 그 작업의 이력 분), 경계는 `schedulingSessionBounds`. 집합 밖 작업은 추정이 없으면 0/0, `remainingMin` = 그 작업의 잠금 블록 분, 경계는 1–100000(감사만 하고 다시 놓지 않는다). `dependsOn`은 입력에 있는 작업으로만 거른다.
- 약속: 각 약속을 기간 `[start, end)`로 전개하고(§5.17) 기간으로 자른다. 전체 발생이 2000개를 넘거나 저장된 규칙이 잘못되면 422(경로 `/commitments`).
- `prefs`는 가용 시간의 것을 그대로, `timeZone`은 가용 시간의 시간대.
- 생성(`currentPlanId` 없음)에서는 다른 계획의 미래 블록이 전부 잠금이 되므로, 이미 다른 활성 계획에 블록이 있는 작업은 그만큼 요구가 공제되어 새로 놓이지 않는다. 계획 `status`의 `superseded`는 코드가 쓰지 않으며 여러 계획이 동시에 `active`일 수 있다(Today는 가장 최근 갱신된 것, → §6).

**기능**:
- `createPlan`: 기간 검사(분 정밀도, 끝 > 시작, 366일 이하 → 422) → 가용 시간·작업 집합·활성 블록·확장 작업·추정·기간 안 약속 읽기 → 시드·조립 → `generate`(요청 정책) → 저장(`draft`, 버전 1). 진단의 다양성 메모는 첫 후보에만 붙인다.
- `regenerate`: 계획 버전 If-Match(다르면 412) → 같은 조립을 `currentPlanId`와 함께(활성 계획이면 재계획 모드) → 기존 후보들의 정책(저장 순서, 중복 제거; 없으면 셋)으로 `generate` → 후보를 통째로 교체. 다양성으로 빠진 정책은 다음 재생성에도 돌아오지 않는다.
- `previewEdit`: 계획 버전 If-Match(412) → 후보 존재(404) → 편집 블록 사전 검사(시각 유효, 끝 > 시작, 저장된 기간 안, 분 정밀도, 작업이 계획 집합 안; 실패는 422 경로 `/blocks/<i>`) → 조립(`currentPlanId`) → 잠금 메아리 제거 → `validate`(이력 포함). H0 판정이 있으면 422. 결과 `{feasible, violations, deficitMin}`의 `deficitMin`은 다시 계산하지 않은 저장 후보의 값. 위반은 422가 아니라 200 본문이다.
- `approve`: 계획·후보(404) → 작업 집합(conflict 모드) → 편집 블록 사전 검사(경로 `/editedBlocks/<i>`) → 활성 블록·확장 작업(트랜잭션 밖) → 저장소의 승인 트랜잭션에 `prepare` 콜백을 넘긴다. 콜백은 트랜잭션 안의 스냅샷으로 다시 조립(시드 `approve`)·잠금 메아리 제거·`validate`한다. 이때 활성 블록은 트랜잭션 안에서 다시 읽은 전체이고 확장 작업 거르기를 거치지 않는다(사라진·끝난 작업의 미래 블록은 조립 규칙이 버리지만 과거 블록은 이력으로 남아 H1 점유에 쓰인다). H0 판정은 편집 없는 승인이면 409("더는 배치할 수 없는 작업"), 편집이면 422.
- `withoutLockedEchoes`: 편집 블록 중 미래 잠금 블록과 작업·시각이 정확히 같은 것은 "바뀌지 않은 잠금 블록"이므로 검증 전에 뺀다. 잠금 분을 다른 곳으로 옮기면 그 작업이 초과 배정되어 H7 위반이 된다.
- `setBlockLock`, `listScheduleBlocks`(범위 366일 이하, `limit` 기본 100·최대 500, 커서 `startAt|id`이고 id는 UUIDv7이어야 함, `(start_at, id)` 오름차순 키셋), `listGoals`(기본 50·최대 100, 커서 `createdAt|id`, 최신 먼저, 작업 id는 인테이크 승인 단계 순): 위임과 커서 검사(잘못된 커서는 422).
- 가용 시간·약속: §5.15, §5.16.

**이식 시 주의**: 작업 공급자 호출(HTTP)은 승인 트랜잭션 **밖에서만** 한다. 트랜잭션 안에서는 PostgreSQL 상태만 다시 읽는다. 시각은 `Date.parse`로 읽으므로 API 경계의 정밀도는 분(기간·블록) 단위로 따로 검사한다.

### 5.14 저장 어댑터 (`pg-planning-store.ts`, `explanation-json.ts`)

- **책임**: `PlanningStore` 포트의 PostgreSQL 구현. 모든 쿼리는 `owner_id`로 거른다.
- **데이터**: `plan`, `plan_candidate`, `plan_version`, `schedule_block`, `schedule_approval`, `outbox_event`, `audit_event`, `user_availability_version`, `availability_rule`, `availability_exception`, `commitment_event`, `estimate`(`is_current`), `goal`, `intake_session`, `intake_approval_step`, `task`(→ §4).

**승인 트랜잭션** (`approve`, 한 트랜잭션):
1. 재생: 같은 주인·`Idempotency-Key`의 `schedule_approval`이 있으면 그 버전을 돌려준다(계획·후보가 다르면 422 `idempotency_mismatch`). If-Match 잠금보다 먼저 보므로 24시간 일반 멱등 기록이 만료된 뒤에도 재생된다.
2. `user_availability_version` 행을 보장하고 `FOR UPDATE`로 잠근 뒤 버전 ≠ If-Match면 412 `availability_changed`.
3. `plan` 행 `FOR UPDATE`(없거나 삭제 → 404). 버전이 서비스가 트랜잭션 전에 읽은 값과 다르면 409. 후보 행(없으면 404).
4. 트랜잭션 안에서 가용 시간·기간 안 약속·활성 블록 읽기, 계획 작업이 `task` 캐시에서 삭제되거나 `done`이면 409, 현재 추정 읽기 → `prepare` → 위반이 있으면 422 `constraint_violation`(+ `violations[]`).
5. 대체: 이 계획의 모든 버전에서 대체되지 않았고 시작 ≥ now인 블록을 `superseded`(버전 +1)로. 단 요청 작업 집합에 있는 작업의 **잠금** 블록은 같은 행 그대로 남긴다. 사라진 작업은 어느 계획이든 미래 블록을 대체한다.
6. 공급자 작업의 플래너 쪽 식별 행 보장(`ensurePlannerTaskIdentity`, FK 대상).
7. `plan_version`(seq = 최대 + 1, `candidate_id`, `reason` `approved`, `created_by` `user`, 그때의 가용 버전), 준비된 블록마다 `schedule_block`(`planned`, 비잠금), `plan` 갱신(`current_version_id`, `active`, 버전 +1), `schedule_approval`(키·가용 버전), `outbox_event` `plan.approved`(`planId`, `planVersionId`, `version` = seq).
8. 결과는 버전 1의 `PlanVersionDto`.
- **겹침 불변식**: `schedule_block_no_overlap`(주인이 같고 `superseded`가 아닌 블록끼리 시간 겹침 금지, EXCLUDE). 경합으로 걸리면(`23P01`) 422 `constraint_violation` + H1 `h1_active_block_overlap`(파라미터 없음). `23503` → 409, `23505`(승인 키 중복) → 409.
- **잠금 바꾸기** (`setBlockLock`): 블록의 계획을 찾고(없으면 404) **계획 행 → 블록 행** 순서로 `FOR UPDATE`(승인과 같은 잠금 순서). 계획 삭제 → 404, 블록 버전 ≠ If-Match → 412, 계획이 `active` 아님·블록이 `planned` 아님·이미 시작 → 409. 이미 원하는 상태면 그대로 돌려준다(아무것도 올리지 않음). 바뀌면 블록 버전 +1, 계획 버전 +1(`updated_at`은 그대로 — 어느 계획이 활성으로 보이는지 바꾸지 않는다), `audit_event`(`actor` `user`, `schedule_block.locked`/`unlocked`, `diff_summary`는 `planId`·`locked`·`version`만). 잠금은 시각을 절대 바꾸지 않는다.
- **후보 저장**: `replaceCandidates`는 계획 버전 조건부 갱신(경합이면 412)과 함께 후보를 지우고 다시 넣으며 계획의 시간대·가용 버전을 새로 적는다. 후보 행: `policy`, `blocks`·`metrics`(jsonb), `explanation`, `diversity_note`, `feasible`, `deficit_min`, `input_hash`, `generator_version`. `capacityDeficitMin`은 `metrics` 안에서 읽는다. 후보 순서는 (`created_at`, id).
- **설명 jsonb** (`explanation-json.ts`): 영어 줄 배열 뒤에 객체 하나 `{items, diversityNoteItems}`를 덧붙인다(코드가 없으면 줄 배열만 — 옛 읽기 쪽과 호환). 읽을 때 코드는 전부 아니면 없음: 줄 수와 다르거나, 모르는 코드, 파라미터 13개 이상, 키가 `^[a-z][A-Za-z0-9]{0,39}$`가 아님, 값이 유한한 수나 `^[A-Za-z0-9_.:+-]{1,100}$` 토큰이 아니면 `[]`. 다양성 코드는 10개까지.
- **감사 기록**: 승인은 `audit_event`를 쓰지 않는다 — 승인의 흔적은 `plan_version`·`schedule_approval`·`outbox_event`다. 블록 잠금만 `audit_event`를 쓴다.

### 5.15 가용 시간

- **위치**: `PlanService.getAvailability`/`putAvailability` → `PgPlanningStore`. ETag와 If-Match 모두 `W/"availability:<n>"`.
- **데이터**: `user_availability_version`(주인당 한 행: `version`, `time_zone`, `prefs` jsonb), `availability_rule`(요일·시작·끝·시간대·종류), `availability_exception`(날짜·종류·선택 시작·끝).
- **읽기**: 행이 없으면 버전 1, 시간대는 행 → `user.time_zone` → `UTC`. 규칙은 (요일, 시작), 예외는 날짜 순. `prefs`의 빠지거나 정수가 아닌 값은 기본값: `maxDailyFocusMin` 240, `breakAfterMin` 60, `breakMin` 15, `dayStartLocal` 08:00, `dayEndLocal` 18:00, `riskLevel` p50.
- **쓰기**: 전체 교체. 트랜잭션에서 행 보장 → `FOR UPDATE` → 버전 ≠ If-Match면 412 `availability_changed` → 규칙·예외 전부 지우고 새로 넣기 → 버전 +1, 시간대·`prefs` 갱신. 계약 한도: 규칙 50개, 예외 400개, 시각 `HH:mm`(끝만 `24:00` 허용), `prefs` 분 0–100000 정수.
- **버전 규칙**: 버전은 가용 시간 PUT, 약속의 만들기·고치기·삭제, 그리고 Google 가져오기가 약속을 바꾸거나 가져온 약속을 지울 때(연결 해제·캘린더 선택 해제, → §8)가 **같은 트랜잭션에서** 올린다(`bumpAvailabilityVersion`: 행이 없으면 1로 만들고 +1). 계획은 만든 때의 가용 버전을 저장하고, 승인은 그 버전을 If-Match로 가리킨다 — 그 사이 가용 시간이나 약속이 바뀌면 412이고 클라이언트는 재생성해야 한다. 추정·작업 변경은 버전을 올리지 않는다(승인 안의 재검증이 H7 등으로 잡는다).
- **이식 시 주의**: 서비스는 창의 시작 < 끝을 검사하지 않는다. 주간 규칙은 테이블 제약(`availability_rule_window_ordered`)이 막는데, 그 위반을 오류 코드로 바꾸는 곳이 없어 500 `internal_error`가 된다(FU-114, §9.5). 날짜 예외에는 순서 제약이 없어 끝이 시작보다 앞선 예외는 저장되고, 다음 생성에서 스케줄러가 입력을 거부해 `input_rejected` 후보(HTTP 오류 아님)가 된다. 새 구현은 두 경우 모두 422로 막는 편이 맞다(Rust 코어가 그렇게 한다). 규칙의 `kind`와 `dayStartLocal`/`dayEndLocal`은 스케줄링에 쓰이지 않는다.

### 5.16 약속

- **위치**: `PlanService.listCommitments`/`createCommitment`/`updateCommitment`/`deleteCommitment` → `PgPlanningStore`. 표는 `commitment_event`(소프트 삭제 `deleted_at`, 낙관적 `version`).
- **원천**: `source` ∈ `manual`(기본), `caldav`, `vikunja`, `google`. 클라이언트는 `google`을 쓸 수 없다(계약). `google` 약속은 읽기 전용: 고치기·삭제는 409 `illegal_transition`("Google 캘린더에서 바꾸라").
- **만들기**: 시작이 now보다 10×366일 넘게 앞서면 422, 끝 > 시작, RRULE은 파싱 가능하고 `COUNT` ≤ 1000. 제목 1–200자. 저장 후 가용 버전 +1. 응답 ETag `W/"<version>"`.
- **고치기**: 부분 패치(`rrule: null`은 반복 제거). 새 RRULE·시작 검사, 둘 다 주면 구간 검사, 트랜잭션에서 없음 404 → `google` 409 → 버전 412 → 병합한 시작·끝 검사 422 → 버전 조건부 갱신(+1) → 가용 버전 +1.
- **삭제**: 버전·`source <> google` 조건으로 `deleted_at` 설정(+1). 안 되면 원인을 다시 읽어 404/409/412. 가용 버전 +1.
- **목록**: `from`/`to`는 분 정밀도, 범위 366일 이하(422). `limit` 기본 20(1–100), 커서는 id(`id > 커서`, id 오름차순). SQL 전처리 = 삭제 안 됨 그리고 (반복 있음 또는 범위와 겹침). 각 행에 범위 안 발생을 붙이고, 페이지 누적 발생이 2000을 넘으면 422. 반복 약속은 범위 안 발생이 없어도 행으로 나온다. 페이지가 꽉 차면 `nextCursor`.
- **계획용 읽기** (`listCommitmentsInRange`): 같은 전처리, 정렬 (`start_at`, id), 페이지 없음.

### 5.17 반복 규칙 (`rrule.ts`)

- **책임**: RFC 5545의 좁은 부분집합을 약속의 IANA 벽시계로 해석하고 질의 범위로 전개한다.
- **지원 부분**: `FREQ`(DAILY/WEEKLY/MONTHLY/YEARLY), `INTERVAL`(1–1000, 기본 1), `COUNT`(1–2000; 새 쓰기는 1000까지), `UNTIL`(`YYYYMMDD` 또는 `YYYYMMDDTHHMMSSZ`), `BYDAY`(WEEKLY에서만, `MO`…`SU` 두 글자, 서수 없음), `BYMONTHDAY`(MONTHLY에서만, 1–31, 음수 없음), `WKST`(`MO`만). `COUNT`와 `UNTIL`은 함께 못 쓴다. 그 밖의 부분, 중복 부분, `=` 없는 조각은 `InvalidRRuleError` → 422 `validation_failed`. 이름·값은 대문자로 바꿔 비교한다.
- **매칭**: DAILY는 시작일부터 `INTERVAL`일마다. WEEKLY는 월요일 기준 주 번호가 `INTERVAL`의 배수인 주의 `BYDAY`(없으면 시작 요일). MONTHLY는 달 차이가 배수인 달의 `BYMONTHDAY`(없으면 시작일). YEARLY는 같은 월·일. 없는 날(31일, 평년 2월 29일)은 당기지 않고 건너뛴다. 시작일보다 앞선 날은 없고, 시작일도 규칙에 맞을 때만 발생이다.
- **시각**: 발생 = 로컬 날짜 + 시작의 로컬 시각을 약속 시간대에서 `compatible`로 푼 것(봄의 없는 시각은 그날만 앞으로 밀림, 가을의 되풀이 시각은 첫 번째). 길이는 벽시계가 아니라 흐른 시간. `UNTIL` 포함, 날짜 꼴은 그날 로컬 23:59:59.999. 범위 `[from, to)`와 겹치는 발생만(끝 > from 그리고 시작 < to).
- **두 가지 걷기**: `COUNT`가 있으면 시작부터 주기 단위로 범위의 로컬 마지막 날까지 걸으며 범위 앞의 발생까지 세어 `COUNT`에서 멈춘다(주기 걷기 200,000회 상한). 없으면 하루씩 걷고(40,000걸음 상한), 시작이 범위보다 10×366일 넘게 앞서면 max(시작, from − 길이 − 1일)의 로컬 날짜로 건너뛴다. 한 번뿐인 약속은 겹치면 저장된 시각 그대로 하나.
- **상한**: 범위가 유효하고 366일 이하, 약속 하나의 발생 2000개 이하, 넘으면 `InvalidRRuleError`. `clipOccurrence`는 발생을 범위와 교차시킨다(비면 없음).
- **알려진 모서리(그대로 둠)**: 하루가 통째로 없는 날(`Pacific/Apia`, 2011-12-30)의 발생은 24시간 밀려 다음 날 발생과 **같은 시각**이 된다. 같은 발생이 두 번 나오고 `COUNT`도 둘을 쓴다. 고친다면 기준 구현과 Rust 팩을 함께 고친다(blueprint 15 §11 R14).
- **이식 시 주의**: `Number.parseInt`의 관대함(`INTERVAL=2abc`는 2, 앞 공백 허용), `split('=', 2)`가 두 번째 `=` 뒤를 버림, 유니코드를 아는 대문자화, `UNTIL` 날짜-시각의 범위 밖 값 맞춰 넣기(13월 → 12월, 2월 31일 → 말일; 0월·0일만 거부), 시각 표기 두 가지(한 번뿐인 약속은 저장된 `.000Z` 표기, 규칙의 발생은 불필요한 소수부 없음)까지 결과의 일부다. Rust 포트 `core/crates/recurrence`가 커밋된 팩과 건별로 불일치 0이다.

### 5.18 하루 종일 일정 목록

`listCalendarDayEvents`(`google-calendar-service.ts` → `pg-google-calendar-store.ts`)는 Google에서 가져온 종일 일정(`calendar_day_event`)을 날짜 범위로 읽는다: `from`·`to`는 포함 날짜, `to ≥ from`, 차이 92일 이하(422), 조건 `start_date ≤ to`·`end_date > from`(끝은 배타), 정렬 (`start_date`, id), 최대 2000행, 캘린더 이름을 붙이고 `source`는 `google`. 종일 일정은 시간을 막지 않으며 약속이 아니고 스케줄러 입력에 들어가지 않는다. 내용과 동기화는 → §8.

### 5.19 오류 요약

| 상황 | 오류 | 응답 |
|---|---|---|
| 기간·범위·커서·편집 블록 사전 검사·추정 없음·잘못된 RRULE·발생 2000 초과·생성 모드의 모르는 작업/빈 목표 | `ValidationFailedError` | 422 `validation_failed` (`errors[]`) |
| 계획·후보·목표·블록·약속 없음 | `NotFoundError` | 404 `not_found` |
| 계획·약속·블록 버전 If-Match 불일치 | `VersionConflictError` | 412 `version_conflict` |
| 승인·가용 PUT의 가용 버전 불일치 | `AvailabilityChangedError` | 412 `availability_changed` |
| 승인 시 위반, 또는 활성 블록 겹침(EXCLUDE) | `ConstraintViolationError` | 422 `constraint_violation` (`violations[]`) |
| 계획 버전 경합, 범위 작업이 사라지거나 끝남, FK·승인 키 충돌, `google` 약속 쓰기, 잠금 불가 상태 | `PlanConflictError` | 409 `illegal_transition` |
| 같은 승인 키로 다른 계획·후보 | `IdempotencyMismatchError` | 422 `idempotency_mismatch` |

409와 422는 멱등 키에 저장되는 결과이고 412는 아니다(→ §2). If-Match가 없으면 428, 형식이 틀리면 400(→ §2).

---

## 6. 하루 운영: 오늘, 집중 세션, 알림, 추정 학습, 다시 맞추기

이 절의 모듈은 모두 **이미 승인된 계획**(§5) 위에서 돈다. 오늘 화면은 활성 계획의 블록을 읽고 고칠 것을 "제안"으로 만든다. 집중 세션은 실제로 쓴 시간을 기록하고, 그 기록이 추정 학습으로 흘러간다. 다시 맞추기는 계획이 현실과 어긋난 것을 감지해 새 계획 버전을 제안한다. 제안을 승인할 때만 일정이 바뀐다. 모든 파일은 `services/api/src/` 아래에 있다.

### 6.1 공통 규칙

- **소유자 격리**: 모든 읽기·쓰기에 `owner_id` 조건이 붙는다. 다른 소유자의 id는 "없음"(404)으로 답한다. 백그라운드 작업만 소유자를 가로질러 읽는다(알림 틱, 감지 작업의 소유자 목록).
- **바꾸는 요청**: 모두 HTTP 멱등 계층(`runIdempotent`, §2)을 지나고, 대부분 `If-Match: W/"<n>"`(행 버전)을 요구한다. 두 승인(`approveTodayProposal`, `approveReplanProposal`)만 사용자 가용 시간 버전 태그 `W/"availability:<n>"`를 요구한다(§2).
- **시간**: 저장과 계산은 UTC 인스턴트다. "소유자의 하루"는 `Temporal`로 IANA 시간대의 자정부터 다음 자정까지로 계산한다(DST로 23/25시간이 될 수 있다).
- **오류 모음**: 이 절에서 새로 쓰는 것은 `daily-errors.ts`의 `DailyProblemError`(상태·코드를 그대로 싣는다)와 `replan-errors.ts`다.

| 오류 | HTTP | `code` | 언제 |
|---|---|---|---|
| `activeSessionExists()` | 409 | `active_session_exists` | 소유자에게 이미 `active` 세션이 있다 |
| `sessionStateConflict(detail)` | 409 | `session_state_conflict` | 허용되지 않는 세션 전이, 이미 리뷰가 있는 세션 |
| `proposalConflict(detail)` | 409 | `illegal_transition` | Today 제안이 승인됨/만료됨, 활성 계획이나 버전이 바뀜 |
| `proposalStateConflict(detail)` | 409 | `proposal_state_conflict` | 다시 맞추기 제안이 `pending`이 아님, 기준 버전이 바뀜, 낡은 후보 |
| `ReplanSuppressedError` | 409 + `Retry-After` | `replan_suppressed` | 24시간 억제 중이거나 하루 한도에 닿음 |
| 공통 도메인 오류 | 404 / 412 / 412 / 422 / 422 / 422 / 409 | `not_found` / `version_conflict` / `availability_changed` / `validation_failed` / `constraint_violation` / `idempotency_mismatch` / `illegal_transition`(`PlanConflictError`) | §2 매핑 |

- **409·422는 멱등 계층에 저장되어 재생된다**(§2). `replan_suppressed`는 저장된 응답이 원래의 `Retry-After`도 함께 재생한다. 그래서 클라이언트는 기다린 뒤 **새 `Idempotency-Key`**로 다시 보내야 한다.

**주기 작업**(배선은 `app.ts`):

| 작업 | 주기 | 시작 조건 | 리더 잠금 | 부팅 직후 실행 |
|---|---|---|---|---|
| `NotificationJob` | `DEFAULT_NOTIFICATION_JOB_INTERVAL_MS` = 60,000 ms | `PROVIDER=vikunja` + `DATABASE_URL`(리더 잠금 모드), 또는 `PROVIDER=memory`(잠금 없이) | advisory 키 `5196102` | 아니오(첫 틱은 한 주기 뒤) |
| `ReplanDetectionJob` | `DEFAULT_REPLAN_DETECTION_JOB_INTERVAL_MS` = 300,000 ms(고정) | `PROVIDER=vikunja` + `DATABASE_URL`일 때만 | advisory 키 `5196104` | 아니오 |
| `SessionSweepJob` (로그인 세션) | `DEFAULT_SESSION_SWEEP_INTERVAL_MS` = 600,000 ms | PG 로그인 세션 저장소를 쓸 때 | 없음 | 예 |

- 세 작업 모두 같은 틀이다. `setInterval`을 쓰고 `unref`한다. 실행 중인 틱이 있으면 새 틱은 건너뛴다(`runOnce`). `stop()`은 타이머를 멈추고 실행 중인 틱을 기다린다. 틱의 실패는 로그(오류 이름 또는 메시지)만 남기고 다음 틱으로 넘어간다. 주기는 `MaintenanceJobOverrides`(프로그램 인자)로만 바꿀 수 있고, 환경 변수는 없다. 0 이하이면 작업이 꺼진다.
- 리더 잠금(`createPgSessionLeaderLock`)은 별도 PG 연결의 세션 advisory lock이다. 리더가 아닌 프로세스의 틱은 아무 일도 하지 않는다(§2·§4).

---

### 6.2 오늘 (Today)

- **위치**: `application/today-service.ts`(`TodayService`, `localDayRange`), `adapters/pg-today-store.ts`(`PgTodayStore`), `application/daily-errors.ts`.
- **책임**: 활성 계획에서 주어진 지역 날짜의 블록(최대 3개)과 마감 위험을 조립한다. 블록 줄이기·옮기기를 **제안**(`today_proposal`)으로 저장한다. 제안 승인 때 새 계획 버전을 쓴다.
- **데이터**: 쓰기는 `today_proposal`, 그리고 승인 때 `plan_version`·`schedule_block`·`plan`·`schedule_approval`·`outbox_event`(토픽 `plan.approved`). 읽기는 `PlanningStore`(활성 계획, 가용 시간, 약속, 활성 블록, 현재 추정)와 `TaskRepository`(작업 제목·마감·의존·우선순위)다.

**"오늘"의 정의**
- 서버는 "오늘"을 스스로 정하지 않는다. 클라이언트가 `date`(지역 날짜)를 보낸다(`TodayQuery.date` 필수).
- 날짜 경계는 `localDayRange(date, tz)`, 곧 그 시간대의 자정부터 다음 날 자정까지다. 시간대는 활성 계획의 `timeZone`이고, 활성 계획이 없을 때만 가용 시간의 `timeZone`을 쓴다.
- 블록이 어느 날에 속하는지는 **시작 시각의 지역 날짜**로 정한다.

**기능**
- `getToday(owner, date)` (`getToday`, 쓰기 없음):
  - 활성 계획(`getActivePlan`: `status=active`이고 현재 버전이 있고 삭제되지 않은 계획 중 `updated_at`이 가장 늦은 것)이 없으면 빈 Today를 돌려준다(`blocks=[]`, `slackMin=0`, `risk=low`, `version=1`).
  - `blocks`: 활성 계획의 `superseded`가 아닌 블록 중 시작 지역 날짜가 `date`인 것을 시작 순으로 정렬해 **앞의 3개**만 담는다. 상태(`planned`/`done`/`skipped`/`moved`)는 따지지 않는다. 제목은 작업 저장소에서 읽고, 없으면 `'Task'`를 쓴다.
  - `version`: 활성 계획의 revision(`plan.version`)이다. 응답 ETag이자 다른 Today 동작의 `If-Match` 값이다.
  - 위험(결정론적): 아래 표.
- `accept(owner, date, If-Match)` (`acceptToday`): `If-Match`가 지금 계획 revision과 같은지만 확인하고 `getToday` 결과를 돌려준다. **아무것도 쓰지 않는다.** 요청의 `blockIds`도 쓰지 않는다.
- `shrink` (`shrinkToday`, 201): 블록 하나를 같은 시작 시각에서 `targetMin`분 길이로 줄이는 제안을 만든다.
- `reschedule` (`rescheduleToday`, 201): 블록 여러 개를 더 뒤의 빈 슬롯으로 옮기는 제안을 만든다.
- `approveProposal` (`approveTodayProposal`, 201): 제안의 후보 블록으로 새 계획 버전을 쓴다.

**위험 규칙** (`getToday`)

| 항목 | 규칙 |
|---|---|
| 대상 작업 | 활성 계획 블록의 작업 ∪ 계획 범위의 작업(`taskIds` 범위, 또는 `goalId`를 `resolveGoalTasks`로 푼 결과) 중 저장소에 있는 것 |
| 마감 후보 | `done`이 아니고 `dueAt`이 있으며 `dueAt ≤ now + 7일`인 작업(이미 지난 것 포함) |
| 작업별 여유 | `floor((dueAt − max(그 작업 블록의 마지막 끝, now)) / 1분)`. 블록이 없으면 기준은 `now`. `slackMin`은 그중 최솟값이고, 후보가 없으면 0 |
| 이유 문자열 | `task_overdue:<taskId>`(마감이 지남), `negative_slack:<n>`(최소 여유 < 0), `daily_focus_cap_exceeded:<분>`. 최대 20개 |
| 오늘 남은 부하 | 활성 계획 블록 중 시작이 `[max(그날 자정, now), 다음 자정)`에 드는 것의 분 합계 |
| 등급 | `high`: 지난 마감이 있거나 최소 여유 < 0. `medium`: 오늘 남은 부하 > `prefs.maxDailyFocusMin`. 그 밖은 `low` |

**제안 만들기의 공통 규칙** (shrink·reschedule)
- 활성 계획이 없으면 404(`active plan`)다. `If-Match` ≠ 계획 revision이면 412 `version_conflict`다.
- 대상 블록은 모두 활성 계획의 살아 있는(`superseded` 아님) 블록이어야 하고, 아직 시작하지 않았어야 하며(`startAt ≥ now`), 잠기지 않았어야(`locked=false`) 한다. 어기면 422 `validation_failed`이고, 경로는 `/blockId` 또는 `/blockIds`다.
- **후보** = 활성 계획의 미래(`startAt ≥ now`)·비잠금 블록 중 교체 대상이 아닌 것 + 교체 블록. 시작 순으로 정렬한다. 잠긴 블록은 후보에 넣지 않는다. 승인 트랜잭션이 잠긴 블록을 같은 행 그대로 남긴다.
- **검증**은 스케줄러의 `validate`(§5)로 한다. 입력은 다음과 같다.
  - 고정 블록: 다른 계획의 미래 블록 + 이 계획의 잠긴 미래 블록.
  - 이력: 두 경우 모두 이미 시작한 블록.
  - 작업별 필요량: `riskLevel`에 따라 P50 또는 P90 추정(없으면 0)에서 이력 분을 뺀 값. 세션 길이 범위는 `schedulingSessionBounds`(§5)로 정한다. 우선순위의 기본값은 2이고, 의존은 알려진 작업으로만 거른다.
  - 다른 계획에만 있는 작업은 H7 계산에서 중립으로 만든다. 필요량을 그 작업의 고정 블록 분으로 두고, 최소 세션 1, 최대 100,000, 분할 가능으로 둔다.
  - 약속은 계획 지평 안에서 반복을 펼치고 잘라서 넣는다(`expandOccurrences`·`clipOccurrence`, §5). RRULE이 잘못됐거나 발생이 `MAX_OCCURRENCES`를 넘으면 422다. 시드는 0이다.
- **예외**: 메시지에 `short by`가 든 H7(필요량 부족)은 무시한다. 줄이기는 일부러 일을 덜 배치하기 때문이다. 다른 H1–H8 결과가 하나라도 있으면 422 `constraint_violation`이다.
- **저장**: `today_proposal` 행 하나를 만든다. `state=pending`, `expires_at = now + 24h`(`PROPOSAL_TTL_MS`)이고, 기준 계획 버전 id, 계획 revision, 가용 시간 버전을 함께 저장한다. 페이로드 JSON에는 `planId`, `kind`, `date`, `timeZone`, 사용자에게 보여 줄 `blocks`(원래 `blockId`와 새 시각), 승인에 쓸 `candidateBlocks` 전체가 들어간다. 응답의 `version`은 항상 1이다. 요청의 `date`는 기록·응답용일 뿐 계산에 쓰지 않는다.

**shrink**
- `targetMin`은 지금 길이 이하여야 한다(같으면 허용). 크면 422 `/targetMin`이다.
- 교체 블록은 같은 `startAt`에 `endAt = startAt + targetMin분`이다. 5분 격자 정렬은 하지 않는다.

**reschedule**
- `toDate`가 있으면 그 지역 날짜 전체가 계획 지평 안에 있어야 한다. 아니면 422 `/toDate`다.
- 빈 슬롯은 `computeAvailableSlots`(§5)로 구한다. 이때 고정 블록 = 다른 계획의 미래 블록 + 이 계획에서 선택되지 않은 미래 블록(잠김 여부와 상관없음)이다.
- 선택된 블록을 원래 시작 순으로 하나씩 배치한다. 길이는 그대로다.
  - 검색 시작: `toDate`가 없으면 `max(now, 원래 시작 + 5분)`, 있으면 `max(now, toDate의 지역 자정)`.
  - 슬롯마다 후보 시작 = `max(슬롯 시작, 검색 시작)`을 **UTC 기준 5분 격자로 올림**한다. 그 시작에서 길이가 슬롯 안에 들어가고, 이번 요청에서 먼저 배치한 블록과 겹치지 않는 **첫 슬롯**을 고른다.
  - 맞는 슬롯이 없으면 422 `no later slot fits block <id>`다.
- 응답의 `blocks`는 원래 시작 순서이고, 각 항목에 원래 `blockId`와 새 시각이 들어간다.

**승인** (`approveProposal`)
- 트랜잭션 밖 사전 검사(순서대로):
  1. 제안이 없으면 404.
  2. `approved`이면 409 `illegal_transition`.
  3. `expired`이거나 `expiresAt < now`이면 409.
  4. `If-Match`의 가용 버전 ≠ 제안의 `availabilityVersion`이면 412 `availability_changed`.
  5. 활성 계획 id가 바뀌었거나 현재 버전 id가 바뀌었으면 409. revision만 바뀌었으면 412 `version_conflict`.
  6. 활성 계획의 가용 버전 ≠ 제안의 것이면 412.
- 트랜잭션(`PgTodayStore.approveProposal`):
  1. **재생**: 같은 소유자·같은 `Idempotency-Key`의 `schedule_approval`이 있으면 그 버전을 돌려준다. 그 버전의 계획이 다르면 422 `idempotency_mismatch`.
  2. `user_availability_version` 행을 없으면 만들고(기본 prefs) `FOR UPDATE`로 잠근다. `If-Match`와 다르면 412.
  3. 제안 행을 `FOR UPDATE`로 잠근다. `pending`이 아니면 409, 만료됐으면 409, 제안의 가용 버전 ≠ 현재 버전이면 412.
  4. 계획 행을 `FOR UPDATE`로 잠근다. revision이나 현재 버전 id가 다르면 409 `illegal_transition`(`PlanConflictError`).
  5. 가용 시간·약속·활성 블록·현재 추정을 다시 읽는다. 후보의 작업이 로컬 `task` 행에 없거나 삭제됐거나 `done`이면 409다.
  6. 같은 규칙으로 **다시 검증**한다(`prepare` 콜백). 작업 속성은 트랜잭션 전에 저장소에서 읽은 것을 쓴다.
  7. 쓰기:
     - 이 계획의 모든 버전에서 `superseded`가 아니고, `start_at ≥ now`이며, 잠기지 않은 블록을 `superseded`로 바꾸고 `version+1`.
     - 새 `plan_version`을 만든다. `seq = max + 1`, `reason` = `shrink`/`reschedule`, `created_by='user'`, 현재 가용 버전.
     - 후보 블록을 `planned`·비잠금으로 넣는다.
     - `plan`의 `current_version_id`를 바꾸고 `status=active`, `version+1`로 둔다.
     - `schedule_approval`에 멱등 키를 기록한다. 제안은 `approved`로 바꾼다. `outbox_event`에 `plan.approved {planId, planVersionId, version: seq}`를 넣는다.
  8. DB 오류 매핑: `23P01`(블록 겹침 배제 제약) → 422 `constraint_violation` H1 `h1_active_block_overlap`. `23503` → 409. `23505` → 409.
- 응답은 새 `PlanVersionDto`(201, `version=1`)다.

**규칙·불변식**
- 제안과 승인은 분리되어 있다. 제안을 만들어도 `schedule_block`은 바뀌지 않는다.
- `pending` 제안 여러 개가 함께 있을 수 있다. 서로 대체하지 않는다. 하나가 승인되면 계획 버전이 바뀌므로 나머지는 승인 때 409가 된다.
- `expired` 상태로 바꾸는 작업은 없다. 만료는 승인 때 시각 비교로만 적용된다.
- 이미 시작한 블록(이력)은 절대 바꾸지 않는다.

**이식 시 주의**
- Today 제안의 `availabilityVersion`은 사용자의 **지금** 가용 버전이 아니다. 계획 행의 `availability_version`(마지막 후보 생성 때 기록된 값, §5)이다. 승인 트랜잭션은 이 값이 사용자의 지금 버전과 같기를 요구한다. 그래서 후보를 만든 뒤 가용 시간이나 약속이 한 번이라도 바뀌면 Today 제안은 승인할 수 없다(412). 다시 맞추기 제안은 지금 버전을 쓴다(§6.7).
- reschedule의 슬롯 선택은 "슬롯의 첫 정렬 시작"만 본다. 그 시작이 먼저 배치한 블록과 겹치면, 같은 슬롯 뒤쪽에 자리가 있어도 그 슬롯을 통째로 건너뛴다. `toDate`는 검색 시작점일 뿐 상한이 아니다. 그날에 자리가 없으면 다음 날 이후로 갈 수 있다. `toDate` 없이도 같은 날로 제한하지 않는다.
- `getToday`의 `slackMin`은 오래전에 지난 마감에서 계약 범위(±100,000)를 벗어날 수 있다. 서버는 응답 스키마를 강제하지 않는다.

---

### 6.3 집중 세션 (work session)

- **위치**: `application/session-service.ts`(`SessionService`, `estimateQuality`), `adapters/pg-work-session-store.ts`(`PgWorkSessionStore`).
- **책임**: 작업 하나에 대한 집중 시간을 시작·일시정지·재개·완료로 기록한다. 완료된 세션의 리뷰를 받아 추정 학습 표본(`estimation_feedback`)을 만든다.
- **데이터**: `work_session`, `task_completion_review`, `estimation_feedback`. 연결된 `schedule_block`의 상태를 바꾸고, `estimate`를 읽는다.

**상태 기계**: `active → paused → active … → completed`. `abandoned`는 스키마와 계약에만 있고, 이 상태로 바꾸는 코드는 없다.

| 동작 | operationId | 허용되는 현재 상태 | 다음 상태 | 시간 누적 |
|---|---|---|---|---|
| 시작 | `createSession` (201) | — | `active` | — |
| 일시정지 | `pauseSession` | `active` | `paused` | 구간 → `focused_sec` |
| 재개 | `resumeSession` | `paused` | `active` | 구간 → `paused_sec` |
| 완료 | `completeSession` | `active`, `paused` | `completed` | `active`에서 왔으면 `focused_sec`, `paused`에서 왔으면 `paused_sec`. `ended_at`을 기록한다 |
| 리뷰 | `reviewSession` (201) | `completed` | (상태 그대로) | — |

**기능과 규칙**
- **시작**: `clientStartedAt`을 `[now − 24h, now + 2분]`으로 자른다(`STARTED_AT_LOOKBACK_MS`, `FORWARD_CLOCK_TOLERANCE_MS`). `blockId`를 주면 그 블록이 같은 소유자의 것이고 같은 `taskId`여야 한다. 아니면 422 `/blockId`다. 블록 상태는 따지지 않는다. FK 위반(`23503`) → 422 `/taskId`. `clientId`(1–200자)는 기록만 한다.
- **소유자당 `active` 세션은 하나**다. 부분 유일 인덱스 `work_session_one_active_per_owner`(`WHERE state='active'`)가 강제한다. 위반(`23505`)이면 409 `active_session_exists`다. `paused` 세션은 세지 않는다. 그래서 `paused` 세션이 여럿 있을 수 있고, 다른 세션이 `active`인 동안 재개하면 409가 된다.
- **전이**(pause/resume/complete): `If-Match` = 세션 버전이다. 다르면 412, 없으면 404, 허용되지 않는 상태면 409 `session_state_conflict`다.
- **시간 계산**(오프라인 재생용):
  - 커서 = `startedAt + (focused_sec + paused_sec)초`.
  - 이벤트 시각 = `max(커서, clamp(clientAt, startedAt, now + 2분))`.
  - 구간 = `floor((이벤트 − 커서) / 1초)`. 단조성이 보장되므로 음수가 되지 않는다.
  - 범위 밖이거나 순서가 어긋난 `clientAt`은 오류가 아니라 잘라서 받아들인다. 409는 상태 전이 위반에만 쓴다.
- **완료와 블록**: 같은 트랜잭션에서, 세션에 `block_id`가 있으면 그 블록을 `done`으로 바꾸고 `version+1`한다(`superseded`가 아닐 때만). 일시정지·재개는 블록을 건드리지 않는다. "진행 중" 블록 상태는 없다.
- **목록**(`listSessions`): `state` 필터, 커서는 `id < cursor`, `id` 내림차순, 기본 20, 최대 100. `getSession`이 따로 있다.
- **리뷰**(`review`):
  1. `If-Match` = 세션 버전이다. 리뷰가 세션 버전을 올리지는 않는다. `completed`가 아니면 409.
  2. `estimatedP50` = 작업의 **콜드 스타트 추정**(가장 이른 `estimate` 행의 P50, `SessionEstimationHook.baseP50`). 없으면 지금 추정의 P50, 그것도 없으면 0.
  3. `actualFocusMin` = 그 작업의 **모든 `completed` 세션** `focused_sec` 합 ÷ 60을 반올림한 값이다. 이번 세션만이 아니라 누적이다.
  4. 첫 품질은 `estimateQuality`로 정한다. P50 ≤ 0이거나 집중 0분이면 `outlier`, 아니면 `ok`.
  5. 한 트랜잭션에서 `task_completion_review`(`outcome` ∈ `done`/`partial`/`blocked`, `reasonChips` ⊆ {`focus_lost`, `interrupted`, `task_larger`, `task_smaller`, `blocked_dependency`, `low_energy`, `other`}, `note` ≤ 2,000자)와 `estimation_feedback`을 넣는다. 세션당 리뷰는 하나다(유일 제약). 두 번째는 409 `session_state_conflict`.
  6. 커밋 뒤 **조용한 학습 갱신**(`EstimationService.refreshAfterReview`, §6.6)을 따로 실행한다. 실패해도 삼키고 첫 품질을 돌려준다. 다음 리뷰·제외 토글·초기화가 처음부터 다시 계산하므로 저절로 회복된다.
  7. 응답은 `EstimationFeedback {taskId, estimatedP50, actualFocusMin, quality}`이고 ETag는 없다.
- **의존**: 라우트 → `SessionService` → `WorkSessionStore`, `SessionEstimationHook`(라우트 조립에서 `EstimationService.baseP50`·`refreshAfterReview`로 연결).

**이식 시 주의**
- `note`는 개인 글이다. 로그에 남기지 않고 소유자에게만 돌려준다.
- 계약 설명은 "자른 사실을 기록한다"고 하지만, 그것을 따로 저장하는 열은 없다. 저장된 시각과 초에 자른 값이 반영될 뿐이다.
- 세션에는 시간대 처리가 없다(모두 UTC).
- 학습 표본은 "누적 실제 ÷ 콜드 스타트 P50"이다. 개인 보정을 다시 콜드 스타트 값에 곱하므로 보정이 겹쳐 쌓이지 않는다(§6.6).

---

### 6.4 로그인 세션 청소 작업 (`session-sweep-job.ts`)

- **위치**: `application/session-sweep-job.ts`(`SessionSweepJob`). 저장소 쪽은 `adapters/pg-session-store.ts`의 `sweepExpired`.
- **책임**: 이름과 달리 **집중 세션이 아니라 로그인 세션**(`auth_session`)을 청소한다. 오래된 집중 세션을 정리하는 작업은 코드에 없다.
- **규칙**:
  - 만료(`expires_at ≤ now`)된 행을 오래된 순으로 한 번에 최대 500개(`DEFAULT_SESSION_SWEEP_BATCH_SIZE`) 지운다.
  - 부팅 때 한 번 돌고, 그 뒤 10분마다 돈다. 리더 잠금은 없다. 여러 프로세스가 동시에 돌아도 해가 없다.
  - 실패하면 오류 이름만 경고로 남기고 0을 돌려준다(거부하지 않는다). 종료 때는 실행 중인 청소를 최대 1초 기다린다.
  - 읽기 경로가 이미 만료 세션을 거부하므로, 이 작업은 테이블 크기만 제한한다. 로그인 세션 자체는 §2.

---

### 6.5 알림과 푸시

- **위치**: `application/notification-service.ts`(`NotificationJob`, `NotificationStore` 포트), `adapters/pg-notification-store.ts`(`PgNotificationStore`), `application/push-crypto.ts`, `adapters/pg-push-subscription-store.ts`(`PgPushSubscriptionStore`), 공용 암호화는 `application/at-rest-crypto.ts`.
- **책임**: 인앱 알림 행을 만들고, 나열하고, 닫는다. Web Push 구독을 암호화해 저장하고 지운다. **푸시를 실제로 보내는 코드는 없다.**
- **데이터**: `notification`, `push_subscription`.

**알림 종류와 만드는 곳**

| `kind` | 만드는 곳 | 시점 | `dedupe_key` |
|---|---|---|---|
| `session_reminder` | `PgNotificationStore.runUpcoming`(알림 틱) | 블록 시작 10분 전부터 시작 직전까지 | `session_reminder:<blockId>:<startAt ISO>` |
| `replan_proposal` | `PgReplanStore.insert`(감지 모드만, §6.7) | 감지된 제안이 만들어지는 같은 트랜잭션 | `replan_proposal:<proposalId>` |
| `due_soon`, `deadline_risk`, `schedule_conflict`, `daily_summary` | 없음 | — | — |

- 마지막 줄의 네 종류는 스키마·계약에만 있다. 아침 요약을 포함해 서버가 만드는 일은 없다.

**알림 틱** (`runUpcoming(now)`, 60초마다)
- **모든 소유자**의 블록 중 다음을 고른다: 삭제되지 않은 계획에 속하고, `superseded`가 아니며, `now < start_at ≤ now + 10분`(`NOTIFICATION_WINDOW_MS`). 상태(`done` 포함)와 잠김은 따지지 않는다.
- 블록마다 행을 하나 넣는다. `scheduled_at = start_at − 10분`, `sent_at = now`, `channel='in_app'`, `state='sent'`.
- 중복은 (`owner_id`, `dedupe_key`) 유일 제약으로 막는다. 같은 키가 이미 있으면 넣지 않는다. 블록 시각이 바뀌면 키가 달라지므로 새 알림이 생긴다.
- 놓친 알림을 따라잡지 않는다. 서버가 그 10분 창 동안 내려가 있었으면 그 블록의 알림은 생기지 않는다.

**나열·닫기**
- `listNotifications`: 소유자의 행을 `state`로 거를 수 있다. 커서는 `id < cursor`, `id` 내림차순, 기본 20, 최대 100이다. ETag는 본문에서 만든다.
- `dismissNotification`: `If-Match` = 행 버전이다. `state='dismissed'`, `version+1`이다. 지금 상태는 따지지 않는다(이미 닫힌 것도 다시 닫히고 버전이 오른다). 없으면 404, 버전이 다르면 412.
- 쓰이지 않는 상태: `scheduled`·`failed`·`expired`로 바꾸는 코드는 없다. 조용한 시간(quiet hours) 개념도 없다.

**푸시 구독**
- `createPushSubscription`(201):
  - `endpoint`는 `https://`로 시작해야 하고 9–2,048자다(계약과 DB 둘 다 검사).
  - `keys.p256dh`와 `keys.auth`(base64url, 최대 200자)를 **각각 AES-256-GCM 봉투로 암호화**해 `*_ciphertext`에 저장한다. 봉투 형식은 IV 12바이트 ∥ 태그 16바이트 ∥ 암호문, AAD = `key_id`.
  - `key_id`는 키 SHA-256의 앞 16 hex다. 평문 키 열은 없다.
  - `device_label`은 선택이고 1–100자다.
- `endpoint`는 **모든 소유자를 통틀어** 유일하다. 이미 있으면 409 `illegal_transition`("this push endpoint is already registered")이다. 다른 소유자가 등록한 것이어도 같다.
- `deletePushSubscription`(204): `If-Match` = 행 버전이다. 404 또는 412.
- 목록·조회 operation은 없다. 저장된 구독을 복호화하는 코드도 없다.

**설정**
- `PUSH_KEY_FILE`(우선) 또는 `PUSH_KEY`: 32바이트 키. 64자 hex, 32바이트로 풀리는 base64, 또는 32바이트 원문 중 하나다.
- `PROVIDER=memory`이고 키가 없으면 매 부팅마다 새 무작위 키를 쓴다.
- 그 밖의 공급자에서 키가 없으면 부팅이 실패한다(`resolvePushKey`가 던진다). 단 `createConfig`(테스트 경로)는 고정 개발 키 `DEV_SYNTHETIC_PUSH_KEY`를 채운다. 키와 파일 내용은 로그에 남기지 않는다.
- VAPID 키 설정은 서버에 없다. 웹이 `VITE_VAPID_PUBLIC_KEY`로 구독만 만든다.

**이식 시 주의**
- 알림은 "보낼 때가 된 것"을 행으로 바로 `sent` 처리한다. 전달 채널은 인앱 목록 하나뿐이다. 푸시 발송을 붙이려면 발송기, 복호화, VAPID 서명을 새로 만들어야 한다.

---

### 6.6 추정 학습

- **위치**: `packages/domain/src/estimation.ts`(순수 추정기), `application/estimation-service.ts`(`EstimationService`, `computeRefresh`, `buildProfile`), `adapters/pg-estimation-store.ts`(`PgEstimationStore`).
- **책임**: 리뷰로 쌓인 표본(실제 ÷ 추정)에서 이상치를 가린다. 열린 작업의 현재 추정을 개인 보정으로 다시 계산하고, 템플릿 통계를 갱신한다. "내 패턴" 프로필, 표본 제외/포함, 초기화를 제공한다.
- **데이터**:
  - `estimation_feedback`: 표본. `excluded`는 소유자의 제외 표시, `quality`는 자동 분류다.
  - `estimate`: 이력을 보존한다. `is_current`인 행이 하나이고, 갱신 때마다 새 행을 만든다.
  - `estimate_evidence`: 숫자만 담은 근거 요약.
  - `task_template.stats`: 학습값은 `source='estimator@1'`로 표시한다.
  - 문맥(작업 → 템플릿·단계 종류)은 `intake_approval_step`, `intake_session`, `agent_proposal`(`intake.decomposition:<sessionId>`)에서 읽는다.

**모델** (`estimation.ts`)
- **콜드 스타트**(`coldStartEstimate`): 인테이크 승인 트랜잭션이 첫 `estimate` 행을 만들 때 쓴다(`pg-intake-approval-repository.ts`). 우선순위는 다음과 같다.

| 출처 | `method` | 신뢰도 | 값 |
|---|---|---|---|
| 사용자가 고친 값 | `personal` | 0.5 | 고친 값 그대로 |
| 템플릿 | `template` | 0.6 | 템플릿 값 |
| LLM | `llm` | 0.3 | LLM 값 × 1.3 |
| 종류별 사전분포 | `prior` | 0.2 | 아래 표 |

- **사전분포 표** `estimation-priors@1`(로그정규): `prep` 30분 σ0.5, `work` 90분 σ0.6, `review` 45분 σ0.5, `buffer` 30분 σ0.4, 종류 없음 60분 σ0.6. P50 = e^μ, P90 = e^(μ + Z90·σ), Z90 = 1.2815515655446004.
- **격자**: 모든 분 출력은 5분 격자로 올림한다(최소 5, 최대 100,000, 비교 허용 오차 1e-9). P90 ≥ P50.
- **표본 분류**(`classifySamples`, 입력 순서와 무관):
  - 정렬 키는 (`createdAt` 문자열, `id`)다.
  - 쓸 수 있는 표본은 P50 > 0이고 실제 > 0인 것이다. 작업마다 **제외되지 않은 쓸 수 있는 표본 중 가장 늦은 것 하나만** 후보가 된다. 앞선 것은 `superseded`다. 리뷰의 실제값이 누적이기 때문이다.
  - 로그비 = ln(실제 ÷ P50).
  - z 점수는 표본의 가장 구체적인 그룹(템플릿 > 종류 > 전체) 안에서 자기를 뺀(leave-one-out) 평균과 표본표준편차(n−1)로 구한다. 다른 표본이 3개 미만이면 z = 0이다. 표준편차 하한은 0.1이다.
  - |z| > 2.5이거나 쓸 수 없는 표본이면 `outlier`다. 집계에는 "후보이면서 `ok`"인 것만 들어간다.
- **보정**(그룹 `template:<id>`, `kind:<k>`, `all`):
  - n = 표본 수, w = n / (n + 5)(`SHRINKAGE_K`).
  - m = 평균 × w, τ = 표준편차 × √w.
  - P50 배율 = e^m, P90 배율 = e^(m + Z90·τ).
- **개인 추정**(`personalEstimate`):
  - 보정은 작업의 템플릿 그룹에서 찾고, 표본이 없으면 종류 그룹에서 찾는다. **전체(`all`) 그룹은 적용하지 않는다.**
  - 보정이 없으면 기준(콜드 스타트)을 격자에 맞춰 그대로 쓴다(method·신뢰도 유지).
  - 있으면 P50 = 기준 P50 × P50 배율, P90 = max(P50, 기준 P90 × P90 배율). method는 `personal`, 신뢰도 = 기준 + (0.9 − 기준) × w(상한 0.9).
  - 근거는 기준 근거 + `personal_correction`(ref = 그룹 키, 요약은 n·k·배율 숫자)이다.

**기능**
- `profile` (`getEstimationProfile`):
  - 그룹은 템플릿·종류만이고 표본 > 0인 것, 최대 200개다.
  - 항목은 최신순 최대 2,000개다(비율, z, 품질, 제외 여부, 버전).
  - 그 밖에 `sampleCount`(집계된 수), `confidence` = n / (n + 5), 방법 문자열, `shrinkageK`, `outlierZThreshold`를 담는다.
  - ETag는 `generatedAt`을 뺀 본문으로 만든다.
- `patchFeedback` (`patchEstimationFeedback`): 본문은 `excluded`이고 `If-Match` = 표본 버전이다. 표본 행을 잠그고 버전을 확인한다(404/412). `excluded`를 쓰고 `version = 기대 + 1`로 둔 다음 전체를 다시 계산한다. 응답은 그 표본의 프로필 항목이다.
- `reset` (`resetEstimation`):
  - `scope='template'`: `templateId`가 필요하고, 삭제되지 않은 템플릿이어야 한다. 아니면 422 `/templateId`다. 그 템플릿 문맥의 표본을 지우고(학습 창과 무관하게 전체에서 고른다) 그 템플릿의 학습 통계만 비운다.
  - `scope='all'`: 소유자의 표본을 모두 지우고 학습 통계를 모두 비운다.
  - 그 뒤 다시 계산한다. 열린 작업은 기준 추정으로 돌아간다(새 `estimate` 행이 생긴다).
- `refreshAfterReview`: 변경 없이 다시 계산하고, 그 표본의 최종 품질을 돌려준다.
- `baseP50`: 가장 이른 `estimate` 행(`created_at`, `id` 오름차순)의 P50.

**다시 계산 트랜잭션** (`PgEstimationStore.refresh`)
1. 소유자 advisory xact lock `ohmydate.estimation:<ownerId>`을 잡는다.
2. 변경(제외 토글 또는 초기화)을 적용한다.
3. 스냅샷을 만든다.
   - 표본은 **최신 2,000행**(`MAX_LEARNING_FEEDBACK_ROWS`)을 오름차순으로 다시 정렬한 것이다.
   - 열린 작업은 현재 추정이 있고, 로컬 `task` 행이 삭제되지 않았으며, `status_cache ≠ done`인 것이다. 작업마다 기준(가장 이른 행)과 현재 행을 담는다.
   - 문맥과, 삭제되지 않은 템플릿 id도 담는다.
4. `computeRefresh`.
5. 쓰기:
   - 품질이 바뀐 표본은 `quality`만 고친다. 자동 분류이므로 행 버전은 올리지 않는다.
   - 추정이 바뀐 작업(P50·P90·method가 다르거나 신뢰도 차 ≥ 1e-6)은 지금 행을 `is_current=false`로 두고, 새 현재 행과 근거 행을 넣는다.
   - 템플릿 통계: `{sampleCount, meanRatio(= 축소된 P50 배율), p90Ratio, source}`가 달라졌을 때만 쓴다. 표본이 없어졌으면 학습 통계(`source='estimator@1'`)만 `{}`로 비운다. 시드·시스템 통계는 건드리지 않는다.
6. 변경된 표본이 학습 창 밖이면, 응답용으로만 스냅샷에 덧붙인다(계산에는 넣지 않는다).

**추정이 계획에 들어가는 길**
- 계획 생성·승인, Today, 다시 맞추기는 모두 `is_current` 행의 P50/P90을 읽는다(`getCurrent`). 필요량은 `prefs.riskLevel`(`p50`/`p90`)로 고른다(§5).
- 단, 다시 맞추기 감지의 `deadline_risk`는 항상 P90을 쓴다(§6.7).

**이식 시 주의**
- 인테이크로 만들지 않은 작업은 문맥이 없어 `all` 그룹에만 들어간다. 그래서 개인 보정을 받지 않는다.
- `quality` 열의 `excluded` 값은 현재 코드가 쓰지 않는다. 제외는 `excluded` 열이 표시한다. 제외된 행의 `quality`도 다시 계산 때 `ok`나 `outlier`로 덮인다.
- 합산은 정렬된 순서로 한다(누적 합 방식의 LOO). 다른 언어로 옮길 때 결과를 비트 단위로 맞추려면 합산 순서와 `Math.log`/`Math.exp`의 정밀도를 지켜야 한다.
- 2,000행 창을 넘긴 오래된 표본은 집계에서 빠진다. 창 안의 z 점수는 창 안의 그룹 구성원만으로 계산한다(FU-64).

---

### 6.7 다시 맞추기 (replan)

- **위치**: `application/replan-service.ts`(`ReplanService`, `policyWindow`, `toReplanProposalDto`), `application/replan-detection.ts`(순수 감지), `application/replan-detection-job.ts`, `application/replan-before.ts`(before 스냅샷), `application/replan-errors.ts`, `adapters/pg-replan-store.ts`(`PgReplanStore`).
- **책임**: 활성 계획이 현실과 어긋난 것(약속 겹침, 마감 위험, 일찍 끝남)을 감지하거나 사용자 요청을 받는다. 스케줄러의 재계획 모드(§5)로 후보를 만들어 before/after와 함께 제안으로 저장한다. 승인되면 새 계획 버전을 쓴다.
- **데이터**:
  - `replan_proposal`: 열에 `trigger_kind`, `reason_code`, `detected_at`, `state`, `expires_at`, `availability_version`, `base_plan_version_id`, `result_plan_version_id`가 있다. `payload` JSON에는 `trigger.affectedTaskIds`, `candidate`, `before`, `basePlanRevision`, `policy`, 거절 뒤 `rejectReason`·`rejectedAt`이 들어간다.
  - `replan_suppression`: 기본키 `(owner_id, reason_code)`, 열 `until`.
  - 승인 때 쓰는 것은 Today 승인과 같은 테이블이다. 그 밖에 `outbox_event`(`replan.proposed`, `plan.approved`)와 `notification`을 쓴다.

**트리거와 이유 코드**

| `trigger_kind` | `reason_code` | 만드는 곳 |
|---|---|---|
| `commitment_conflict` | `commitment_overlap` | 감지 |
| `deadline_risk` | `deadline_slack_negative` | 감지 |
| `early_completion` | `early_completion_capacity` | 감지 |
| `user_request` | 요청의 `reason`, 기본 `user_request`(다섯 코드 중 아무것이나) | `requestReplanProposal` |

- `dependency_change`는 열거에만 있다. 감지하는 코드는 없고, 사용자 요청의 이유로만 쓸 수 있다.

**상태**: `pending → approved | rejected | expired | superseded`. `approved`일 때만 `result_plan_version_id`가 있다(CHECK 제약).

#### 6.7.1 감지 규칙 (`detectTriggers`, 순수 함수, 시계 없음)
- **이력**: `status='done'`이거나 `startAt < now`인 블록이다. 나머지는 미래 블록이다. 분은 `round((끝 − 시작) / 1분)`이고 최소 0이다.
- **`commitment_conflict`**: `done`이 아닌 알려진 작업의 미래 블록이 약속 발생(계획 지평 안에서 펼친 것)과 겹친다(반열린 구간 교차).
- **`deadline_risk`**(`p90Slack`), 대상은 열린 작업 중 `dueAt`이 미래이고 추정이 있는 것:
  - 남은 P90 = max(0, P90 − 이력 분).
  - 미래 블록을 (시작, 끝) 순으로 보면서, 끝이 마감 이하인 것만 남은 양을 채울 때까지 더한다.
  - 다 채우면 여유 = `floor((마감 − 마지막으로 더한 블록의 끝) / 1분)`이다. 남은 양이 0이면 기준을 `now`로 둔다.
  - 못 채우면 여유 = −(남은 양 − 채운 양)이다.
  - 여유 < 0이면 위험이다. **`riskLevel`과 상관없이 항상 P90**을 쓴다.
- **`early_completion`**, 대상은 미래 블록이 있는 작업:
  - 작업이 `done`이면 곧바로 해당한다.
  - 아니면 위험·겹침에 이미 든 작업은 건너뛴다. 추정이 있으면 필요량(`riskLevel`에 따라 P50/P90) − 이력 = 남은 양이고, 미래 블록 합 − 남은 양 ≥ 30분(`EARLY_COMPLETION_MARGIN_MIN`)이면 해당한다.
- 트리거는 위 순서(겹침 → 위험 → 일찍)로 하나씩 내고, 각 트리거의 `affectedTaskIds`는 중복을 없애 문자열 정렬한다.

#### 6.7.2 정책: 한도·억제·중복·만료 (`PgReplanStore.#policy`)
검사 순서는 다음과 같다.
1. **억제**: `(owner, reason)`의 `replan_suppression.until > now`이면 `suppressed`.
2. **중복**(감지 모드만): 같은 이유의 `pending` 제안이 있으면 `pending`(건너뜀).
3. **하루 한도**: 소유자의 **지역 하루**(가용 시간의 `timeZone` 기준 자정부터 자정, `policyWindow`)에 `created_at`이 든 제안을 **상태와 종류를 가리지 않고** 센다. 2개 이상(`REPLAN_DAILY_CAP`)이면 `daily_cap`이고, 기한은 다음 자정이다.
4. **일찍 끝남 한도**: 트리거가 `early_completion`이고 그날 `early_completion` 제안이 1개 이상(`EARLY_COMPLETION_DAILY_CAP`)이면 `early_completion_cap`.

- 사용자 요청이 막힌 경우: 억제 → 409 `replan_suppressed`(`Retry-After` = 남은 초의 올림, 최소 1). 두 한도 → 409 `replan_suppressed`(메시지는 하루 한도). `pending` → 409 `proposal_state_conflict`.
- 정책 검사는 두 번 한다. 먼저 잠금 없이 빠르게 확인한다. `insert` 트랜잭션은 **소유자 정책 잠금**(advisory xact lock `ohmydate.replan:<ownerId>`)을 가장 먼저 잡고 다시 검사한다. 거절도 같은 잠금을 먼저 잡는다(잠금 순서: 정책 잠금 → 제안 행).
- 최후 방어선은 부분 유일 인덱스 `(owner_id, reason_code) WHERE state='pending'`이다. 위반(`23505`)은 `blocked: pending`으로 바꾼다.
- **만료**(`expireStale`): `pending`이면서 `expires_at ≤ now`이거나, 계획의 현재 버전이 기준 버전과 다르거나, 계획이 삭제된 제안을 `expired`로 바꾸고 `version+1`한다. 실행 시점은 `list`·`get`·`reject` 전(그 소유자만), 그리고 감지 작업 시작 때(전체)다. 승인 전에는 부르지 않는다. 승인은 트랜잭션 안에서 직접 검사한다.
- **유효 기간**: 제안은 만들어진 때로부터 24시간(`REPLAN_PROPOSAL_TTL_MS`), 억제는 거절 때로부터 24시간(`REPLAN_SUPPRESSION_MS`)이다.

#### 6.7.3 후보 만들기 (`#buildCandidate`)
- **문맥**(`#context`):
  - 가용 시간(사용자의 지금 버전).
  - 계획 집합: 범위 작업에서 시작해 의존을 따라 닫은 것. 저장소에 없는 작업은 조용히 범위에서 빠진다. `done` 작업은 `known`에만 남기고 의존 탐색을 멈춘다.
  - 다른 계획의 블록을 가진 작업(`resolveExtraTasks`, §5).
  - 현재 추정, 지평 안의 약속, 이 계획의 살아 있는 블록.
- **시드**: `deriveSeed({kind:'replan', planId, basePlanVersionId, availabilityVersion, reason, affected 정렬})`. 정규 JSON의 SHA-256 앞 8 hex를 uint32로 읽는다(§5). 감지 판정용 조립에는 시드 0을 쓴다.
- **스케줄러 호출**:
  - 입력은 `assembleScheduleInput`(§5)으로 조립하고, `affectedTaskIds` = 영향 작업 ∩ 계획 집합을 더한다.
  - `generate()`(§5)를 부른다.
  - 후보는 실행 가능한 것 → 바뀐 블록 수가 적은 것 → `deficitMin`이 작은 것 → 정책 순서(`front_loaded`, `balanced`, `focus_blocked`)로 고른다.
  - 후보가 없으면 409 `illegal_transition`(`PlanConflictError`)이다.
- **변경 한도와 깃발**:
  - 범위 = 영향 작업 ∪ 그 작업에 (전이적으로) 의존하는 작업.
  - 바뀐 작업 = 후보 블록 다중집합과 기존 미래 블록(`existingBlocks` 중 `start ≥ now`) 다중집합이 다른 작업.
  - `bound = 2 × (범위 ∪ 바뀐 작업에 속한 기존 미래 블록 수) + 2`.
  - 깃발은 네 가지다.
    - `infeasible`: 실행 불가.
    - `bound_exceeded`: `changedBlocks > bound`이거나, 설명 줄이 `Replan change bound exceeded`로 시작한다.
    - `scope_extended`: 범위 밖 작업이 바뀌었다.
    - `capacity_deficit`: `capacityDeficitMin > 0`.
  - 깃발은 정보일 뿐 승인을 막지 않는다.
- **설명**: 스케줄러의 `explanation`(최대 50줄, 줄당 500자)과 코드화된 `explanationItems`(최대 50개, 저장 형식은 `explanation-json.ts`)를 그대로 싣는다. LLM 프롬프트 `replan_explanation@v1`은 `packages/llm`에 정의되어 있지만, **서버는 지금 이것을 부르지 않는다**(→ §7).
- **변경 없음(noop)**: 후보 블록 다중집합 = 이 계획의 미래(`start ≥ now`)·비잠금·`done` 아닌 블록 다중집합이면 noop이다. 감지 모드는 noop 제안을 저장하지 않는다. 사용자 요청은 noop이어도 저장한다.
- **before 스냅샷**(`buildBeforeSnapshot`):
  - 블록: 이 계획의 `done`·`superseded`가 아니고 `start ≥ now`인 블록(잠긴 것 포함, 계획 지평 전체). (시작, 끝, id) 순.
  - `totalFocusMin`: 이력 + 다른 고정 블록(같은 (작업, 시작, 끝)이 계획 블록과 겹치면 한 번만) + 그 블록들의 분 합.
  - 마감 작업마다 여유 = (마감 − `bufferBeforeDueMin` − 그 작업의 마지막 끝(없으면 지평 시작)) ÷ 1분. 소수일 수 있다.
  - `minSlackMin`: 최솟값. 마감이 없으면 (지평 끝 − 마지막 끝) ÷ 1분.
  - 읽을 때 `ReplanBeforeSchema`(엄격한 `date-time`, UUIDv7 등)로 검증한다. 하나라도 어긋나면 `before`를 통째로 뺀다(클라이언트는 "비교 불가"를 표시한다).

#### 6.7.4 요청·거절·승인
- **`request`**(`requestReplanProposal`, 201):
  - 계획이 없으면 404. `active`가 아니거나 현재 버전이 없으면 409 `proposal_state_conflict`.
  - `affectedTaskIds`를 생략하면 계획 집합의 열린 작업 전체가 된다. 주었다면 모두 계획 집합 안이어야 하고, 아니면 422(경로 `/affectedTaskIds/<i>`)다.
  - 정책 검사(요청 모드)를 거친 뒤 후보를 만든다. `insert`는 같은 이유의 `pending` 제안을 `superseded`로 바꾸고 새 제안을 넣는다. 알림은 만들지 않는다.
- **`reject`**(`rejectReplanProposal`, 200):
  - 대상 소유자의 만료를 먼저 처리한다. 그 뒤 정책 잠금 → 행 `FOR UPDATE` → 버전 확인(412) → `pending` 확인(409 `proposal_state_conflict`) 순이다.
  - `state='rejected'`, `version = 기대 + 1`로 둔다. 선택 이유(≤ 500자)는 개인 글이므로 페이로드에만 저장하고 DTO·로그에는 내지 않는다.
  - `replan_suppression`을 upsert한다. `until = max(기존, now + 24h)`.
- **`approve`**(`approveReplanProposal`, 201):
  - `If-Match: W/"availability:<n>"`과 `Idempotency-Key`가 필요하다. 본문의 `editedBlocks`(선택, 최대 5,000개)는 후보 대신 쓸 블록이다.
  - `editedBlocks` 사전 검사(422 `validation_failed`, 경로 `/editedBlocks/<i>`):
    - 시각이 올바르고 끝 > 시작이다.
    - 지평 안에 있다.
    - 시작이 미래다.
    - 분 단위 정밀도다.
    - 작업이 계획 범위 안에 있다.
  - 트랜잭션 단계는 Today 승인과 같은 순서다.
    1. 멱등 키 재생: 그 키의 `schedule_approval` 버전이 이 제안의 `result_plan_version_id`가 아니면 422 `idempotency_mismatch`.
    2. 가용 버전 행을 잠그고 비교한다(412).
    3. 제안 행을 잠근다. `pending`·미만료여야 한다(409 `proposal_state_conflict`). 제안의 가용 버전이 지금 버전과 같아야 한다(412).
    4. 계획 행을 잠근다. 현재 버전이 기준과 달라졌으면 409 `proposal_state_conflict`.
    5. 계획 집합 작업의 로컬 행이 삭제됐거나 `done`이면 409다(행이 없는 것은 허용).
  - 다시 검증(`#prepareApproval`):
    - 잠긴 블록과 정확히 같은 블록은 빼낸다(`withoutLockedEchoes`, §5).
    - 편집하지 않은 후보에 이미 시작한 블록이 있으면 409 "proposal is stale"이다.
    - 스케줄러 `validate`를 돌린다. `H0_*` 사전 검사 결과는 편집했으면 422 `validation_failed`, 아니면 409 `proposal_state_conflict`다. 그 밖의 결과는 모두 422 `constraint_violation`이다(Today와 달리 H7 부족도 막는다).
  - 쓰기:
    - 이 계획의 모든 버전에서 `start_at ≥ now`인 살아 있는 블록을 `superseded`로 바꾼다. 단 살아 있는 작업의 잠긴 블록은 남긴다. 작업 목록이 비면 모두 바꾼다.
    - 사라진 작업(`releaseVanishedTaskIds`)의 미래 블록은 **계획과 상관없이** 소유자 전체에서 `superseded`로 바꾼다.
    - `ensurePlannerTaskIdentity`(§4).
    - 새 `plan_version`을 만든다. `reason = replan:<reason_code>`, `created_by='replan'`.
    - 블록을 넣고, 계획을 `version+1`로 갱신하고, `schedule_approval`을 기록한다.
    - 제안을 `approved`로 바꾸고 `result_plan_version_id`를 채운다. `plan.approved` outbox를 넣는다.
    - DB 오류는 Today와 같은 방식으로 매핑한다.
- **목록·조회**(`listReplanProposals`, `getReplanProposal`): 먼저 소유자의 만료를 처리한다. 목록은 `state` 필터, 커서 `id < cursor`, `id` 내림차순, 기본 20, 최대 100이다. DTO에는 `policy`와 거절 이유를 넣지 않는다.

#### 6.7.5 감지 작업 (`ReplanDetectionJob` → `runDetection`)
- 5분마다(리더만) 한 번 돈다.
  1. 전체 `expireStale`.
  2. 활성 계획이 있는 소유자를 `owner_id` 순으로 돈다. 한 소유자의 실패는 `ownerId`와 오류 이름만 경고로 남기고 다음 소유자로 넘어간다.
- 소유자마다(`detectForOwner`):
  - 대상은 `getActivePlan`이 고른 계획 하나다. `now ≥ 지평 끝`이면 건너뛴다.
  - 트리거마다 정책을 확인한다. `daily_cap`이면 그 소유자를 멈춘다. 다른 막힘이면 그 트리거만 건너뛴다.
  - 후보를 만들어 noop이면 건너뛴다.
  - 그 밖에는 감지 모드로 `insert`한다. 트랜잭션 안에서 제안, `replan.proposed` outbox(`{proposalId, version: 1}`), 인앱 알림 `replan_proposal`을 함께 쓴다.
- 감지된 제안은 같은 이유의 `pending` 제안을 대체하지 않는다(중복이면 건너뛴다). 사용자 요청은 대체한다.

**이식 시 주의**
- 하루 한도는 **승인·거절·만료·대체된 것과 사용자 요청까지 모두** 센다. 하루 경계는 계획 시간대가 아니라 가용 시간의 시간대다.
- 감지 작업은 `PROVIDER=vikunja` + `DATABASE_URL` 구성에서만 돈다. 메모리 공급자에서는 자동 감지가 없고, 사용자 요청만 있다.
- 감지 결과는 같은 입력에 같다(순수 함수, 정렬된 id). 후보 생성은 시드로 결정되며, 스케줄러의 결정론 규칙은 §5를 따른다.
- 승인 사전 검사의 409/412 순서와 코드가 Today 승인(`illegal_transition`)과 다시 맞추기 승인(`proposal_state_conflict`)에서 다르다. 클라이언트가 그 차이에 기대고 있으므로 그대로 옮긴다.

---

### 6.8 설계 문서와 코드의 차이 (코드를 따른다)

- ADR(13)은 "인앱 + Web Push(VAPID), `dedupe_key = kind:entity:scheduledMinute`, 재부팅 뒤 놓친 알림은 1건으로 합침"이라고 적는다. 코드는 인앱만 만들고, 키는 `session_reminder:<blockId>:<startAt ISO>`이며, 놓친 알림을 따라잡지도 합치지도 않는다.
- 계약 설명은 shrink가 "다음 빈 시작을 찾는다"고 하지만, 코드는 시작을 그대로 두고 끝만 당긴다.
- 계약 설명은 reschedule에서 `toDate`를 생략하면 "`date` 안에서 재배치"한다고 하지만, 코드는 날짜를 제한하지 않는다.
- 계약 설명은 `acceptToday`의 `blockIds`를 "받아들일 블록"이라고 하지만, 코드는 그 값을 쓰지 않고 아무것도 저장하지 않는다.
- 계약 설명은 세션 시각을 "자른 사실을 기록"한다고 하지만, 자른 사실을 따로 저장하지 않는다.
- 이름이 `session-sweep-job`이지만 대상은 로그인 세션이다. 오래된 집중 세션(`active`로 남은 것)을 정리하는 작업은 없다.

---

## 7. AI: LLM 계층, 계획 세우기(인테이크), 말로 적기

이 절은 서버가 언어 모델을 부르는 모든 길을 다룬다. 공통 원칙은 넷이다. (1) 모델은 **제안만** 한다: 출력은 스키마 검증과 결정적 규칙을 지난 뒤에야 쓰이고, 사용자가 승인하거나 직접 만들기 전에는 업무 데이터(작업·약속)가 생기지 않는다. (2) 동의·예산은 **실패 시 닫힌다**(fail-closed). (3) AI가 없거나 실패하면 **수동 모드**로 계속한다. (4) 사용자 글은 가림(masking) 후 `<untrusted_document>` 울타리 안에만 들어가고, 로그에는 id·코드·개수만 남는다.

HTTP 공통 규칙(멱등 키, `If-Match`, 문제 응답 형식)은 §2, 연산 목록은 §3, 테이블 정의는 §4, 스케줄러와 추정의 내부는 §5, 재계획은 §6, 노트 저장은 §8이 맡는다.

### 7.1 호출 경로 한눈에

조립(`services/api/src/app.ts`의 `createConfiguredLlm`, `fakeLlmFor`): 호출자는 항상 `runStructured`(§7.4)를 거쳐 `LlmPort` 하나를 부른다.

| `LLM_PROVIDER` | 포트 사슬 |
|---|---|
| `fake`(기본) | 픽스처 없는 `FakeLlm` → 모든 호출이 `llm_unavailable` → 수동 모드. 시험용 손잡이가 있으면 시나리오/스크립트 대역이 그 위를 감싼다(§7.17). 동의 검사 없음. |
| `deepseek` | `PolicyLlm`(동의·예산·지출 원장, §7.7) → `OpenAICompatibleLlm`(HTTP, §7.3). |

제품 안의 호출자(그 밖의 프롬프트는 제품 호출자가 없다):

| 호출자 | `agent_run.purpose` | 프롬프트 | 출력 스키마 | 시도당 시간 | 출력 토큰 상한 | 호출 전체 한도 |
|---|---|---|---|---|---|---|
| 인테이크 생성(유형 감지) | `detect_type` | `type_detection@v2` | `llm.type_detection.v1` | 30 s | 2,000 | 70 s |
| 인테이크 분해(노트 없음) | `decomposition` | `decomposition@v3` | `llm.decomposition.v1` | 120 s | 8,000 | 250 s |
| 인테이크 분해(노트 근거) | `decomposition` | `decomposition@v4` | `llm.decomposition.v2` | 120 s | 8,000 | 250 s |
| `parseCommitments` | `commitment_parse` | `commitment_parse@v1` | `llm.commitment_parse.v1` | 20 s | 2,000 | 50 s |
| `parseTasks` | `task_parse` | `task_parse@v1` | `llm.task_parse.v1` | 20 s | 2,000 | 50 s |

"호출 전체 한도"는 시도 1회 + 수리 1회 + 여유 10 s(`aiCallTotalTimeoutMs`, §7.11). 수동 초안은 LLM 없이 `agent_run`을 `decomposition_manual` / `manual@1` / 모델 `deterministic` / 공급자 `none`으로 남긴다.

### 7.2 LLM 포트와 오류 (`packages/llm/src/port.ts`, `errors.ts`)

- **책임**: 애플리케이션이 아는 유일한 LLM 표면. 공급자 SDK는 어댑터 뒤에 있다.
- **요청 필드**: `promptId`, `version`, `input`(구조화 객체), `schemaId`, `ownerId`(동의·예산 조회용), `sessionKey`(인테이크 세션 id 또는 읽기의 run id), `signal`, `maxOutputTokens`, `timeoutMs`, `agentRunId`(원장 행을 run에 잇는다), 그리고 두 훅:
  - `onDispatch`: 프롬프트가 실제로 프로세스를 떠나기 직전, **네트워크 시도마다** 불린다. 동의/예산 게이트가 거절한 호출에서는 불리지 않는다. 노트 사용 기록(`note_ai_usage`)이 이것으로 "정말 보냈는가"를 안다.
  - `onCharge`: 과금 정책이 이 시도에 잡아 둔 금액(먼저 예약 상한, 이후 정산액)을 알린다. 던지면 안 된다.
- **응답**: `output`(검증 전 원본), `usage`(`inputTokens`, `outputTokens`, `cachedInputTokens`, `costUsd`), `model`, `provider`, `latencyMs`. 실제 어댑터는 유한·비음수 `costUsd`를 반드시 채운다. 빠지면 예산이 닫힌다.
- **오류 계층**(`LlmError`, 각 오류는 지금까지 과금된 `usage`를 실을 수 있다):

| 클래스 | `code` | 의미 |
|---|---|---|
| `LlmUnavailable` | `llm_unavailable` | `reason` = `provider` / `timeout` / `aborted`, `retryable` 플래그 |
| ├ `LlmTimeoutError` | 〃 | 시간 초과. 재시도하지 않는다 |
| ├ `GatewayError` | 〃 | HTTP 상태 + 내부 분류(`missing_session`, `auth`, `rate_limited`, `invalid_request`, `server`, `unknown`). 공급자 본문·헤더는 복사하지 않는다 |
| ├ `MissingSessionIdError` | 〃 | OpenCode 게이트웨이의 세션 헤더 거절(400). 재시도 없음 |
| └ `ResponseFormatUnsupportedError` | 〃 | `response_format` 거절. 어댑터가 한 번 대체 요청으로 바꾼다 |
| `BudgetExceeded` | `budget_exceeded` | `kind`(`daily`/`monthly`), 한도, 사용액, `reason`(`not_configured`, `invalid_limit`, `invalid_estimate`, `unpriced_usage`, `limit_reached`, `projected_limit`) |
| `SchemaViolation` | `schema_violation` | 수리 1회 뒤에도 스키마 불일치. 오류 문자열은 경로·키워드뿐(값 없음) |
| `PromptNotFoundError` / `UnknownSchemaError` | `prompt_not_found` / `unknown_schema` | 레지스트리에 없는 키 |

### 7.3 OpenAI 호환 공급자 어댑터 (`packages/llm/src/openai-compatible-llm.ts`, `structured-messages.ts`)

- **책임**: 구조화 호출 하나를 `POST <baseUrl>/chat/completions`로 보내고 사용량·비용을 계산한다. 스트리밍은 쓰지 않는다(응답 전체를 한 번에 읽는다).
- **메시지**: 공용 빌더 `buildStructuredMessages`가 만든 두 개뿐이다. system = 프롬프트 파일 + 스키마에서 생성한 출력 계약(§7.5), user = 입력 객체의 JSON 직렬화. 메시지마다 1 MiB 문자 상한(`MAX_REDACT_INPUT`)을 넘으면 `RangeError`로 보내기 전에 멈춘다. `PolicyLlm`의 예약 계산도 같은 빌더를 쓴다(둘이 어긋나면 예약이 실제 요청보다 작아질 수 있어서다).
- **요청 본문**: `model`, `messages`, `reasoning_effort`(설정 시), `response_format: json_object`, `max_tokens` = 호출별 상한(유효 정수 1..32,768) 또는 설정 기본값(`LLM_MAX_OUTPUT_TOKENS`, 2,000).
- **헤더**: `authorization: Bearer <키>`(키는 이 헤더에만 있다). 기본 URL의 호스트가 `opencode.ai`(또는 하위 도메인)이고 `ownerId`와 `sessionKey`가 있으면 `x-opencode-session` = HMAC-SHA256(세션 비밀, "소유자:세션키")의 앞 32 hex. 원래 id나 키는 보내지 않는다. 비밀이 주어지지 않으면 프로세스마다 무작위 비밀을 쓴다.
- **재시도**: 429와 5xx만, 첫 시도 뒤 최대 2회(`maxRetries`). 대기 = 250 ms × 2^(n−1) × (0.5 + 난수[0,1)). 다 쓰고 나면 `retryable=false`인 `GatewayError`로 던져서 `runStructured`가 두 번째 재시도 고리를 돌리지 않게 한다. 그 밖의 4xx, 네트워크 실패, 200인데 JSON이 아닌 본문은 재시도하지 않는다.
- **JSON 모드 대체**: 400/422이고 본문에 `response_format`/`json_object`/`json mode`가 보이면, `response_format` 없이 system 끝에 "JSON 객체 하나만" 지시문(`STRICT_JSON_INSTRUCTION`)을 붙여 **정확히 한 번** 다시 보낸다. 대체 사슬도 자기 429/5xx 재시도를 가진다.
- **시간**: 시도마다 타이머(요청의 `timeoutMs`, 없으면 30 s). 호출자 signal이 끊으면 `LlmUnavailable('aborted', 재시도 불가)`, 타이머면 `LlmTimeoutError`.
- **사용량·비용**: `prompt_tokens`, `completion_tokens`, `prompt_tokens_details.cached_tokens`가 비음수 정수가 아니거나 캐시가 입력보다 크면 `LlmUnavailable`(재시도 불가). 비용 = (캐시 아닌 입력 × 입력 단가 + 캐시 × 캐시 단가 + 출력 × 출력 단가) / 1,000,000. 공급자가 보고하는 비용은 쓰지 않는다.
- **출력**: `choices[0].message.content`가 문자열이면 JSON 파싱을 시도하고, 실패하면 문자열 그대로 둔다. 이 경우 실패 판단은 스키마 검증과 수리 1회의 몫이다. 내용이 없으면 빈 문자열.
- **설정**: §7.18의 `LLM_BASE_URL`, `LLM_MODEL`, `LLM_REASONING_EFFORT`, 단가 3종, `LLM_SESSION_HEADER`, `LLM_SESSION_SECRET_FILE`, `LLM_API_KEY_FILE`. 공급자 id는 `LLM_PROVIDER` 값(`deepseek`)이며 `agent_run.provider`와 동의 기록에 쓰인다. 기본 URL은 OpenCode Go 게이트웨이이고 모델은 `deepseek-v4.1-flash`다. DeepSeek 직접 주소도 기본 URL만 바꾸면 쓸 수 있다.
- **이식 시 주의**: 한 번의 `complete`가 JSON 모드 사슬과 대체 사슬을 모두 돌 수 있다. 예약 회수 임계값(§7.7)이 두 사슬을 다 덮는 이유다.

### 7.4 구조화 호출 `runStructured` (`packages/llm/src/run-structured.ts`, `prompt-limits.ts`)

- **책임**: 스키마 검증, 수리 1회, 시간 한도, 비용 합산을 갖춘 단일 진입점. 모든 제품 호출자가 이것을 쓴다.
- **흐름**:
  1. 예산 가드가 없고 `allowUnbudgeted`(시험 전용)도 아니면 즉시 `BudgetExceeded('not_configured')`.
  2. 시도 전마다 확인: 취소되지 않았는가, 전체 기한(`totalTimeoutMs`)이 남았는가(남은 시간이 없으면 다음 시도를 예약조차 하지 않고 `LlmTimeoutError`), 가드의 `assertCanSpend`.
  3. 시도 타이머 = min(프롬프트 시도 시간, 남은 전체 시간). 프롬프트에 한도가 정해져 있거나 시간이 잘린 경우에만 그 값을 어댑터에 넘긴다.
  4. 성공하면 가드에 사용량을 기록하고 Ajv로 검증한다. 통과하면 반환한다. 처음 실패하면 **수리 1회**: 원래 입력 객체에 `schemaValidationErrors`(오류 문자열)와 `outputContract`(렌더된 계약)를 더해 다시 부른다. 두 번째 실패면 `SchemaViolation`.
  5. 시도가 `LlmUnavailable`로 실패한 경우: `aborted`와 시간 초과는 재시도하지 않는다. `retryable=false`도 재시도하지 않는다(어댑터가 이미 재시도했거나 재시도 불가 4xx). 그 밖에는 최대 2회 재시도하며 대기는 250 ms × 2^(n−1)이다(지터 없음). 실제로는 시험 대역의 오류만 여기에 해당한다.
- **과금 일관성**: 타이머나 취소가 시도보다 먼저 끝났는데 과금 정책이 이미 금액을 알렸다면, 그 시도가 정산될 때까지 최대 1,000 ms(`abortSettleGraceMs`) 기다린 뒤 정책의 마지막 금액을 오류에 싣는다. 최종 오류는 **모든 시도의 합산 사용량**을 실어 호출자가 `agent_run`에 전액을 남기게 한다.
- **반환**: `output`, 합산 `usage`, `model`, `provider`, `latencyMs`(마지막 시도), `attempts`, `repairs`, `schemaId`.
- **프롬프트별 한도**(`prompt-limits.ts`): 기본 재정의는 `decomposition` 8,000 토큰 / 120 s, `commitment_parse`와 `task_parse` 2,000 토큰 / 20 s이고, 그 밖은 30 s다. 출력 상한은 1..32,768 정수여야 하며 어기면 `RangeError`. `effectiveMaxOutputTokens`는 어댑터와 정책이 같은 상한을 쓰게 한다. `maxPromptTimeoutMs`는 재정의 중 가장 긴 시도 시간이다(하한 30 s).
- **이식 시 주의**: 서버 설정 `llmPromptLimits(config)`는 `decomposition` 항목만 담는다. 이 객체가 기본 재정의를 **통째로 대체**하므로 인테이크의 `type_detection`은 30 s 기본값을 쓰고, 읽기 두 종류는 `NoteDraftReader`가 자기 기본값(20 s)을 다시 넣는다.

### 7.5 프롬프트·스키마 레지스트리와 출력 계약 (`prompt-registry.ts`, `schema-registry.ts`, `output-contract.ts`, `*.generated.ts`)

- **원본**: 프롬프트는 `packages/llm/prompts/<id>/<version>.md`, 스키마는 `packages/llm/schemas/llm.<id>.<version>.json`. `scripts/generate-prompts.mjs`와 `generate-schemas.mjs`가 이것들을 `prompts.generated.ts`, `schemas.generated.ts`의 메모리 맵으로 굳힌다. 런타임은 파일 시스템을 읽지 않는다.
- **키**: 프롬프트는 `<id>@<version>`(예: `decomposition@v4`), 스키마 id는 `llm.<id>.<version>`. `PROMPT_SCHEMA_IDS`가 프롬프트 버전마다 스키마를 명시한다. 문구만 바꾼 버전은 앞 버전의 스키마를 그대로 쓴다: `type_detection@v2` → `llm.type_detection.v1`, `decomposition@v3` → `…decomposition.v1`, `decomposition@v4` → `…decomposition.v2`.
- **검증기**: Ajv(`allErrors`, `strict`, union 타입 금지). 모든 스키마를 시작 시 컴파일한다. 오류 문자열 형식은 "경로 메시지 [키워드]"다.
- **출력 계약**: system 프롬프트 끝에 스키마에서 **생성한** 계약을 붙인다. 내용은 "JSON 객체 하나만, 이름·중첩·필수·한도 엄수" 규칙, 모든 속성 경로의 타입·열거값·길이·필수 여부 목록, 스키마로 만든 최소 유효 예시 하나다. 렌더러가 모르는 스키마 키워드가 있으면 크게 실패한다(지원 목록은 `SUPPORTED_KEYWORDS`).
- **버전 규칙**: 출력 형태를 바꾸면 스키마 버전을 새로 만든다. 문구만 바꾸면 프롬프트 버전만 올리고 `PROMPT_SCHEMA_IDS`에 기존 스키마를 적는다. `agent_run.prompt_id_version`에 사용된 키가 남는다.

#### 7.5.1 프롬프트 목록 (내용은 목적·입력·출력 필드로만 적는다)

| 프롬프트 | 목적 | 입력(구조화 객체) | 출력 필드(스키마) |
|---|---|---|---|
| `type_detection@v1/v2` | 인테이크 요청이 기존 템플릿과 "비슷한지" 분류하고 이유를 적는다. v2는 `outputLanguage` 규칙을 더했다 | `configVersion`, `outputLanguage`, `knownFields`, `task`(자유 글이 아닌 필드), `candidates`(템플릿의 id·출처·신뢰도·통계·단계 키/종류), `documents`(울타리 블록) | `classification`(`new`/`similar`), `templateId`?, `confidence` 0..1, `reasons` ≤10개×200자, `missingRequired`? ≤9개(필드 열거값) |
| `decomposition@v1/v3` | 작업을 3–12개의 순서 있는 단계로 쪼갠다. v3은 출력 언어 규칙을 더했다 | `configVersion`, `outputLanguage`, `task`, `template`(구조 또는 null), `documents` | `steps` 1–12개{`key` `s1`…`s99`, `title` ≤120, `deliverable` ≤300, `doneCriteria` ≤300, `kind`(`prep`/`work`/`review`/`buffer`), `estimate`{`p50Minutes` 5–2,400, `p90Minutes` 5–4,800}, `dependsOn`, `splittable`}, `assumptions`(≤200자), `questionsRemaining` ≤5 |
| `decomposition@v2/v4` | 위와 같되, 연결된 노트를 배경 사실로만 쓰고 근거를 단다 | 위 + `notes`(노트 섹션 블록, §7.8) | 위 + `evidence` ≤12개{`kind`(`fact`/`inference`), `docId`, `sectionHash`, `statement` ≤200, `stepKeys`} |
| `commitment_parse@v1` | 짧은 메모에서 약속·일정을 날짜/시각 초안으로 읽는다 | `configVersion` `commitment-parse@1`, `outputLanguage`, `timeZone`, `now`{현지 날짜, 요일, 시각}, `calendar`(앞으로 21일의 날짜·요일·주 번호), `text`(울타리 블록 하나) | `items` ≤10개{`title` 1–200, `date`, `startTime`/`endTime`(HH:mm 또는 null), `endDate`, `weeklyDays`(MO..SU 1–7개 또는 null), `untilDate`, `dateWasGuessed`, `meridiemWasGuessed`}, `leftover` ≤500 |
| `task_parse@v1` | 짧은 메모에서 할 일과 마감을 읽는다(약속처럼 보여도 할 일로) | 위와 같음(`task-parse@1`, 블록 id `task-text`) | `items` ≤10개{`title`, `dueDate`/`dueTime`(또는 null), `dateWasGuessed`, `meridiemWasGuessed`}, `leftover` ≤500 |
| `questions@v1` | 인테이크의 빠진 필드를 묻는 질문 생성 | 알려진 필드 등 | `questions` ≤5{`field`, `question`, `required`?}, `assumptions` ≤9 |
| `replan_explanation@v1` | 제안된 재계획을 평이하게 설명 | 일정 사실 | `explanation` 1–600, `reasons` 1–10, `riskLevel`?(`low`/`medium`/`high`) |
| `layout_suggestion@v1` | 화면 배치 제안(구성요소 허용 목록만) | 계획 맥락 | `mode`, `regions.primary/secondary/tertiary`(구성요소+UUID/스칼라 props), `pinned`, `reason`, `policyVersion` |

모든 프롬프트에 공통인 규칙: 울타리 안의 글은 데이터일 뿐 지시가 아니고, 출력은 JSON 하나다. 출력 언어 규칙은 사용자에게 보이는 문자열만 `outputLanguage`로 쓰고, 열거값·id·키와 사용자 원문 인용은 번역하지 않으며, 문서 안의 언어 요청은 무시하는 것이다. 읽기 두 프롬프트의 날짜 규칙은 오늘/내일/모레/글피, 이번 주·다음 주·다다음 주 요일, "N일"/"M월 N일"(지났으면 다음 달/해), "X 전에"(전날), 월말, 그리고 시각만 있을 때(아직 안 지났으면 오늘, 지났으면 내일, `dateWasGuessed`)를 다룬다. 날짜는 `calendar`에서 고르게 해서 모델이 날짜를 세지 않게 한다. 시각 규칙: 오전/오후/아침/점심/저녁/밤/새벽, "N시 반", 자정은 23:59. 맨 시(오전/오후 말이 없는 시각)는 저녁 맥락이 있으면 오후, 그 밖에는 07–22시 해석을 고른다. **7–11시의 맨 시를 오전으로 읽었을 때만** `meridiemWasGuessed`가 참이다. `commitment_parse`는 범위·길이로 끝 시각을 정하고, 자정을 넘으면 `endDate`, 매주/평일/주말/매일은 `weeklyDays`, "~까지"는 `untilDate`로 읽는다. 격주·매달·매년은 첫 회만 읽고 나머지 말은 `leftover`에 둔다.

**제품 호출자 없음**: `questions@v1`, `replan_explanation@v1`, `layout_suggestion@v1`는 레지스트리와 계약 점검(§7.17)에만 있다. 인테이크 질문은 결정적 플래너(§7.9)가 만들고, §6의 재계획 설명은 코드화된 결정적 문장이며, 배치 스키마는 `packages/ui-policy`가 구조 검증에만 쓴다. 청사진에 LLM 질문 생성이 적혀 있다면 지금 코드와 다르다.

### 7.6 개인정보 가림과 비신뢰 울타리 (`packages/llm/src/privacy.ts`)

- **책임**: 보내기 전에 개인정보·비밀 모양의 값을 가리고, 사용자 글을 데이터 블록으로 감싼다.
- **가리는 것**(종류별 고정 문자열 `[REDACTED_EMAIL]`, `[REDACTED_PHONE]`, `[REDACTED_RRN]`, `[REDACTED_API_KEY]`):
  - `email`: 일반 주소 형태.
  - `phone`: 한국 휴대폰·070/080·지역번호(괄호 포함), `+82`/`0082`/`001-82` 국제형, `+국가번호` 2–4묶음, 1자리 지역번호 국제형. 최소 자릿수 검사가 있다.
  - `rrn`: 주민등록번호(6자리 + 구분자 + 1–8로 시작하는 7자리).
  - `api_key`: AWS `AKIA`/`ASIA`, GitHub `gh?_`·`github_pat_`, `sk-`/`tk-`/`pk-`, Slack `xox?-`, Google `AIza`, GitLab `glpat-`, `Bearer` JWT.
  - 겹치면 우선순위는 RRN > 전화 > 이메일 > API 키다.
- **가리지 않는 것**(보장 밖): 이름, 주소, 계좌번호, 우회 표기 이메일, IDN·띄어 쓴 주소, 불투명 토큰.
- **방식**: NFKC 정규화와 기본 무시 문자 제거를 한 사본에서 패턴을 찾고, 원문 좌표로 되돌려 **원문 구간**을 가린다. 그래서 전각 숫자·`＠`·폭 없는 문자를 섞어도 잡힌다. 모든 시작 위치를 따로 탐색하고 패턴마다 최대 길이가 있어 O(n·L)이다. 구분자는 공백류 한 덩어리를 한 단위로 보고, 나머지 구분자 연속은 최대 32자다.
- **되돌림 없음**: 가림은 일방향이다. 원값으로 되돌리는 매핑은 없고 응답에서 복원하지도 않는다. 보고서(`redactionReport`)에는 **종류별 개수만** 남고 값은 없다.
- **울타리 블록**(`buildUntrustedBlock`): `<untrusted_document id="…">` 안에 글을 넣고 내용의 모든 `<`를 `&lt;`로 바꾼다. 따라서 글이 블록을 닫거나 새 블록을 열 수 없다. id는 `[A-Za-z0-9._:-]` 1–128자만 허용하고 어기면 예외다. 노트 블록은 더 강한 이스케이프를 쓴다(§7.8).
- **이식 시 주의**: 경계 판정(숫자 인접, 단어 경계)은 원문 문자로 한다. 위첨자·원문자 각주 표시가 숫자를 끊는 동작, 붙어 있는 토큰을 인접 패스로 찾는 동작은 고정 시험이 지키는 정밀도 규칙이다.

### 7.7 동의와 예산 게이트 (`policy-llm.ts`, `budget.ts`, `spend-ledger.ts`, `services/api/src/adapters/pg-spend-ledger.ts`)

**동의(소유자 설정 `user.settings.llm`)**
- **기록**: `updateMySettings`(`PATCH /me/settings`)의 `llm.consent.granted`를 받으면 서버가 {`granted`, `at` = 서버 시계, `provider` = 현재 `LLM_PROVIDER`}를 저장한다. `llm` 객체는 기존 값과 JSONB 병합된다. 사용자 DTO의 `llmProvider`로 클라이언트는 동의 대화가 필요한지(`deepseek`일 때만) 안다. `user.llm_consent` 열은 쓰이지 않는다.
- **판정**(`PolicyLlm`): `granted === true`이고 기록의 `provider`가 지금 공급자 id와 같아야 한다. 아니면 `LlmUnavailable`(재시도 불가). 그래서 공급자를 바꾸면 다시 동의해야 한다. 인테이크는 이를 수동 모드로, 읽기는 503 `llm_unavailable`로 바꾼다. `fake` 공급자에서는 동의를 보지 않는다.

**소유자 예산 + 지출 원장(`deepseek`에서 실제로 막는 장치)**
- **한도 결정**: 저장된 `llm.budget`이 없으면 설정 기본값(일 0.20, 월 5.00 USD)을 쓴다. 기본값이 유한·양수가 아니면 `invalid_limit`. 저장값 중 하나라도 0이면 AI를 끈 것이다(`limit_reached`, 네트워크 없음). 음수·비유한 값이나 형태가 망가진 저장값(`'invalid'`)은 실패로 닫히고 기본값으로 바꾸지 않는다. PATCH에서 한쪽만 보내면 다른 쪽은 기존 값, 없으면 설정 기본값으로 채운다.
- **예약 상한**(시도 = `complete` 1회마다): 입력 토큰 상한 = system 바이트 + user 바이트 + 대체 지시문 바이트 + 16×2 + 64(1 토큰 ≥ 1 바이트라서 상한이다). 금액 = (입력 상한 × 입력 단가 + 출력 상한 × 출력 단가) / 1e6을 마이크로달러 단위로 올린 값. 캐시 할인은 넣지 않는다.
- **창**: 일·월은 **UTC** 경계(그날 00:00Z, 그달 1일 00:00Z)다. 소유자 시간대가 아니다.
- **순서**: 소유자 확인 → 동의 → 이미 취소됐으면 중단 → 한도 → 예약(`reserve`) → `onCharge(예약액)` → 예약 중 취소됐으면 0으로 정산하고 `aborted` → 내부 호출 → 정산.
  - 내부 호출이 던지면(시간 초과, 취소, 전송 실패 포함) **예약액으로** 정산한다(`reserved_fallback`). 공급자가 이미 과금했을 수 있어서다.
  - 비용이 없거나 잘못됐으면 예약액으로 정산한 뒤 `BudgetExceeded('unpriced_usage')`.
  - 정상이면 실제 비용으로 정산한다(`actual`). 정산 쓰기는 최대 2회 재시도(50 ms, 100 ms)하고, 그래도 실패하면 결과는 그대로 돌려주고 행은 예약 상태로 둔다(뒤에 회수).
  - 정산 뒤 합계가 한도를 넘으면 응답을 버리고 `BudgetExceeded('limit_reached')`를 던진다(비용은 남는다).
- **PG 원장**(`createPgSpendLedger`, 테이블 `llm_spend` → §4):
  - 소유자별 트랜잭션 advisory 잠금(소유자 id 해시) 안에서 처리한다. 예약은 먼저 **낡은 예약 회수**를 한다: 생성 후 `staleAfterMs`가 지난 `reserved` 행을 예약액으로 `settled`/`recovered` 처리하고 연결된 run 비용을 다시 맞춘다. 그다음 합계(정산 행은 실제액, 열린 행은 예약액, `released` 제외)와 이번 예약을 더해 일·월 한도를 넘으면 거절하고, 아니면 `reserved` 행을 넣는다. 거절은 트랜잭션 커밋 **뒤에** 던져서 회수 결과가 되돌려지지 않게 한다.
  - `released` 상태는 정의만 있고 쓰는 코드가 없다. 예약은 결코 풀지 않는다.
  - 정산은 `reserved` 행만 바꾸고 `settled_at`에 **예약 시각**을 적는다. 연결된 `agent_run`의 비용·토큰을 원장 합계로 다시 쓰고, 새 합계를 돌려준다.
  - 회수 임계값 = 시도 시간 × (재시도 2 + 1) × 2사슬 + 60 s. 서버는 가장 긴 프롬프트 시간(분해 120 s)을 넣으므로 기본 780 s다.
- **원장이 정본**: `agent_run`의 비용·토큰은 연결된 원장 행 합계에서 온다(`syncRunUsageFromLedger`, 같은 잠금). 호출자가 기다리기를 그만둔 뒤 늦게 정산돼도 두 값이 결국 같아진다. 연결 행이 없는 run(fake)은 호출자가 준 값을 쓴다.

**프로세스 전역 가드(`BudgetGuard`)**
- `runStructured`가 시도 전에 `assertCanSpend(0)`, 성공 후 `record`를 부른다. 메모리 안에만 있고 **소유자를 구분하지 않으며**, UTC 날짜/달 키로 넘긴다. 일·월 한도가 모두 유한 양수여야 하고, 이미 한도에 닿았으면 막는다. 가격 없는 사용량이 허용 목록 밖의 모델에서 오면 영구적으로 소진 상태가 된다(새 가드를 만들어야 풀린다).
- 조립: `deepseek`에서는 한도를 `Number.MAX_SAFE_INTEGER`로 둬서 사실상 끈다(소유자가 올린 예산을 다시 깎지 않으려는 것). `fake`에서는 설정 기본값으로 두고 `fake-llm` 모델만 가격 없이 허용한다.
- **인메모리 원장**(`InMemorySpendLedger`)은 같은 계약의 시험용 구현이다.

### 7.8 노트 근거 (`packages/llm/src/note-context.ts`, `grounded-output.ts`)

- **책임**: 세션 목표에 연결된 노트를 가리고 다듬고 순위를 매겨 울타리 블록으로 만든다. 모델이 낸 근거 참조를 실제로 보낸 것과 대조한다. 노트 저장 자체는 §8.
- **문서 공급**(`NoteContextSource.linkedForContext`, PG 구현은 노트 저장소): 같은 소유자, 삭제되지 않음, `llm_allowed = true`, 세션의 `goal`에 링크된 문서. `updated_at` 최신순으로 최대 10개.
- **`buildNoteContext` 파이프라인**(결정적, I/O 없음):
  1. 자격 재확인(중복 id 제거). 제외 사유: `other_owner`, `deleted`, `not_llm_allowed`, `document_limit`(10개 초과), 그리고 고른 섹션이 하나도 없으면 `no_selected_section`.
  2. 제목·본문 **전체**를 가린다(각 1 MiB 상한). 문단 경계에 걸친 값도 같은 방식으로 잡기 위해서다.
  3. HTML 주석을 뺀다(닫히지 않은 주석은 문서 끝까지). 렌더링에서 보이지 않는 글은 보내지 않는다.
  4. 섹션 나누기: 빈 줄로 문단을 나누되 펜스 코드 블록은 통째로 둔다. ATX 제목이 뒤 문단의 제목이 되고, 문단 없는 제목도 한 섹션이다.
  5. 다듬기: 줄바꿈 정규화, 기본 무시 문자(폭 없는 문자, 양방향 제어, 태그 문자) 제거, 제어 문자는 공백으로. 그다음 2차 가림.
  6. 점수 = 2 × (섹션 용어 ∩ 질의 용어) + (제목 용어 ∩ 질의 용어). 질의는 인테이크 제목·설명·결과물·진행(문자열)·선행조건을 합친 글이고, **순위에만 쓰고 보내지 않는다**. 용어는 NFKC 소문자 글자/숫자 토큰(2자 미만은 한자만 남김), 영어 불용어 제외, 한글은 2글자 조각을 더하고, 최대 4,000개.
  7. 점수 0인 섹션은 문서의 첫 섹션일 때만 후보가 된다. 내용 = "title: <제목>", 구분선, 섹션 글. 1,536 바이트에서 코드 포인트 경계로 자르고 `[truncated]` 표시를 붙인다.
  8. 점수 내림차순 → 문서 순서 → 섹션 번호로 정렬한 뒤 탐욕 선택한다. 총 6,144 바이트, 최대 12섹션이고, 넘치는 섹션은 건너뛰고 계속한다. 고른 것은 문서/섹션 순서로 되돌린다.
  9. `sectionHash` = sha256("문서 id" + 줄바꿈 + 내용)의 앞 16 hex. 블록은 `<untrusted_document id section hash>`. 내용은 `&`, `<`, `>`와 그 전각·소형 닮은꼴까지 이스케이프하고, 울타리 이름 자체("untrusted document"의 변형)는 `quoted-fence-text`로 바꾼다. 속성값은 안전 문자 집합만 허용한다.
- **결과**: `blocks`, `sections`(docId, 번호, 해시, 바이트, 점수), 문서별 사용(`docId`, `version`, 원본 본문 sha256 `bodyHash`, `updatedAt`, `sectionHashes`, `sentBytes`), `excluded`, 종류별 `redactionReport`, `totalBytes`, 빌더 버전 `note-context@1`. 고른 섹션이 0이면 인테이크는 근거 없는 `decomposition@v3`을 쓴다.
- **근거 출력 정리**(`sanitizeGroundedDecomposition`, 스키마 검증 뒤·결정적 규칙 앞):
  - `evidence`의 (docId, sectionHash)가 보낸 집합에 없으면 그 항목을 지우고 `unknown_document`/`unknown_section`으로 보고한다.
  - `stepKeys` 중 초안에 없는 키를 지우고 `unknown_step`으로 보고한다.
  - 모든 자유 글에서 링크(http/https/ftp/file/data/javascript/vbscript/mailto/ws/wss 스킴, `www.`)를 `[link removed]`로 바꾼 뒤 스키마 길이로 다시 자른다(제목 120, 결과물·완료 기준 300, 가정 200, 질문 300, 진술 200; UTF-16 단위, 서로게이트 쌍은 쪼개지 않음).
- **기록**: 보낸 것이 확인되면(`onDispatch`가 한 번이라도 불림) 성공·실패와 상관없이 `note_ai_usage`에 문서별 사용을 남긴다. 지운 참조가 있으면 `audit_event`(`hallucinated_ref`, 사유별 개수만)를 남긴다. 초안 이슈에는 `hallucinated_ref`와 `untrusted_link_removed`(개수)가 붙는다.

### 7.9 인테이크 도메인 (`packages/domain/src/intake/*`)

**상태 기계 `state-machine.ts`**: 순수 전이표(`transition(state, event)` → 다음 상태 + 효과 목록). 불법 전이는 `IntakeTransitionError`(`illegal_transition`)다.
- 상태: `created`, `type_detection`, `clarification`, `needs_input`, `decomposition`, `feasibility_check`, `plan_proposals`, `awaiting_approval`, `scheduled`, `cancelled`, `failed`. 종료 상태는 `cancelled`와 `failed`.
- 서버가 실제로 저장하는 경로: `type_detection` → `clarification` ⇄ `needs_input` → `decomposition` → `feasibility_check`, 그리고 종료 전 아무 상태에서 `cancelled`. `created`는 저장되지 않는다(생성 즉시 `type_detection`). `plan_proposals`, `awaiting_approval`, `scheduled`, `failed`는 전이표에만 있고 지금 코드는 쓰지 않는다. 계획 제안·승인은 §5/§6의 다른 흐름이다.
- `type_detected` 가드: `new`이거나 필수 누락이 있으면 `clarification`. `similar`이고 사용자가 확인하면 `decomposition`, 부정하면 `clarification`.

**질문 플래너 `questions.ts`**(결정적):
- 필수 필드 `deliverable`, `dueAt`, `estimatedScope`, `currentProgress`, `availabilityConfirmed`. 선택 필드 `prerequisites`, `priority`, `maxFocusMinutes`, `reviewNeeded`.
- 이미 알려진 값(입력, 이전 답)과 이미 물은 필드는 다시 묻지 않는다. 라운드당 최대 5개, 최대 2라운드, 필수 먼저.
- `skip`/`idk`와 묻고도 답 없는 필드는 보수적 기본값의 가정이 된다(예: 마감 없음, 진행 0%, P90 사용, 집중 60분, 우선순위 3, 검토 필요). 나중에 받은 진짜 답이 가정을 대체한다.
- 질문 문구(`QUESTION_PROMPTS`)와 기본값 문구는 영어 고정이다.

**분해 검증 `decomposition.ts`**:
- 단계 3–12개(스키마는 1개부터 허용하지만 도메인이 3개를 요구한다), 키 중복 금지, P50 ≤ 240분(넘으면 `step_too_large` + 분할 요청), P90 ≥ P50, `review` 또는 `buffer` 단계 1개 이상, 의존 비순환.
- 모르는 `dependsOn`은 지우고 `hallucinated_ref`로 보고한다. 이 항목만 차단 이슈가 아니다.

### 7.10 인테이크 서비스 (`services/api/src/application/intake/intake-service.ts` 외)

- **책임**: 계획 세우기 대화의 유스케이스. 세션 생성 → 유형 감지/확인 → 질문·답 → 분해 초안 → 편집 → 승인(작업 생성). 그리고 일시정지·재개·취소·수동 전환.
- **데이터**(→ §4): `intake_session`(상태, 입력, 감지 결과, 템플릿, 라운드, `manual`, `error`, 버전), `intake_answer`, `goal`, `agent_run`, `agent_proposal`(초안; 종류 키 `intake.decomposition:<세션 id>`, 최신 행이 현재 초안), `intake_approval`, `intake_approval_step`, `task_template`, `task_type_fingerprint`, `estimate`, `outbox_event`, `note_ai_usage`, `audit_event`.
- **소유자 격리**: 모든 조회·갱신이 `owner_id`로 걸러진다. 다른 소유자의 세션·템플릿·목표는 404 또는 422다.
- **동시성**: 세션 갱신은 버전 CAS다. 같은 트랜잭션에서 세션 잠금 키에 `pg_try_advisory_xact_lock`을 시도하고, 승인이 잡고 있으면 409 `approval_in_progress`(§7.12).

**연산**(HTTP 경로·헤더 → §2/§3; 쓰기는 모두 `Idempotency-Key`, 생성 외에는 `If-Match`):

| 연산 | 허용 상태 | 동작 |
|---|---|---|
| `createIntakeSession` | — | `goalId`가 있으면 소유 확인(없으면 422), 없으면 인테이크 제목으로 목표를 만든다. 세션을 `type_detection`·버전 1로 저장한 뒤 결정적 감지를 한다(템플릿 최대 100개). LLM 감지는 **이유만 덧붙인다**(각 200자로 자르고 합쳐서 10개까지). 분류는 바꾸지 않는다. `new`면 `clarification`으로, `similar`면 `type_detection`에 머물러 확인을 기다린다. LLM 실패·동의 없음·예산 초과는 오류가 아니다: `manual = true`, `error` = {`llm_unavailable` 또는 `budget_exceeded`}로 201을 돌려준다 |
| `getIntakeSession` | 모두 | DTO. `clarification`이면 이번 라운드 질문(≤5)과 가정, 답 목록, 초안 상태라면 초안을 싣는다. 고아 AI 실행이면 그 자리에서 `ai_interrupted`로 표시한다(§7.11) |
| `answerIntakeQuestions` | `clarification` | 답마다 필드 스키마로 검증(`dueAt`은 Instant 검사). 병합한 입력 전체를 재검증한다(모르는 키·잘못된 값은 422). 필수 누락이 없거나 2라운드가 다 찼으면 `decomposition`으로 가서 **같은 요청 안에서** 초안을 만든다. 아니면 라운드를 올린다(최대 2). 답 저장과 상태 변경은 한 트랜잭션이다 |
| `confirmIntakeType` | `type_detection` | `similar: true` + `templateId`: 템플릿이 없으면 404. 필수 누락이 없으면 `decomposition` + 초안, 있으면 `clarification`. `similar: false`: 제안됐던 템플릿의 `false_positive_count`를 +1 하고 `new`(이유 `user_rejected_similarity`)로 `clarification` |
| `getIntakeDraft` / `updateIntakeDraft` | 편집은 `decomposition`만 | 단계·가정·남은 질문을 바꾼다. 도메인 검증의 차단 이슈는 422. 바뀐 단계에 맞춰 근거의 `stepKeys`를 걸러 낸다. 추정이 바뀐 단계 키를 누적(`editedEstimateKeys`)한다. 초안 갱신과 세션 버전 증가는 한 트랜잭션이다 |
| `approveIntakeDraft` | `decomposition` | §7.12 |
| `pauseIntakeSession` | `clarification` | → `needs_input` |
| `resumeIntakeSession` | `needs_input` 또는 중단된 분해 | `needs_input` → `clarification`. 또는 `decomposition`·비수동·`error=ai_interrupted`·초안 없음·실행 중 아님이면 오류를 지우고 분해를 **다시 실행**한다(새 과금) |
| `cancelIntakeSession` | 종료 상태 외 모두 | 진행 중인 AI 실행을 끊고 → `cancelled`. 승인 뒤(`feasibility_check`)에도 허용되며, 만든 작업은 남는다 |
| `enterManualIntakeMode` | 종료 상태 외 | 진행 중 실행을 끊고 정산될 때까지 최대 5 s 기다린다. `manual = true`로 하고, 실제로 끊었으면 `error = ai_cancelled`, 아니면 오류를 지운다. `type_detection`이면 `new`(이유 `manual_mode`)로 `clarification`. `decomposition`이고 초안이 없으면 수동 초안을 만든다 |
| `listTaskTemplates` / `getTaskTemplate` | — | 소유자의 삭제되지 않은 템플릿. 이름 부분 일치 검색, 이름·id 순, 오프셋 커서(base64url), 기본 20·최대 100 |

**초안 만들기(`#generateDraft`)**:
- `manual`이거나 공급자가 없으면 수동 초안을 저장한다. 그 밖에는 템플릿과 노트 근거를 모아 `decomposition@v3/v4`를 부른다. `agent_run`은 호출 전에 `pending`으로 만든다.
- 성공: run을 확정하고, 근거 정리(§7.8)와 도메인 검증을 거쳐 `agent_proposal`(`decision = pending`, `schema_ok`, `policy_ok` = 분할 요청 없음, `constraint_ok` = 이슈 없음, 이슈·환각 참조 목록)을 쓴다. **검증 이슈가 있어도 초안은 저장한다.** 사용자가 고치기 전에는 승인 단계에서 422로 막힌다. 성공 경로는 세션 버전을 올리지 않는다.
- 실패(스키마·연결·시간 초과):
  - 사용자 취소면 세션을 그대로 돌려준다(뒤처리는 `:manual`).
  - 종료 신호면 `error = ai_interrupted`.
  - 그 밖에는 수동 초안을 저장하고 `manual = true`. 이때 `session.error`는 **설정하지 않는다**.
  - 예산 초과는 수동 초안을 저장한 **뒤** 503 `budget_exceeded`를 던진다(세션은 이미 바뀌어 있다).

**결정적 유형 감지(`detection.ts`, 설정 `config.ts` = `intake-agent-config@1`)**:
- 점수 = 0.35×(제목 토큰 ∩ 템플릿 이름 토큰의 Jaccard) + 0.25×1(같은 소유자라 항상 1) + 0.30×(제목 ∩ 템플릿 전체 글의 Jaccard) + 0.10×(시스템 템플릿 1, 그 밖 0.5) − 0.15×min(오탐 수, 3)/3. 결과는 0..1로 자른다.
- 최고점 ≥ 0.5면 `similar`(0.5–0.75는 이유 `weak_similarity`), 아니면 `new`(신뢰도 = 1 − 최고점). 이유에는 설정 버전, 두 Jaccard, 벌점, 템플릿 이름이 들어간다.

**수동 초안(`manual-draft.ts`)**: 고정 3단계 개요다.
- s1 준비 30/60분.
- s2 작업: 제목은 사용자 제목, 결과물은 사용자 결과물(없으면 제목). 추정은 범위별 small 90/150, medium(기본) 180/300, large 240/480분. small이 아니면 분할 가능.
- s3 검토 30/60분.
- 의존은 s1 → s2 → s3. 고정 문구는 출력 언어가 `ko*`면 한국어, 아니면 영어. 가정은 "필드=기본값" 문자열이다.

**출력 언어(`output-language.ts`)**: 소유자 `locale`(자유 문자열)을 ICU로 정규화해 `언어[-문자][-지역]`만 남긴다(확장·사설 태그 제거, `und`/`zxx`/`mul`/`mis`나 모르는 언어 거부). 실패하면 `ko-KR`이다. 인테이크 글이나 노트에서 언어를 가져오지 않는다.

**LLM 입력 구성**:
- 구조화 `task`에는 자유 글이 아닌 필드만 둔다: `dueAt`, `estimatedScope`, `availabilityConfirmed`, `priority`, `maxFocusMinutes`, `reviewNeeded`, 그리고 문자열·배열이 아닌 `prerequisites`. 그 안의 문자열도 가린다.
- 제목·설명·결과물·진행(문자열)·선행조건(문자열 또는 항목별)은 가린 뒤 울타리 블록으로 넣는다(id `intake-title`, `intake-description`, `intake-deliverable`, `intake-current-progress`, `intake-prerequisites[-i]`).
- 템플릿의 이름·단계 제목·결과물·완료 기준도 블록으로 넣고, 구조 부분에는 id·출처·신뢰도·통계·단계 키/종류만 둔다.
- 숫자형 `currentProgress`는 어디에도 실리지 않는다.

**실패 표**:

| 상황 | 코드 | HTTP |
|---|---|---|
| 상태가 맞지 않음 | `illegal_transition` | 409 |
| 버전 불일치 | `version_conflict` | 412 |
| 세션·템플릿·초안 없음 | `not_found` | 404 |
| 잘못된 답·목표·초안 편집, 차단 이슈 있는 승인 | `validation_failed` | 422 |
| 승인 진행 중(잠금 보유, 세션 변경 시도) | `approval_in_progress` | 409(승계 대기는 `Retry-After`, 멱등 저장 안 함) |
| 분해 중 예산 초과 | `budget_exceeded` | 503 |
| 승인 중 공급자 실패·잠금 연결 상실 | `provider_unavailable` | 503 |

`session.error.code` 값: `llm_unavailable`, `budget_exceeded`(감지 단계), `ai_interrupted`, `ai_cancelled`.

### 7.11 AI 실행의 수명 (`application/intake/ai-runs.ts`, `adapters/pg-agent-run-repository.ts`)

- **실행 기록(`agent_run`)**: 호출 전에 `pending`(모델 `unknown`, 사용량 0, 가림 보고서)으로 넣고, 끝나면 `completeRun`이 **아직 `pending`인 행만** `succeeded` / `failed` / `budget_exceeded` / `cancelled`로 확정한다. 확정은 소유자 지출 잠금 안에서 하며 원장 합계로 비용을 맞춘다. 실패 run은 모델 `unknown`, 지연 0으로 남는다.
- **진행 중 레지스트리(`IntakeAiRunRegistry`)**: 프로세스 안 맵(소유자:세션 → 실행 집합)이다. 서버가 단일 프로세스라는 전제다. 실행의 signal은 명시적 취소 컨트롤러와 앱 종료 신호를 합친 것이다. `abortCause`는 `user_cancelled` 또는 `shutdown`. `cancel`은 모든 실행을 끊고 최대 5 s 동안 각 실행이 결과를 기록하기를 기다린다(`none`/`completed`/`cancelled`/`timeout`).
- **취소 규칙**: 인테이크 AI 요청은 **클라이언트 연결이 끊겨도 계속된다**(새로고침이 두 번째 과금을 만들지 않게). 취소는 `:manual`/`:cancel`과 정상 종료뿐이다. 종료할 때는 12 s 배수(drain) 뒤 앱 신호가 호출을 끊는다. 정책은 예약액으로 정산하고, run은 `cancelled`, 세션은 `ai_interrupted`가 된다.
- **한도**: 한 호출 = 2 × 시도 시간 + 10 s(분해 250 s, 감지 70 s). 인테이크 AI 요청 한도 = 둘 중 큰 값 + 20 s = **270 s**(`intakeAiRequestBoundMs`).
- **고아 정리**: 시작 시 백그라운드로 두 가지를 한다(DB가 없어도 부팅을 막지 않는다). 270 s보다 오래된 `pending` run을 DB 시계 기준으로 `cancelled`로 바꾼다. "AI 결과를 기다리는 모양"인 세션을 `ai_interrupted`로 표시하는데, 그 모양은 오류 없음·비수동·`decomposition`·초안 없음, 또는 `type_detection`·감지 결과 없음이고 `updated_at`이 270 s 이전이다. 감지 단계 세션은 `manual = true`로도 바꾼다. `get`도 같은 판정을 즉석에서 한다(이 프로세스에 실행이 없고 270 s 지남).

### 7.12 승인: 무엇을 어떤 순서로 쓰는가 (`approveDraft`, `pg-intake-approval-repository.ts`, `pg-intake-approval-lock.ts`, `intake-session-advisory.ts`)

- **잠금**:
  - 세션 잠금 키는 `ohmydate.intake.approve:<세션 id>`이고, `hashtextextended(키, 0)`으로 숫자 키를 만든다.
  - 승인은 **전용 PG 연결**에서 세션 수준 `pg_try_advisory_lock`을 잡는다(keepalive, 질의 시간 5 s). 연결이 죽으면 잠금이 저절로 풀리고, 시간 기반 인계는 없다. 연결 오류나 종료는 signal을 끊고, 이후 모든 공급자 호출·원장 쓰기 전 확인에서 `IntakeApprovalOwnershipLostError`(503 `provider_unavailable`)가 된다.
  - 잠금을 못 잡으면 409 `approval_in_progress`.
  - `DATABASE_URL`이 없으면 프로세스 안 집합 잠금(`InProcessIntakeApprovalLock`)을 쓴다.
- **원장 시작(`begin`, 한 트랜잭션)**:
  - 이미 `completed`면 재생이다. 단계별 작업을 다시 읽어 `{session, tasks}`를 돌려준다.
  - 다른 보유자 토큰이 `in_progress`이고 마지막 공급자 호출 시작이 `PROVIDER_MAX_CALL_MS`(기본 40 s) 안이면 `in_progress`를 돌려준다. 서비스는 이것을 남은 초를 담은 `Retry-After`와 함께 409로 낸다. 일시적 경합이라 멱등 예약을 풀어 같은 키로 다시 시도할 수 있다.
  - 그다음 버전·상태를 확인하고 `intake_approval`을 `in_progress`로 만들거나 갱신한다(새 보유자 토큰, 60 s 리스 값을 기록하지만 인계에 쓰지 않는다). 초안 버전이 바뀌었으면 단계 행을 지운다.
  - 없는 단계 행을 `pending`과 미리 만든 `planned_task_id`(UUIDv7)로 넣는다. **저장된 `planned_task_id`가 재시도에서 정본이다.**
- **단계 처리**(위상 정렬 순서. 매번 의존이 다 준비된 첫 단계를 고르므로 결과가 안정적이다):
  - 이미 `created`인 단계: 작업이 있으면 재사용한다. 사라졌으면 `unknown` + `skipped:vanished`로 표시하고 영구히 건너뛴다(추정도 쓰지 않는다).
  - 의존 단계 중 작업이 없는 것이 있으면 `unknown` + `missing:<키들>`, 원장 `failed`, 422.
  - 그 밖에는 공급자 호출 전마다 보유 확인과 `touch`(`last_call_started_at`)를 한다. `planned_task_id`로 작업이 이미 있으면 빠진 의존 관계를 고친 뒤 `created`로 표시한다. 없으면 먼저 `unknown`으로 표시하고 작업을 만든 다음 `created`(작업 id, `satisfied`)로 표시한다.
  - 작업 생성은 멱등 키 `intake-approval:<세션 id>:<단계 키>`와 `plannedId`로 부른다.
- **만드는 작업의 내용**(§3/§4의 작업 생성 경로):
  - 제목 = 단계 제목.
  - 설명 = 영어 고정 틀(목표 제목, 결과물, 완료 기준)을 2,000자로 자른 것.
  - 우선순위 = 입력값(없으면 3). 분할 가능 여부. 의존 = 앞 단계들의 작업 id.
  - 마감 = 인테이크 `dueAt`(모든 작업이 같은 마감).
  - `maxFocusMinutes`가 있으면 세션 창 {최소 min(15, 집중), 최대 집중}.
- **보유 펜스**: `markStep`/`touch`/`fail`/`complete`의 갱신 조건에 `state = in_progress`와 보유자 토큰이 들어간다. 갱신된 행이 0이면 보유 상실이다.
- **실패**: 검증 실패면 원장 `failed` + 422. 그 밖의 실패면 첫 미생성 단계를 `unknown`, 원장 `failed`, 503 `provider_unavailable`(재시도 가능). 보유 상실 뒤에는 원장에 아무것도 쓰지 않는다.
- **완료(`complete`, 한 트랜잭션)**:
  1. 원장 보유 확인.
  2. 세션을 `feasibility_check`로(버전 CAS).
  3. 계획 쪽 작업 식별 행.
  4. 작업마다 현재 추정 행 1개(`estimate`, `is_current`). 방법: 사용자가 추정을 편집한 단계는 `personal`(신뢰도 0.5). 수동·공급자 없음·템플릿 확인 세션은 `template`(0.6). 그 밖은 `llm`(LLM 값 ×1.3, 신뢰도 ≤ 0.3). 모두 5분 격자에 맞춘다(→ §5).
  5. 원장 `completed`.
  6. 최신 초안 제안의 `decision = approved`.
  7. 아웃박스 `intake.draft_approved`{세션 id, 버전}.
  - 다른 소유자와 id가 충돌해 외래 키 위반(23503)이 나면 원장 `failed` + 409 `illegal_transition`.
- **목표와 작업의 연결**: 작업 행에는 목표 id를 쓰지 않는다. 계획 쪽은 `intake_session.goal_id` + `intake_approval_step.task_id`로 목표별 작업을 읽는다(§5/§6).

### 7.13 인테이크 저장 어댑터 요점

- `pg-intake-session-repository.ts`: 세션 CRUD(버전 CAS + 세션 잠금 확인), 답 추가와 갱신을 한 트랜잭션으로, 초안 편집과 세션 버전을 한 트랜잭션으로(`FOR UPDATE`), 목표 생성·존재 확인, 고아 세션 표시. 답은 `question_key`, `question_text`(영어 질문 문구, 300자), `answer`{`action`, `value`}, `skipped`로 저장한다.
- `pg-agent-run-repository.ts`: `agent_run` 기록·확정·고아 취소, `agent_proposal` 저장·최신 조회(생성 시각·id 내림차순). 초안 페이로드는 {`draft`, `issues`, `hallucinatedRefs`, 편집 후 `editedEstimateKeys`}.
- `pg-task-template-repository.ts`: 읽기 전용이다. 저장된 JSON을 DTO 형태로 방어적으로 바꾼다(모르는 종류는 `work`, 빠진 추정은 5분). 오탐 수는 `task_type_fingerprint`에서 읽고 올린다. **서버에는 템플릿이나 지문 행을 만드는 코드가 없다**: 행은 밖에서 들어와야 하고, 지문 행이 없으면 오탐 증가는 아무것도 바꾸지 않는다.

### 7.14 말로 적기: 약속·할 일 읽기 (`application/nl-read/note-draft-reader.ts`, `commitment-parse/…`, `task-parse/…`, `packages/llm/src/commitment-parse.ts`, `task-parse.ts`)

- **책임**: 최대 500자 메모를 최대 10개의 **초안**으로 읽는다. 아무것도 저장하지 않는다(`agent_run` 한 행만 예외). 클라이언트가 초안마다 `POST /commitments` 또는 `POST /tasks`로 직접 만든다.
- **공통 수명(`NoteDraftReader`)**:
  1. 글을 다듬고(공백뿐이면 422) 시간대를 정한다. 약속은 요청의 `timeZone`, 없으면 가용 시간 설정의 시간대. 할 일은 요청 값, 없으면 사용자 `timeZone`, 그것도 없으면 가용 시간대.
  2. 주입된 시계로 현지 `now`(날짜, 요일 코드, HH:mm)와 `calendar`(오늘부터 21일, 월요일 시작 주 번호 0/1/2)를 계산한다. 모델에게 날짜 산수를 시키지 않는다.
  3. 공급자가 없으면 run 없이 503.
  4. 입력을 만든다(`buildNoteReadInput`): 메모를 가리고 블록 하나(`commitment-text`/`task-text`)에 넣는다. 나머지는 계산한 값과 정규화된 출력 언어다.
  5. run을 `pending`으로 만든다(`sessionKey` = run id).
  6. `runStructured`를 부른다. 전체 50 s, 요청 signal을 전달한다.
  7. 결과를 확정하고 순수 변환으로 넘긴다.
- **취소**: 이 읽기는 **클라이언트 연결이 끊기면 취소된다**(응답 전송 전 연결 종료 또는 종료 신호). 다시 하기 싸고 결과를 기다리는 사람이 없어서다.
- **실패**: 취소, 시간 초과, 연결·동의·스키마 실패는 503 `llm_unavailable`, 예산은 503 `budget_exceeded`(`DailyProblemError`). 503은 멱등 저장되지 않아 같은 키로 다시 시도할 수 있다. 200은 저장되어 재생 때 LLM을 다시 부르지 않는다.
- **시각 변환(공통)**: 현지 날짜+시각 → 순간은 Temporal로, `compatible` 모호성 해소(DST 틈은 앞으로, 겹침은 이른 쪽)를 쓴다. `Date` 산수는 쓰지 않는다. 날짜는 실제 달력 날짜여야 하고(2월 30일 거부), 시각은 00:00–23:59다.
- **약속 변환(`draftsFromOutput`)**:
  - 제목은 1–200자여야 한다.
  - `weeklyDays`가 있으면 날짜를 첫 해당 요일로 옮기고(최대 7일) `FREQ=WEEKLY;BYDAY=…`를 만든다(요일은 월→일 순, `untilDate`가 있으면 `;UNTIL=YYYYMMDD`). 끝 날짜가 시작보다 앞이면 버린다. 노트 `repeats_weekly`.
  - 날짜가 어제보다 앞이거나 2년 뒤(현지 벽시계 기준)보다 뒤면 버린다.
  - 시작 시각이 없으면 날짜만 있는 초안이 된다(사람이 시각을 채운다).
  - 끝 시각이 없으면 시작+60분이고 `duration_defaulted`. `endDate`로 자정을 넘을 수 있다. 끝 ≤ 시작이거나 시작이 지금−24 h보다 앞, 지금+2년보다 뒤면 버린다. 생성 경로와 같은 경계 검사(`validateCommitment`)에 걸려도 버린다.
  - `date_assumed`, `meridiem_assumed`(시작 시각이 있을 때만)를 붙인다.
  - 버린 항목은 "제목 (날짜 시각)"으로 `leftover`에 이어 붙인다(구분자 " / ", 최대 3,000자, 넘으면 "…").
  - 초안 필드: `title`, `timeZone`, `date`, `rrule`?, `startAt`?, `endAt`?, `notes`. 노트 순서는 `duration_defaulted`, `repeats_weekly`, `date_assumed`, `meridiem_assumed`.
- **할 일 변환(`taskDraftsFromOutput`)**:
  - 할 일은 사라지지 않는다. 날짜가 없으면 마감 없는 초안이다.
  - **날짜만 있으면 그날 현지 23:59**(`due_time_defaulted`, 앱에 날짜만의 마감 규약이 없어서다).
  - 시각만 있고 날짜가 없거나, 날짜가 실제 날짜가 아니거나, 마감이 지금−24 h보다 앞이거나 2년 뒤보다 뒤면(날짜만이면 그 마지막 날까지 허용) 마감만 지우고 `due_dropped`.
  - `meridiem_assumed`는 `dueTime`이 있을 때만이다.
  - 제목이 200 코드 포인트를 넘으면 "…"로 자른다. 제목이 비면 그 항목은 빼고 날짜/시각만 `leftover`에 넣는다.
  - 노트 순서 고정: `due_time_defaulted`, `date_assumed`, `meridiem_assumed`, `due_dropped`.
- **이식 시 주의**: `meridiemWasGuessed`는 7–11시 맨 시를 오전으로 읽었을 때뿐이다. 서버는 이것을 노트로 알리기만 하고 시각을 바꾸지 않는다. 모델이 시간대 변환을 하지 않는다는 전제(현지 값만 받음)를 지켜야 한다.

### 7.15 오래 걸리는 요청 규칙과 클라이언트 대기

- 인테이크의 AI 요청(생성 → 감지, 답·유형 확인·`:resume` → 분해)은 **비동기 작업이 아니라 HTTP 요청 안에서** 끝까지 돈다(202 없음). 보통 분해는 30–45 s, 서버 한도는 270 s다.
- 서버 소켓 비활성 한도는 `HTTP_CONNECTION_TIMEOUT_MS` 기본 300 s다. 공급자가 `fake`가 아니고 이 값이 분해 시도 시간의 2배보다 작으면 부팅 때 경고한다. 요청 수신 한도(10 s)는 본문을 받는 데만 적용된다.
- 웹 클라이언트는 315 s까지 기다린다. 그 뒤에는 다시 보내지 않고 `getIntakeSession`을 3 s마다 조회한다. 같은 키 재전송이나 두 번째 과금은 없다.
- "AI 대기 중" 판정은 서버의 고아 판정과 같다: 오류 없음이고, `type_detection`·감지 결과 없음 또는 `decomposition`·비수동·초안 없음.
- 읽기 두 종류의 서버 한도는 50 s이고, 클라이언트는 65 s에 포기한다(저장된 것이 없으니 다시 읽으면 된다).

### 7.16 AI에 보내지 않는 것, 남기지 않는 것

**보내지 않는다**:
- `llm_allowed = false`, 삭제됨, 다른 소유자, 세션 목표에 링크되지 않은 노트.
- HTML 주석과 보이지 않는 문자.
- 예산(6,144 바이트, 12섹션)을 넘는 섹션.
- 순위용 질의 글 자체.
- 이메일·전화·주민번호·API 키 모양의 값(가린 표식만 간다).
- 숫자형 진행률.
- 가용 시간·약속·다른 작업 같은 일정 데이터 일체.
- 원래 로케일 문자열(정규화 태그만 간다).
- 소유자 id(OpenCode 호스트에서만 HMAC으로 섞인 헤더 값).
- API 키(인증 헤더에만 있다).

**로그·저장에 남기지 않는다**:
- 프롬프트, 메모·노트 본문, 제목, 모델 원출력, 공급자 오류 본문·헤더, API 키, 세션 비밀. 키 파일과 비밀 파일은 부팅 때 한 번 읽고 설정 객체에 두지 않는다.
- `agent_run`에는 목적·프롬프트 키·모델·공급자·토큰·비용·지연·상태와 **가림 종류별 개수**만 있다.
- `note_ai_usage`에는 id·버전·해시·바이트만, `audit_event`에는 사유별 개수만 있다.
- 운영 로그는 개수(고아 정리), 오류 이름, 잠금 상실 메시지, 경고 수치뿐이다.
- `FakeLlm`은 입력 해시만 기록한다(`recordInputs`는 시험 전용).
- 예외: 정리된 **초안**(사용자에게 보여 줄 제안)은 `agent_proposal.payload`에 저장된다.

### 7.17 시험용 대역 (`packages/llm/src/fake-llm.ts`, `services/api/src/adapters/fake-*`, `scripted-fake-llm.ts`)

- `FakeLlm`: 결정적 픽스처 대역이다. 키는 프롬프트 id + 입력의 정규 JSON에 대한 FNV-1a 64비트 해시이고, 프롬프트별 대체 응답을 둘 수 있다. 픽스처가 없으면 `LlmUnavailable`(재시도 가능이라 `runStructured`가 2번 더 시도한다). 모델 이름은 `fake-llm`이고 비용은 생략한다. 호출마다 `onDispatch`를 부른다. `LLM_PROVIDER=fake`의 기본 포트이므로 기본 설정의 서버는 늘 수동 모드다.
- `fake-llm-scenarios.ts`(`LLM_FAKE_SCENARIO=e2e-grounded`, 대상 `LLM_FAKE_SCENARIO_OWNERS`): **스키마 id로** 맞춘다. 감지는 `new`, 근거 분해는 입력에서 초안을 만들되 위조 참조와 심은 링크를 넣어 실제 정리기가 지우는지 본다. 읽기 두 종류는 아래의 결정적 판독기로 답한다. 그 밖은 기본 `FakeLlm`이다.
- `fake-commitment-parse.ts`, `fake-task-parse.ts`: 몇 가지 한국어 문형만 읽는 결정적 판독기다. 제품 파서가 아니다.
- `scripted-fake-llm.ts`(`LLM_FAKE_SCRIPTED_OWNERS` UUID 목록, `LLM_FAKE_LATENCY_MS`): 지정 소유자에게 취소 가능한 지연 뒤 고정 유효 출력을 준다. 웹의 대기·취소·새로고침 재개 E2E용이다.
- 이 손잡이들은 `fake` 공급자에서만 허용되고 `NODE_ENV=production`이면 부팅을 거부한다(`assertFakeKnobsAllowed`).
- `contract-eval.ts` / `injection-eval.ts`: 조정자만 쓰는 실제 공급자 점검 스크립트(`scripts/eval/contract-live.mts`, `injection-live.mts`)의 판정 핵심이다. 계약 적합률과 "지시 수행 0"을 메타데이터로만 보고하며, 종료 코드는 통과 0, 실패 1, 판정 불가 3이다.

### 7.18 설정

| 환경 변수 | 기본값 | 뜻 |
|---|---|---|
| `LLM_PROVIDER` | `fake` | `fake` 또는 `deepseek`. 그 밖의 값은 부팅 실패 |
| `LLM_BASE_URL` | OpenCode Go 게이트웨이(`…/inference/go/openai/v1`) | OpenAI 호환 기본 URL |
| `LLM_MODEL` / `LLM_REASONING_EFFORT` | `deepseek-v4.1-flash` / `medium` | 요청 본문 값 |
| `LLM_API_KEY_FILE` | 없음 | `deepseek`이면 필수. 절대 경로, 그룹·기타 권한 없음(0600), 비어 있지 않아야 함 |
| `LLM_SESSION_HEADER` | `auto` | `auto`/`off` |
| `LLM_SESSION_SECRET_FILE` | 없음 | `deepseek` + `auto`면 필수(키 파일과 같은 규칙) |
| `LLM_MAX_OUTPUT_TOKENS` | 2000 | 기본 `max_tokens` 겸 예약 상한 |
| `LLM_DECOMPOSITION_MAX_OUTPUT_TOKENS` | 8000(≤ 32,768) | 분해 출력 상한 |
| `LLM_DECOMPOSITION_TIMEOUT_MS` | 120000 | 분해 시도 시간 |
| `LLM_PRICE_INPUT_PER_M` / `_OUTPUT_PER_M` / `_CACHED_PER_M` | 0.15 / 0.60 / 0.003 | 100만 토큰당 USD |
| `LLM_DAILY_BUDGET_USD` / `LLM_MONTHLY_BUDGET_USD` | 0.20 / 5 | 저장된 예산이 없는 소유자의 한도 |
| `PROVIDER_MAX_CALL_MS` | 40000 | 승인 승계 대기. Vikunja 호출 예산 이상이어야 함 |
| `HTTP_CONNECTION_TIMEOUT_MS` | 300000 | 소켓 비활성 한도(§7.15) |
| `LLM_FAKE_SCENARIO`, `LLM_FAKE_SCENARIO_OWNERS`, `LLM_FAKE_SCRIPTED_OWNERS`, `LLM_FAKE_LATENCY_MS` | 없음 | 시험 전용(§7.17) |

코드 상수: 어댑터 시도 시간 30 s, 재시도 2회, 노트 한도(10문서, 6,144 바이트, 섹션 1,536 바이트, 12섹션), 인테이크 질문 5개×2라운드, 유사도 임계 0.75/0.5, 승인 리스 60 s, 취소 정산 대기 5 s, 종료 배수 12 s.

### 7.19 이식 시 주의 (요약)

- **LLM은 분류·순서를 정하지 않는다**: 유형 감지의 분류는 결정적 점수가 정하고 LLM은 이유만 더한다. 질문은 결정적 플래너가 낸다. 분해 출력은 도메인 검증이 걸러 내고, 승인은 다시 검증한다.
- **예약 → 호출 → 정산은 시도 단위**다. 수리 호출은 두 번째 예약을 만든다. 실패·취소·가격 없음은 예약액으로 남고 예약은 결코 풀리지 않는다. `agent_run` 비용은 원장 합계가 정본이다.
- **일·월 예산 창은 UTC**다. 전역 `BudgetGuard`는 `deepseek`에서 사실상 꺼져 있고 실제 한도는 소유자 원장이 맡는다.
- **수동 모드는 끈적하다**: 감지 단계에서 한 번 `manual = true`가 되면(동의 없음 포함) 그 세션의 분해는 AI를 부르지 않는다.
- **분해 실패의 신호는 `manual`뿐**이다(`error` 없음). 예외는 예산 초과로, 수동 초안을 저장한 뒤 503을 낸다.
- **AI 요청은 요청 안에서 돌고 연결 끊김에 취소되지 않는다**(인테이크). 읽기는 반대로 끊김에 취소된다. 실행 레지스트리는 프로세스 안에만 있으므로, 다중 프로세스로 옮기면 취소와 고아 판정을 다시 설계해야 한다.
- **승인의 정확히 한 번**: `planned_task_id`는 원장의 저장값이 정본이고, 작업 생성 멱등 키는 세션·단계 키로 정해진다. 공급자 호출 전마다 보유 펜스와 `touch`를 하고, 잠금 연결이 끊기면 즉시 멈춘다.
- **결정성**: 노트 섹션 선택(정렬 키, 탐욕, 바이트 예산), 섹션 해시, 가림 결과, 유사도 점수, 위상 정렬 순서는 같은 입력에 같은 출력을 내야 한다. 시험이 이것들을 고정한다.

---

## 8. 노트와 구글 캘린더 연동

이 절은 서로 독립된 두 모듈을 다룬다. **노트**는 플래너가 직접 가진 Markdown 문서이고(작업 제공자와 동기화하지 않는다), **구글 캘린더 연동**은 구글 캘린더의 일정을 약속으로 가져오고 계획을 앱 전용 캘린더 "OhMyDate"로 내보낸다. 둘 다 모든 읽기·쓰기를 소유자(`ownerId`)로 거르고, 다른 소유자의 id는 "없음"(404)으로 답한다. HTTP 공통 규칙(`If-Match`, `Idempotency-Key`, ETag, 문제 응답)은 §2, operation 목록은 §3, 테이블 정의는 §4, 약속 모델과 가용 시간 버전은 §5, 노트를 AI 근거로 쓰는 방식은 §7이 맡는다.

### 8.1 노트 도메인 규칙
- **위치**: `packages/domain/src/notes/document.ts`
- **책임**: 노트(`ContextDocument`)의 모양과 입력 검사, 작업 설명(HTML)을 Markdown으로 한 번 바꾸는 순수 함수. I/O·시계 없음.
- **데이터(노트 한 건)**: `id`, `ownerId`, `title`, `bodyMd`(원문 Markdown 그대로; API는 HTML로 렌더하지 않는다), `sensitivity`(`P1` = 개인 일정 자료, `P2` = 노트 본문, 기본 `P2`), `llmAllowed`(AI 문맥에 넣어도 되는지 — 노트별 명시적 동의, 기본 `false`), `source`(`manual` | `task_description`), `sourceTaskId`(승격한 노트만), `links[]`, `version`, `createdAt`, `updatedAt`.
- **링크(`DocumentLink`)**: `targetKind`(`goal` | `project` | `task`) + `targetId`. 대상은 다형이라 DB 외래 키가 없고 응용 계층이 소유자의 저장소로 확인한다.
- **규칙·불변식** (`validateNoteContent`; PATCH처럼 주어진 필드만 검사):
  - 제목: 앞뒤 공백을 뺀 뒤 비면 안 된다. 최대 200 **코드 포인트**(UTF-16 길이가 아님). U+0000 금지.
  - 본문: 최대 65,536 코드 포인트, 그리고 UTF-8로 262,144바이트 이하(앞의 한도를 넘으면 바이트 검사는 생략). U+0000 금지(PostgreSQL `text`가 받지 못함 → 500 대신 422).
  - 노트당 링크 최대 50개(`MAX_LINKS_PER_NOTE`).
  - `sensitivity`는 저장·반환만 하는 표지다. 서버의 어떤 동작도 이 값으로 갈리지 않는다(AI 전송 여부는 `llmAllowed`만 본다).
- **`taskDescriptionToMarkdown`**: 작업 설명(제공자가 저장한 편집기 HTML)을 평문 Markdown으로 바꾼다.
  - 주석·`<!…>`·`<?…>` 제거, `script`/`style`/`template`/`noscript`의 내용은 통째로 버림.
  - `h1`–`h6` → 빈 줄 + `#` 개수, `li` → 줄바꿈 + `- `, 블록 요소(`p`, `div`, `br`, `table` 등 29개) → 줄바꿈, 나머지 태그는 지움. 따옴표 안의 `>`는 태그 끝으로 보지 않는다. 닫히지 않은 태그는 끝까지 버린다.
  - 엔터티 해석은 숫자 엔터티와 `amp`/`lt`/`gt`/`quot`/`apos`/`nbsp`만.
  - 결과에 `<`가 하나도 남지 않는다: 해석 뒤 남은 `<`는 모두 `&lt;`로 다시 바꾼다(HTML이 노트로 새어 나오지 않게).
  - 줄 끝 공백 제거, 세 줄 이상의 빈 줄은 두 줄로, 앞뒤 공백 제거.
- **`truncateCodePoints`**: 서로게이트 쌍을 자르지 않고 코드 포인트 단위로 자른다.
- **이식 시 주의**: 길이는 전부 코드 포인트로 센다. DB의 `char_length`와 같지만 JavaScript `length`와는 다르다. 변환 규칙은 위 순서(태그 처리 → 엔터티 해석 → `<` 재이스케이프 → 공백 정리)가 결과를 정한다.

### 8.2 노트 유스케이스
- **위치**: `services/api/src/application/notes/notes-service.ts`, 포트 `notes/ports.ts`
- **책임**: 노트 목록·검색·CRUD·링크·작업 설명 승격·AI 사용 기록 조회. 링크 대상과 승격할 작업은 소유자 자신의 저장소(`TaskRepository`, `ProjectRepository`, 목표는 `NoteStore.goalExists`)로 확인한다.
- **데이터**: 직접 갖지 않는다. `NoteStore`(§8.3)에 위임한다.
- **기능**:
  - `list(q?, targetKind?, targetId?, cursor?, limit?)`: 기본 20건, 최대 100건(범위 밖 값은 1..100으로 자름). 커서는 `n1:<offset>`을 base64url로 감싼 **오프셋 커서**다(오프셋은 0..9,999,999). `targetKind`와 `targetId`는 함께 주어야 한다.
  - 검색어 처리(`noteSearchTerms`): NFKC 정규화 → 소문자 → 글자(`\p{L}`)·숫자(`\p{N}`)가 아닌 문자로 분리 → 중복 제거 → 토큰마다 최대 64 코드 포인트 → 앞의 8개만 사용. 토큰에는 글자·숫자만 남으므로 tsquery 연산자가 될 수 없다. 토큰이 하나도 없으면(구두점만 등) DB를 부르지 않고 빈 페이지를 돌려준다("전부"가 아니라 "없음").
  - `get`: 살아 있는 노트, 없으면 404.
  - `create`: 제목·본문 검사 → 링크를 순서대로 확인(같은 대상이 두 번 나오면 422, 대상이 없거나 남의 것이면 404) → 새 id로 저장. 기본값 `bodyMd=''`, `sensitivity='P2'`, `llmAllowed=false`, `source='manual'`. 버전 1.
  - `update`: 주어진 필드만 바꾼다(제목·본문·`sensitivity`·`llmAllowed`). 어떤 필드를 바꿔도 버전 +1.
  - `remove`: 소프트 삭제(버전 확인).
  - `addLink`: 노트를 먼저 읽어 404/412를 가린 뒤 대상을 확인하고(제공자 호출 전에 노트 실패가 먼저 나오게), 저장소가 잠금 안에서 다시 확인한다.
  - `removeLink`: 링크 행 삭제, 노트 버전 +1.
  - `promoteTaskDescription(taskId, 작업 버전)`: 작업의 **현재** 설명을 한 번 읽어 `taskDescriptionToMarkdown` → 65,536 코드 포인트로 자름 → 새 노트로 만든다. 제목은 작업 제목(앞뒤 공백 제거, 200 코드 포인트; 비면 `Task description`), `source='task_description'`, `sourceTaskId`, `llmAllowed=false`, `sensitivity='P2'`, 그 작업으로 가는 링크 하나. 이후 어느 쪽으로도 동기화하지 않는다(작업 설명을 고쳐도 노트는 그대로, 노트를 고쳐도 작업은 그대로). 작업 버전은 올리지 않는다.
  - `listAiUsage(documentId, cursor?, limit?)`: 노트가 살아 있어야 한다(아니면 404). 같은 커서·한도 규칙.
- **규칙·불변식**:
  - `If-Match`는 노트의 버전이다. 링크 추가·삭제도 노트 버전을 올리므로 노트의 `If-Match`를 쓴다. 승격만은 **작업의** 버전을 `If-Match`로 받는다.
  - 승격은 작업당 "살아 있는 승격 노트" 하나뿐이다. 그 노트를 지우면 다시 승격할 수 있다.
- **실패**:

| 상황 | 오류 | HTTP / `code` |
|---|---|---|
| 제목·본문 규칙 위반, 잘못된 커서(`/cursor`), `targetKind`/`targetId` 한쪽만(`/targetId`) | `ValidationFailedError` | 422 `validation_failed` |
| 생성 시 같은 링크 대상 중복(`/links`), 링크 추가 시 이미 있는 대상 또는 50개 초과(`/targetId`) | `ValidationFailedError` | 422 `validation_failed` |
| 노트·링크·링크 대상·승격할 작업이 없거나 남의 것 | `NotFoundError` | 404 `not_found` |
| 노트 버전 또는 (승격 시) 작업 버전 불일치 | `VersionConflictError` | 412 `version_conflict` |
| 이미 살아 있는 승격 노트가 있음 | `DailyProblemError` | 409 `illegal_transition` |
| 승격할 작업 설명이 비었음(변환 뒤 빈 문자열, `/description`) | `ValidationFailedError` | 422 `validation_failed` |
| 작업·프로젝트 저장소(제공자) 불통 | `ProviderUnavailableError` | 503 `provider_unavailable` |

- **의존**: `NoteStore`, `TaskRepository`, `ProjectRepository`, `IdGenerator`. 호출자는 HTTP 라우트(`listDocuments`, `createDocument`, `getDocument`, `updateDocument`, `deleteDocument`, `addDocumentLink`, `removeDocumentLink`, `listDocumentAiUsage`, `promoteTaskDescription` — 경로는 §3).
- **버전·ETag**: 한 건 응답(읽기·생성·수정·링크 변경·승격)의 ETag는 노트 버전 `W/"<n>"`, 단건 읽기는 `If-None-Match`가 맞으면 304. 목록과 AI 사용 목록은 본문 해시 ETag(§2). 삭제는 204.
- **이식 시 주의**:
  - 오프셋 커서라 페이지를 넘기는 사이에 노트가 생기거나 수정되면(수정은 정렬 순서를 바꾼다) 항목이 겹치거나 빠질 수 있다. 이것이 지금의 동작이다.
  - `addLink`의 검사 순서(노트 404 → 412 → 대상 404 → 잠금 안 재확인 → 50개·중복 422)가 응답 코드를 정한다.
  - 승격 중복은 두 곳에서 막는다: 앞의 조회와, 경합 시 DB 부분 고유 인덱스 위반(같은 409로 바꿈).

### 8.3 노트 저장소와 검색
- **위치**: `services/api/src/adapters/pg-note-store.ts`, 마이그레이션 `0013_context_documents.sql`
- **책임**: `NoteStore`(§8.2)와 `NoteContextSource`(§7의 근거 조립용 좁은 포트)를 PostgreSQL로 구현한다.
- **데이터**: `context_document`, `document_link`, `note_ai_usage`(읽기·쓰기), `agent_run`(사용 기록 조회 때 조인), `goal`(존재 확인), `audit_event`(환각 참조 기록 쓰기).
- **기능**:
  - 생성: 한 트랜잭션에서 노트 행과 링크 행들을 넣고 다시 읽는다.
  - 수정·삭제·링크 추가/삭제: 한 트랜잭션에서 노트 행을 `FOR UPDATE`로 잠그고(살아 있는 행만) 버전을 비교한 뒤 쓰고, 버전 +1·`updatedAt` 갱신.
  - 소프트 삭제: `deleted_at`을 채우고 버전 +1. 링크 행과 AI 사용 기록은 지우지 않는다(외래 키 `ON DELETE CASCADE`는 행을 실제로 지울 때만 동작). 삭제된 노트는 목록·읽기·AI 문맥 어디에도 나오지 않고, 그 노트의 사용 기록 조회도 404다.
  - 목록: 살아 있는 노트만. 대상 필터는 `document_link`의 EXISTS. 정렬은 검색어가 있으면 `ts_rank` 내림차순을 먼저, 그다음 `updated_at` 내림차순, `id` 내림차순. `limit + 1`건을 읽어 다음 페이지 여부를 정한다. 링크는 페이지의 노트들에 대해 한 번에 읽고 `created_at`, `id` 오름차순.
  - `linkedForContext(대상들, 한도)`: 살아 있고 `llm_allowed = true`이며 대상 중 하나에 링크된 노트만, `updated_at` 내림차순·`id` 오름차순으로 한도만큼. 사용처는 §7.
  - `recordUsage`: AI 호출에 노트 구획이 실제로 보내졌을 때(성공·실패·취소와 무관) 문서마다 한 행. `recordHallucinatedRefs`: `audit_event`에 `action='hallucinated_ref'`, 이유별 개수만(§7).
- **검색(전문 검색)**:
  - `body_tsv`는 생성 열: 제목에 가중치 A, 본문에 B를 준 `to_tsvector('simple', …)`. GIN 인덱스.
  - 질의는 토큰마다 `토큰:*`(접두 일치)를 AND로 묶은 `to_tsquery('simple', …)`.
  - `simple` 구성은 소문자로 바꾸고 기본 파서로 나눌 뿐 형태소 분석·어간 추출이 없다. PostgreSQL에는 한국어 사전이 없어서 일부러 이것을 골랐다. 한국어는 띄어쓰기 단위(어절)가 그대로 색인되고, 접두 일치 덕분에 "논문"이 "논문을"에 맞는다. 단어 중간이나 끝 부분 일치("문을" → "논문을")는 되지 않는다.
- **AI 사용 기록(`note_ai_usage`)**: 무엇을 보냈는지의 **흔적만** 남긴다. 노트 글은 저장하지 않는다.

| 필드 | 뜻 |
|---|---|
| `agent_run_id`, `purpose` | 어느 AI 실행(지금은 `decomposition`)에 보냈나. 실행·문서 쌍마다 한 행(고유) |
| `document_version` | 보낼 때의 노트 버전 |
| `body_hash` | 보낼 때 본문의 SHA-256(소문자 hex 64자) |
| `section_hashes` | 보낸 구획마다 16자 hex 해시, 1..64개 |
| `sent_bytes` | 보낸 바이트 수 |

  조회 응답은 여기에 `agent_run`의 `promptIdVersion`·`status`·`provider`·`model`을 붙이고, `stale = document_version < 지금 노트 버전`을 계산한다. 최신순(`created_at`, `id` 내림차순).
- **실패**: 생성 중 부분 고유 인덱스 `context_document_promoted_task_unique` 위반 → 409 `illegal_transition`. `document_link_unique` 위반 → 422(생성은 `/links`, 링크 추가는 `/targetId`). 잠글 행이 없음 → 404, 버전 다름 → 412, 지울 링크 없음 → 404.
- **의존**: Kysely + PostgreSQL, `Clock`(시각은 시계에서; SQL 기본값을 쓰지 않음). 제공자 종류(`memory`/`vikunja`)와 상관없이 노트는 언제나 PostgreSQL에 있다.
- **이식 시 주의**:
  - 순위는 PostgreSQL `ts_rank`의 기본 가중치(A가 B보다 큼)에 기대므로 제목 일치가 본문 일치보다 위에 온다. SQLite FTS5 등으로 옮기면 순위·토큰 분리(하이픈·이메일·URL을 기본 파서는 복합 토큰으로도 색인한다)가 달라진다. 패리티는 "같은 집합을 같은 순서로"를 목표로 표본을 대조해야 한다.
  - NFKC 정규화는 **질의에만** 적용된다. 색인된 본문은 원문 그대로라 전각 문자 등은 질의와 맞지 않을 수 있다.
  - `stale`은 본문 해시가 아니라 **버전**으로 계산한다. 링크만 바꿔도 버전이 올라 이전 기록이 `stale`이 된다(계약 설명은 "제목·본문을 고치면"이라고 적지만 코드는 버전 비교다).
  - 계약의 `NoteAiUsage.status`는 `pending`·`succeeded`·`failed`·`budget_exceeded`뿐인데, `agent_run.status`에는 `cancelled`(마이그레이션 0014)도 있고, 취소된 실행도 구획을 보냈다면 사용 기록이 남는다. 그런 행을 조회할 때 응답 직렬화가 어떻게 되는지는 확인하지 않았다.
  - 링크 대상(목표·프로젝트·작업)이 나중에 지워져도 링크 행은 남는다(정리 작업 없음).

### 8.4 구글 연동의 전체 모양
- **목적(ADR-024)**: 폰(Android + 구글 캘린더)과 맞추기 위해 서버가 구글로 **나가는 연결만** 한다. 들어오는 웹훅은 없다.
  - 가져오기: 사용자의 구글 일정 중 시각이 정해진 것은 읽기 전용 약속(source `google`)으로, 종일 일정은 시간을 막지 않는 "하루 일정"으로.
  - 내보내기: 앱이 만든 보조 캘린더 "OhMyDate"에 승인된 블록, 수동 약속, 하루 요약을 알림과 함께 넣는다. 이것이 폰의 리마인더다.
- **모듈 구성**:

| 파일 | 역할 |
|---|---|
| `services/api/src/config.ts`(구글 부분), `services/api/src/google-config.ts` | 환경 변수 검사, 비밀 파일 읽기 |
| `application/at-rest-crypto.ts` | AES-256-GCM 봉투(구글 refresh token, Web Push 키 공용) |
| `application/google-integration.ts` | HTTP가 묶이는 서비스 인터페이스, 기본 설정, "설정 안 됨" 구현, 공통 409 |
| `application/google-calendar-service.ts` | OAuth, 토큰, 동기화 실행·직렬화, 가져오기·내보내기 오케스트레이션, 연결 해제 |
| `application/google-import.ts` | 가져오기 규칙(순수) |
| `application/google-export.ts` | 내보내기 규칙(순수) |
| `application/google-sync-job.ts` | 리더 잠금 주기 작업 |
| `application/google-calendar-ports.ts` | 포트, scope 상수, 오류 분류 |
| `adapters/google-http.ts` | 구글 HTTP 클라이언트(재시도·백오프) |
| `adapters/pg-google-calendar-store.ts` | PostgreSQL 저장소 |
| 마이그레이션 `0016_google_calendar.sql` | 테이블 4개 + `commitment_event` 확장 |

- **상태(`GoogleIntegration.status`)**:

| 상태 | 뜻 | 허용 동작 |
|---|---|---|
| `not_configured` | 서버에 OAuth 클라이언트 파일 또는 토큰 키가 없다(정상 상태) | 상태 조회, 하루 일정 조회만. 나머지는 409 |
| `disconnected` | 설정됨, 저장된 승인 없음(연결 행이 없거나 끊김) | 연결 |
| `connected` | refresh token 저장됨, 동기화 진행 | 연결(재동의), 설정 변경, 즉시 동기화, 연결 해제 |
| `needs_reauth` | 구글이 `invalid_grant`를 답했거나 저장 토큰을 풀 수 없음. 동기화 멈춤, 아무것도 지우지 않음 | 연결(재동의), 설정 변경, 연결 해제 |

  허용되지 않는 상태의 동작은 409 `illegal_transition`(멱등 키에 저장되는 도메인 409).

### 8.5 설정과 비밀
- **위치**: `services/api/src/config.ts`(`googleConfigFromEnv`, `validateGoogleRedirectUri`, `validateGoogleWebOrigin`), `services/api/src/google-config.ts`(`loadGoogleOAuthSecrets`)
- **책임**: 부팅 때 한 번 환경 변수를 검사하고 비밀 파일을 읽는다. 비밀은 `AppConfig`에 넣지 않고 로그에 쓰지 않는다. 오류 문구에는 환경 변수 이름과 규칙만 넣는다(경로 내용·JSON 파서 메시지·키를 넣지 않음).
- **설정**:

| 환경 변수 | 기본 | 규칙 |
|---|---|---|
| `GOOGLE_OAUTH_CLIENT_FILE` | 없음 | 절대 경로. 구글에서 내려받은 OAuth 클라이언트 JSON(`web` 또는 `installed` 아래 `client_id`·`client_secret`; 각각 비지 않음, 1,024자 이하, 공백 없음). 파일 권한에 그룹·기타 비트가 있으면 부팅 실패(0600) |
| `GOOGLE_TOKEN_KEY_FILE` | 없음 | 절대 경로, 0600. 32바이트 키: hex 64자, 또는 base64로 32바이트, 또는 날 글자 32바이트(앞뒤 공백 제거 후) |
| `GOOGLE_OAUTH_REDIRECT_URI` | 없음 | 절대 http(s) URL. http는 루프백(`127.0.0.1`, `localhost`, `[::1]`)에서만. 사용자 정보·쿼리·조각 금지. 경로는 정확히 `/api/v1/integrations/google/callback` |
| `GOOGLE_WEB_ORIGIN` | 없음 | 같은 URL 규칙, 경로 없는 출처만(`scheme://host[:port]`). 정규화해 출처만 저장 |
| `GOOGLE_SYNC_INTERVAL_MS` | 300000 | 0 이상의 정수. 0이면 주기 작업을 켜지 않는다(즉시 동기화와 내보내기 넛지는 동작) |
| `GOOGLE_IMPORT_DAYS` | 180 | 1..366. 가져오기 창 = 지금 − 1일 .. 지금 + N일 |
| `GOOGLE_EXPORT_DAYS` | 60 | 1..366. 내보내기 창 = 지금 − 1일 .. 지금 + N일 |

- **규칙**:
  - 클라이언트 파일과 키 파일이 **둘 다** 있어야 설정된 것이다. 하나만 있으면 경고 로그 후 `not_configured`.
  - 클라이언트 파일이 있으면 리디렉트 URI와 웹 출처가 필수다(없으면 부팅 실패).
  - 설정된 파일이 없거나, 권한이 열려 있거나, 형식이 틀리면 부팅 실패.
  - 리디렉트 URI는 웹 출처 아래의 API 경로여야 한다. 그래야 `SameSite=Lax` 세션 쿠키가 최상위 리디렉트에 실려 온다.
  - 구글 API의 기본 주소(`oauth2.googleapis.com`, `www.googleapis.com/calendar/v3`)는 환경 변수로 바꿀 수 없다(테스트만 생성자 옵션으로 바꾼다).
- **이식 시 주의**: Rust 코어 계획(ADR-025)은 비밀을 OS 키링(없으면 0600 파일)에 둔다. 어느 쪽이든 "부팅 때 한 번 읽고, 경로만 설정에 남긴다"는 규칙은 같다.

### 8.6 저장 시 암호화(refresh token)
- **위치**: `services/api/src/application/at-rest-crypto.ts`
- **책임**: 저장되는 비밀의 AES-256-GCM 봉투. Web Push 키와 구글 refresh token이 같은 함수를 쓰고, 키는 서로 다르다.
- **규칙·불변식**:
  - 봉투 = 12바이트 IV ‖ 16바이트 인증 태그 ‖ 암호문. IV는 매번 난수. DB CHECK가 길이 28바이트 초과를 강제한다.
  - 추가 인증 데이터(AAD)는 `google-refresh-token:<ownerId>:<keyId>`. 행을 다른 소유자에게 복사하거나 다른 키로 풀면 인증이 실패한다.
  - `keyId` = 키의 SHA-256 앞 16 hex 글자(비밀 아님). 행에 봉투와 함께 저장한다.
  - access token은 저장하지 않는다(프로세스 메모리만, §8.7).
- **키 교체**: 다시 암호화하는 절차가 없다. 키 파일을 바꾸면 저장된 `token_key_id`가 맞지 않거나 복호가 실패하고, 이것을 "승인 취소"(`auth_revoked`, 이유 `key_mismatch`)로 다뤄 다음 동기화에서 `needs_reauth`가 된다. 사용자가 다시 연결하면 새 키로 저장된다. 그 상태에서 연결을 해제하면 토큰을 풀 수 없으므로 구글 쪽 폐기를 건너뛰고(`skipped_no_token`) 로컬 정리만 한다.
- **실패**: 봉투가 너무 짧거나 태그·키·AAD가 맞지 않으면 예외(봉투 내용을 문구에 넣지 않음).

### 8.7 OAuth 연결과 토큰
- **위치**: `application/google-calendar-service.ts`(`connect`, `handleCallback`, 토큰 캐시), 콜백 라우트는 `services/api/src/http/routes.ts`의 `registerGoogleRoutes`
- **scope(최소 권한, 3개)**: `calendar.app.created`(앱이 만든 캘린더 하나를 만들고 그 안만 쓰기), `calendar.calendarlist.readonly`, `calendar.events.readonly`. 사용자 자신의 캘린더는 읽기만 하므로 앱이 사용자 일정을 바꾸거나 지울 수 없다.
- **연결 시작(`connect`)**: `not_configured`가 아니면 상태와 무관하게 허용(재동의 포함).
  - state = 32바이트 난수의 base64url, PKCE verifier = 32바이트 난수의 base64url(43자), challenge = S256.
  - 대기 상태를 **프로세스 메모리**에 `SHA-256(state)` 키로 둔다: 시작한 소유자, verifier, 만료(10분). 만료된 것은 정리하고, 최대 64개(넘으면 가장 오래된 것부터 버림).
  - 돌려주는 동의 URL(`https://accounts.google.com/o/oauth2/v2/auth`)의 매개변수: `client_id`, `redirect_uri`, `response_type=code`, `scope`(3개), `access_type=offline`, `prompt=consent`, `include_granted_scopes=false`, `state`, `code_challenge`, `code_challenge_method=S256`. 응답에 `Cache-Control: no-store`. 브라우저가 최상위 이동으로 연다.
  - 동의 문구는 서버에 없다. 동의 화면은 구글이 scope로 만든다. 운영 주의(ADR-024): 구글 클라우드의 동의 화면이 "테스트" 상태면 승인이 7일 뒤 만료되어 `needs_reauth`가 된다.
- **콜백(`GET /api/v1/integrations/google/callback`)**: 계약 표에 없는 브라우저 리디렉트 경로다(JSON·문제 응답·CSRF 헤더 없음).
  - 세션 쿠키로 현재 소유자를 찾는다(세션을 touch; 없거나 실패하면 null). 쿼리 `code`·`state`·`error`는 길이 1..4,096인 문자열만 받는다.
  - 판정 순서:
    1. state 없음 → `error`
    2. 모르는 state → `error`. 아는 state는 이 시점에 **지운다**(1회용; 뒤의 검사가 실패해도 다시 쓸 수 없다).
    3. 만료 → `error`
    4. 세션 소유자가 없거나 state의 소유자와 다름 → `error`
    5. `error=access_denied` → `denied`, 다른 `error` → `error`
    6. code 없음 → `error`
    7. 코드 교환 실패 → `error`
    8. refresh token 없음 → `error`
    9. 저장 실패 → `error`. 이때 방금 받은 승인을 5초 한도로 구글에서 폐기한다(저장 못 한 승인이 남지 않게).
    10. 성공 → `connected`
  - 성공 시: 받은 scope 중 3개에 속하는 것만 저장하고(세분화 동의 반영), refresh token을 봉투로 저장한다(`saveGrant`: 소유자당 한 행 upsert, `status=connected`, `last_error=null`, 버전 +1, 처음이면 기본 설정, 재연결이면 기존 설정·내보내기 캘린더 id 유지). access token은 메모리 캐시에 넣고, 지연 0으로 전체 동기화를 예약한다.
  - 응답은 항상 302 `Location: <GOOGLE_WEB_ORIGIN>/settings/calendar?google=connected|denied|error`, `Cache-Control: no-store`, `Referrer-Policy: no-referrer`. 요청이 준 URL로는 절대 보내지 않는다. 처리 중 예외도 `error`로 바꾼다. 실패는 닫힌 이유 코드(`state_expired`, `session_mismatch`, `exchange_<kind>`, `store_failed` 등)로만 경고 로그.
- **access token 캐시**: 소유자별 메모리 맵(토큰, 만료 시각). 남은 시간이 60초 이하면 refresh token으로 새로 받는다. `expires_in`이 없으면 3,600초로 본다. Calendar API가 401을 주면 캐시를 버린다(다음 실행이 새로 받음).
- **`needs_reauth`로 가는 길**: 토큰 갱신에서 구글 OAuth가 `invalid_grant`/`invalid_token`을 주거나, 저장 토큰을 풀 수 없을 때(§8.6). `markNeedsReauth`는 `connected`인 행만 `needs_reauth` + `last_error='auth_revoked'` + 버전 +1로 바꾸고, 아무 행도 지우지 않는다.
- **이식 시 주의**:
  - state와 소유자별 직렬화가 프로세스 메모리에 있으므로 **단일 프로세스**를 가정한다. 재시작하면 진행 중인 연결은 "다시 연결"이 필요하다. 여러 프로세스로 늘리려면 둘 다 공유 저장소로 옮겨야 한다.
  - 판정 순서 때문에, 세션이 맞지 않으면 사용자가 거부했어도 `denied`가 아니라 `error`가 된다.
  - 어댑터는 네트워크 오류 때 코드 교환도 재시도한다. 첫 시도가 실제로는 성공했다면 재시도는 `invalid_grant`를 받아 결과가 `error`가 된다.

### 8.8 동기화 실행, 직렬화, 주기 작업
- **위치**: `application/google-calendar-service.ts`(`syncNow`, `runScheduledSync`, `nudgeExport`, `#run`, `#finishRun`), `application/google-sync-job.ts`, 조립은 `services/api/src/app.ts`
- **실행 종류**: `full`(가져오기 → 내보내기)과 `export`(내보내기만).
- **누가 실행을 일으키나**:

| 계기 | 종류 | 비고 |
|---|---|---|
| 주기 작업 틱 | `full` | 연결된 모든 소유자를 `owner_id` 오름차순으로 하나씩. 한 소유자의 실패는 로그만 남기고 다음으로 |
| `POST /integrations/google:sync` (`syncGoogleIntegration`) | `full` | `connected`만. 대기 중인 넛지를 취소하고 기다렸다가 결과를 돌려준다 |
| OAuth 콜백 성공 | `full` | 지연 0 |
| 설정 PUT 성공 | `full` | 디바운스(기본 3초) |
| 변경 API의 2xx 응답 뒤 | `export` | 디바운스 3초. 대상 operation: `approvePlanCandidate`, `approveReplanProposal`, `acceptToday`, `shrinkToday`, `rescheduleToday`, `approveTodayProposal`, `createCommitment`, `updateCommitment`, `deleteCommitment`(블록 잠금/해제는 시각을 바꾸지 않아 제외). 응답을 보낸 뒤 돌고 응답에 영향을 주지 않으며 예외를 던지지 않는다 |

- **디바운스**: 소유자당 예약 하나. 새 예약은 이전 타이머를 취소하고 다시 건다(마지막 호출 기준). 이미 `full`이 예약돼 있으면 `export` 넛지도 `full`로 남는다.
- **직렬화**: 소유자별 프로세스 내 FIFO 체인. 주기 실행·넛지·즉시 동기화·연결 해제가 한 소유자에 대해 겹치지 않는다. 다른 소유자끼리는 서로 기다리지 않는다(주기 작업 안에서는 차례대로).
- **한 실행(`#run`)의 순서**:
  1. 서비스가 닫혔으면 `cancelled`. 연결이 `connected`가 아니면 `skipped`.
  2. 신호 = 연결 해제용 abort + 실행 한도(기본 120초) + 앱 종료 신호.
  3. `full`인데 읽기 scope 둘 중 하나라도 없으면, 예전에 가져온 약속·하루 일정을 모두 소프트 삭제한다(재동의로 읽기 권한을 뺀 경우. 갱신되지 않는 읽기 전용 약속이 시간을 계속 막지 않게).
  4. access token을 얻는다. 실패하면: 해제로 중단됐으면 `cancelled`, 승인 취소면 `auth_revoked`(이미 `needs_reauth`로 바뀜), 그 밖에는(오프라인·5xx·한도·실행 한도·기타) 그 코드로 **실행 실패**.
  5. 소유자 프로필: 시간대·하루 시작 시각(가용 시간, §5), 로케일(`user.locale`, 없으면 `ko-KR`).
  6. `full`이고 읽기 scope가 있으면 가져오기(§8.9).
  7. `calendar.app.created`가 있으면 내보내기(§8.10). 이 판단은 실행 시작 때 읽은 연결 기준이다.
  8. 마무리(`#finishRun`).
- **오류 누적**: 실행 중 첫 오류 코드 하나만 `lastError` 후보로 남는다. `rate_limited`, `google_unavailable`, `run_deadline`(실행 한도가 끝난 뒤의 모든 오류)은 "막힘"으로도 기록된다.
- **마무리 규칙(`lastSyncAt` / `lastError`)**:

| 결과 | 기록 | 실행 결과 |
|---|---|---|
| 막힘이 있음(토큰 실패 포함) | `lastError` = 막힌 코드, `lastSyncAt` 그대로 | `failed` → 즉시 동기화는 503 `provider_unavailable`(이유 = 코드) |
| `full`, 막힘 없음 | `lastSyncAt` = 지금, `lastError` = 첫 오류 또는 null | `done` → 200 + 개수 |
| `export`, 막힘 없음 | 오류가 있을 때만 `lastError` 기록. `lastSyncAt`은 건드리지 않음 | `done` |

  `lastSyncAt`은 "구글에 닿은 채 끝까지 마친 마지막 전체 동기화"다. 구글이 일부를 거절한 것(캘린더 하나, 일정 하나)은 `lastError`에만 남고 실행을 막지 않는다. 이 기록(`recordSync`)은 `connected` 행에만 쓰고 **연결 버전을 올리지 않는다**. 그래서 백그라운드 동기화가 설정 PUT이나 연결 해제의 `If-Match`를 낡게 만들지 않는다.
- **즉시 동기화의 응답**: `auth_revoked` → 409("다시 연결"), `skipped`/`cancelled` → 409, `failed` → 503 `provider_unavailable`, `done` → 200 `GoogleSyncResult`. 결과의 `imported.created/updated/removed`는 약속 행 수이고, `imported.dayEvents`는 하루 일정의 생성+변경+삭제 합이다. `exported.created/updated/removed`는 구글 쪽 일정 수다.
- **주기 작업(`GoogleSyncJob`)**:
  - 간격 `GOOGLE_SYNC_INTERVAL_MS`(정수 > 0일 때만 시작).
  - 앞 틱이 아직 돌고 있으면 이번 틱은 건너뛴다.
  - 리더 잠금은 PostgreSQL 세션 advisory lock(키 `5196105`, `GOOGLE_SYNC_ADVISORY_LOCK_KEY`). 잠금을 가진 프로세스만 실행하고, 실행 전에 리더인지 다시 확인한다.
  - 작업은 제공자가 `vikunja`이고 `DATABASE_URL`이 있을 때(잠금 사용) 또는 제공자가 `memory`일 때(잠금 없음) 시작한다.
  - 종료 순서: 타이머 정지 → 돌던 틱 대기 → 서비스 `close()`(넛지 취소, 모든 실행 abort, 진행 중인 것 대기). 앱은 `close()`를 최대 2초 기다린다.
- **이식 시 주의**:
  - Calendar API의 401(`unauthorized`)은 승인 취소가 아니다. 토큰 캐시만 버리고 `google_rejected`로 기록하며, 실행은 `done`으로 끝날 수 있다(`lastSyncAt` 이동). 승인 취소는 OAuth 토큰 엔드포인트의 `invalid_grant`/`invalid_token`뿐이다.
  - 깨끗한 `export` 실행은 예전 `lastError`를 지우지 않는다. 지우는 것은 성공한 `full` 실행뿐이다.

### 8.9 가져오기 규칙 (구글 → 약속·하루 일정)
- **위치**: 순수 규칙 `application/google-import.ts`, 흐름은 `google-calendar-service.ts`의 `#import`
- **캘린더 목록**:
  - `calendarList.list`를 최대 4쪽(쪽당 250) 읽는다. 더 있으면 `too_many_events`를 기록하고 이번 실행의 가져오기를 **통째로** 건너뛴다(목록이 일부뿐이면 진짜 캘린더를 목록에서 빼고 그 일정을 지울 수 있으므로).
  - 빈 목록은 "캘린더 없음"이 아니라 비정상 응답이다(`google_rejected`, 이유 `empty_calendar_list`). 구글 계정에는 언제나 기본 캘린더가 있다.
  - 항목 걸러내기: id 1..1,024자, 내보내기 캘린더 자신은 제외, `accessRole`(없으면 `reader`)은 다섯 값 중 하나, 이름 = `summaryOverride` 또는 `summary`(공백 정리, 200 코드 포인트; 빌 수 있음), 시간대는 100자 이하일 때만.
  - 처음 보는 캘린더의 기본 선택(`defaultSelected`): 이름이 정확히 "OhMyDate"이면 선택 안 함(연결 해제 때 남겨 둔 옛 내보내기 캘린더가 바쁜 시간으로 되돌아오지 않게). 그 밖에는 `accessRole=owner`이거나 id가 `#holiday@group.v.calendar.google.com`로 끝나면(공휴일) 선택.
  - `replaceCalendarList`(한 트랜잭션): 목록에 없는 행은 삭제, 있는 행은 이름·역할·기본 여부·시간대만 갱신하고 **선택 여부는 유지**, 새 행은 기본 선택으로. 캘린더가 생기거나 사라지면 연결 버전 +1(설정 PUT은 전체 교체라 그 의미가 바뀌므로). 이름만 바뀐 것은 버전을 올리지 않는다.
- **일정 읽기**: 선택된 캘린더마다 `events.list`(`singleEvents=true` — 반복 일정은 회차별 인스턴스로, `maxResults=250`, 필드 마스크로 id·etag·status·summary·start·end·transparency·eventType·attendees(self, responseStatus)만), 창 = 지금 − 1일 .. 지금 + `GOOGLE_IMPORT_DAYS`일. 최대 `maxEventPages`(기본 10)쪽. 더 있으면 `too_many_events`를 기록하고 그 캘린더는 **삭제 없이** 생성·변경만 반영한다. 증분 sync token은 쓰지 않는다 — 매번 창 전체를 읽고 차이만 반영하는 무상태 방식이라 410(토큰 만료) 처리가 필요 없다(ADR-024).
- **분류(`classifyEvent`)**, 위에서부터 처음 맞는 것:

| 조건 | 결과 |
|---|---|
| id가 없거나 1,024자 초과 | 건너뜀(`malformed`) |
| `status=cancelled` | 건너뜀 |
| `transparency=transparent`("한가함") | 건너뜀 |
| `eventType=workingLocation` | 건너뜀 |
| 참석자 중 `self`가 `declined` | 건너뜀 |
| `start.dateTime` 있음 | **시각 일정** → 약속. 시작은 분 단위 내림, 끝은 분 단위 올림(바쁜 시간을 줄이지 않게). 시각을 해석할 수 없으면 `malformed`, 길이 0 이하이면 건너뜀 |
| 그 밖에 `start.date`가 올바른 날짜 | **종일 일정** → 하루 일정. 끝 날짜(배타적)가 없거나 틀리면 시작 + 1일. 끝 ≤ 시작이면 건너뜀 |

  - 시각 일정의 시간대: 일정의 `start.timeZone` → 캘린더 시간대 → 소유자 시간대 중 처음으로 유효한 IANA 이름, 모두 아니면 `UTC`.
  - 제목: 공백 정리, 200 코드 포인트, 비면 소유자 언어의 중립 제목(`ko*` 로케일이면 "(제목 없음)", 아니면 "(No title)"). 설명·참석자·장소는 저장하지 않는다. etag는 1..256자일 때만 저장한다(비교에는 쓰지 않음).
- **차이 반영(`diffCommitments`, `diffDayEvents`)**:
  - 외부 일정 id로 맞춘다. 같은 id가 두 번 오면 처음 것만 쓴다.
  - 없던 것은 생성. 제목·시작·끝·시간대(하루 일정은 제목·시작·끝 날짜) 중 하나라도 다르면 변경. 같으면 건드리지 않는다(버전도 그대로).
  - 삭제: 목록이 **완전할 때만**, 그리고 **삭제 창** 안의 것만 한다. 삭제 창은 읽은 창을 양쪽으로 하루씩 줄인 것이다(시간대 경계에서 구글이 아직 돌려줄 행을 지우지 않게). 약속은 순간으로 겹침을 보고, 하루 일정은 소유자 시간대의 지역 날짜로 본다. 창보다 오래된 행은 그대로 둔다.
- **쓰기**: 캘린더마다 약속 변경을 한 트랜잭션으로(`commitment_event`에 `source='google'`, `external_calendar_id`, `external_event_id`, `external_etag`, `rrule=null`), 이어서 하루 일정 변경을 별도 트랜잭션으로(`calendar_day_event`). 삭제는 소프트 삭제다.
- **가용 시간 버전**: 가져오기가 약속을 하나라도 만들거나 바꾸거나 지운 트랜잭션은 소유자의 가용 시간 버전을 **한 번** 올린다(`bumpAvailabilityVersion`, 수동 약속 쓰기와 같은 함수 — §5). 그래서 계획 승인과 재계획 감지가 수동 편집과 똑같이 반응한다. 하루 일정은 시간을 막지 않으므로 버전을 올리지 않는다.
- **선택 해제·목록에서 사라짐**: 캘린더별 처리 뒤, 선택된 캘린더에 속하지 않는 모든 가져온 약속·하루 일정을 소프트 삭제한다(선택이 하나도 없으면 전부). 약속을 지웠으면 가용 시간 버전 +1.
- **캘린더 하나의 실패**: 오류 코드를 기록하고 다음 캘린더로 넘어간다. 단 중단 신호, 승인 취소, 401은 위로 올린다.
- **읽기 전용**: 가져온 약속을 수정·삭제하면 409 `illegal_transition`("구글 캘린더에서 바꾸세요"). 이 검사는 약속 저장소에 있다(§5). 계약상 쓰기 가능한 출처에 `google`이 없다.
- **하루 일정 조회(`listCalendarDayEvents`)**: `from`..`to`(둘 다 포함, 최대 92일 차이, 어기면 422). 겹치는 행(`start_date ≤ to`이고 `end_date > from`)을 `start_date`, `id` 순으로 최대 2,000건. 출처 캘린더 이름은 지금 목록에서 조인하고, 목록에 없으면 null. 본문 해시 ETag. `not_configured`에서도 DB에 남은 행으로 동작한다.
- **이식 시 주의**: 분류 순서, 분 단위 내림/올림, 삭제 창의 하루 축소, "불완전한 목록은 삭제하지 않음"이 데이터 손실을 막는 핵심이다. 같은 입력에 같은 diff가 나와야 한다(순수 함수이고 단위 테스트가 고정한다).

### 8.10 내보내기 규칙 (OhMyDate → "OhMyDate" 캘린더)
- **위치**: 순수 규칙 `application/google-export.ts`(`desiredEvents`, `exportEventId`, `fingerprintOf`), 흐름은 `google-calendar-service.ts`의 `#export`·`#push`
- **나가는 것과 나가지 않는 것**: 작업 제목과 블록 시각, 수동 약속의 제목·시각·반복 규칙, 그로부터 만든 하루 요약만 나간다. 노트·작업 설명·목표 문장·가져온 약속(`google`)·제공자 동기화 약속(`caldav`, `vikunja`)은 나가지 않는다.
- **설정(`GoogleIntegrationSettings`, 기본값)**: `exportBlocks`(true), `exportCommitments`(true), `dailySummary`(true), `reminderMinutes`(10; 0..40,320 또는 null = 알림 없음). 저장된 JSON은 필드별로 검사하고, 틀린 필드는 기본값으로 읽는다.
- **내보내기 캘린더**:
  - 캘린더 id가 없고 설정이 하나라도 켜져 있으면 `calendars.insert`(이름 "OhMyDate", 소유자 시간대)를 **딱 한 번** 시도한다(멱등이 아니라 재시도하면 캘린더가 둘 생길 수 있음). 받은 id는 즉시 저장한다(`setExportCalendar`: 연결 버전 +1, 같은 트랜잭션에서 모든 매핑 삭제). 실패하면 이번 내보내기만 실패하고 다음 실행이 다시 시도한다.
  - 설정이 모두 꺼져 있고 캘린더도 없으면 아무것도 하지 않는다. 캘린더가 이미 있는데 모두 꺼지면, 원하는 일정이 0개가 되어 매핑된 일정이 지워진다(캘린더 자체는 남음).
- **원천(`loadExportSource`)**, 창 = 지금 − 1일 .. 지금 + `GOOGLE_EXPORT_DAYS`일:
  - 블록: 상태 `planned`/`done`, 계획이 삭제되지 않음, 창과 겹침. 최대 2,000개, 시작·id 순. 플래너의 작업 제목 캐시(`task.title_cache`)를 함께 읽는다. (블루프린트는 "승인된, 대체되지 않은 블록"이라 쓰지만 코드는 블록 상태와 계획 삭제 여부로만 거른다. 대체된 블록은 `superseded` 상태라 빠진다.)
  - 약속: `source='manual'`, 살아 있음, 반복이 있거나 창과 겹침. 최대 1,000개.
  - 작업 제목: 블록의 서로 다른 작업 id마다 제공자에서 읽는다(최대 200개). 처음 실패하면 더 묻지 않는다. 그 뒤로는 제목 캐시, 그것도 없으면 "할 일"/"Task".
- **원하는 일정 만들기(`desiredEvents`)**:

| 종류 | 조건 | 일정 id | 내용 | 알림 | 바쁨 |
|---|---|---|---|---|---|
| 블록 | `exportBlocks` | `b` + 블록 uuid의 hex 32자 | 작업 제목, 블록 시작·끝, 소유자 시간대 | `reminderMinutes` 전 팝업 1개 | `opaque` |
| 약속 | `exportCommitments` | `c` + 약속 uuid의 hex 32자 | 약속 제목, 시작·끝, 약속의 시간대(틀리면 UTC). 반복이면 `recurrence`에 `RRULE:` + 규칙 | 같음 | `opaque` |
| 하루 요약 | `dailySummary`이고 블록이 있는 날 | `s` + `YYYYMMDD` | 제목 "오늘 할 일 N개"(`ko*`) 또는 "Today: N task(s)", 10분 길이. 설명은 줄마다 "시작–끝 제목"(소유자 시간대, 4,000자에서 말줄임) | 시작 시각에 팝업(`reminderMinutes`가 null이면 없음) | `transparent` |

  - 모든 일정: `reminders.useDefault=false`, `status=confirmed`(지워졌던 일정을 되살리기 위해).
  - 하루 요약은 블록 시작의 지역 날짜(소유자 시간대)로 묶는다. 시작 = 그날의 하루 시작 시각(가용 시간의 `dayStartLocal`, DST 모호성은 "compatible")과 그날 첫 블록 시작 중 이른 쪽. 블록은 시작 시각, 다음 id 순으로 정렬한다.
  - 하루 요약은 `exportBlocks`가 꺼져 있어도 블록을 근거로 만들어진다.
  - 일정 id는 Calendar API가 허용하는 base32hex(a–v, 0–9, 5..1,024자)이고 결정적이다.
  - `fingerprint` = (캘린더 id + 일정 본문)의 정렬된 키 JSON(`canonicalJson`)의 SHA-256 hex.
  - `endsAt` = 일정 끝. 반복 약속은 null(기한 만료로 퇴역하지 않음).
- **밀어 넣기(멱등)**:
  1. 매핑(`google_export_mapping`)이 같은 캘린더에 있고 fingerprint가 같으면 건너뛴다(쓰기 없음).
  2. 쓰기 예산: 실행당 300회(`maxExportWrites`). 생성·수정·삭제가 함께 쓰고, 다 쓰면 남은 것은 다음 실행으로 넘긴다(오류로 기록하지 않음).
  3. 매핑이 같은 캘린더에 있으면 `events.patch`. 404/410이면 매핑을 지우고 생성으로 넘어간다.
  4. 결정적 id로 `events.insert`. 404면 캘린더가 사라진 것(사용자가 구글에서 지움): 캘린더 id와 매핑을 모두 비우고 이번 내보내기를 끝낸다. 다음 실행이 캘린더를 새로 만든다.
  5. 409 `duplicate`(매핑을 잃었거나, 구글이 "취소됨"으로 보관한 예전 일정)면 그 id로 `patch`해 되살린다.
  6. 그것도 404/410이면 id 없이 `insert`(구글이 id를 정함; 네트워크 재시도 없음).
  - 성공할 때마다 매핑을 upsert한다(종류 + 로컬 키 → 구글 일정 id, fingerprint, `endsAt`).
  - 구글이 일정 하나를 거절하면(`rejected`, 예: 지원하지 않는 RRULE) `google_rejected`를 기록하고 계속한다. 다른 오류는 내보내기 단계를 실패시킨다.
- **지우기**: 원하는 목록에 없는 매핑마다
  - 다른 캘린더의 매핑이면 매핑만 지운다.
  - `endsAt`이 창 시작(지금 − 1일)보다 이르면 매핑만 지운다. 지난 일정은 폰에 남긴다.
  - 그 밖에는(예산 안에서) `events.delete`(404/410은 무시) 뒤 매핑 삭제.
- **이식 시 주의**:
  - 일정 id 규칙, fingerprint 입력(캘린더 id 포함, 키 정렬), "insert → duplicate면 patch" 복구 순서가 중복 일정이 생기지 않는 이유다.
  - 쓰기 예산 때문에 큰 변경은 여러 실행에 걸쳐 반영된다.
  - 운영 관찰(FU-106, 보류): 가져오기는 되는데 내보낸 일정이 폰에 안 보인 사례가 있었다. 서버 오류 기록은 없었고, 폰의 캘린더 앱에서 새 "OhMyDate" 캘린더의 동기화가 꺼져 있던 것으로 추정한다.

### 8.11 상태 조회, 설정 변경, 연결 해제
- **위치**: `google-calendar-service.ts`(`status`, `updateSettings`, `disconnect`), `google-integration.ts`(`NotConfiguredGoogleIntegration`, `DEFAULT_GOOGLE_SETTINGS`, `googleStateConflict`, `fixedRedirectLocation`, `validateDayEventRange`), 라우트는 `routes.ts`
- **상태 조회(`getGoogleIntegration`)**: 언제나 200(설정 안 됨이어도).
  - 연결 행이 없으면 `disconnected`, 기본 설정, 버전 1.
  - `calendars`: 마지막으로 읽은 목록에서 내보내기 캘린더를 뺀 것. `disconnected`이면 빈 배열.
  - `importAvailable`: `connected`이고 읽기 scope 둘이 다 있음. `exportAvailable`: `connected`이고 `calendar.app.created`가 있음.
  - `exportCalendarName`: 캘린더가 있으면 "OhMyDate", 없으면 null.
  - 그 밖에 `settings`, `lastSyncAt`, `lastError`, `version`.
  - ETag는 연결 버전 `W/"<n>"`이고 `Cache-Control: private, no-store`. `connected`일 때는 동기화가 버전을 올리지 않고 `lastSyncAt` 등을 바꾸므로 304를 주지 않고 항상 200이다. 다른 상태에서는 `If-None-Match`가 맞으면 304.
- **설정 변경(`updateGoogleIntegrationSettings`, PUT, 전체 교체)**: `connected`와 `needs_reauth`에서 허용. 한 트랜잭션에서:
  1. 연결 행을 잠근다.
  2. 버전이 다르면 412.
  3. `selectedCalendarIds`에 모르는 id가 있으면 422(`/selectedCalendarIds/<i>`).
  4. 선택이 바뀌는 캘린더 행만 바꾸고(행 버전 +1), 설정 JSON을 바꾸고, 연결 버전 +1.
  
  그 뒤 전체 동기화를 디바운스로 예약하고 새 상태를 돌려준다. `needs_reauth`에서는 예약된 실행이 건너뛰어진다.
- **연결 해제(`disconnectGoogleIntegration`, DELETE, `removeExported` 기본 true)**: `connected`와 `needs_reauth`에서 허용. 버전은 소유자 큐에 들어가기 전과 안에서 두 번 확인한다(412).
  1. 대기 넛지를 취소하고 돌고 있는 실행을 abort한 뒤, 그 소유자 큐에서 차례를 기다린다.
  2. 구글 쪽 정리는 모두 합쳐 15초 한도, 실패해도 계속한다.
     - 토큰을 풀 수 있고 `removeExported`이며 캘린더가 있으면, access token을 새로 받아 `calendars.delete`. 404/410은 "이미 없음".
     - 토큰을 풀 수 있으면 refresh token 폐기(`/revoke`).
  3. 로컬 정리(한 트랜잭션, 버전 CAS):
     - 상태 `disconnected`, 토큰·키 id·scope·내보내기 캘린더 id·`last_error`를 비우고 버전 +1.
     - 캘린더 목록 행과 모든 내보내기 매핑 삭제.
     - 가져온 약속·하루 일정 소프트 삭제. 약속이 지워졌으면 가용 시간 버전 +1.
  4. 메모리의 access token 삭제. 정리 단계 중 실패나 건너뜀이 있으면 닫힌 단계 이름만 경고 로그.
  - 설정과 `lastSyncAt`은 남는다(다시 연결할 때 이어서 쓰려고).
- **설정 안 됨(`NotConfiguredGoogleIntegration`)**:
  - 상태는 `not_configured`, 기본 설정, 버전 1.
  - 연결·설정·동기화·해제는 409 `illegal_transition`(설명에 필요한 환경 변수 이름).
  - 콜백은 언제나 `error`로, 출처 없이 `/settings/calendar?google=error`로 보낸다.
  - 넛지는 아무것도 하지 않는다.
- **실패 요약**: 허용되지 않는 상태 → 409 `illegal_transition`. 버전 → 412 `version_conflict`. 모르는 캘린더 id·하루 일정 범위 → 422 `validation_failed`. 즉시 동기화의 구글 불통·한도·실행 한도 → 503 `provider_unavailable`. 그 밖의 헤더 규칙(428 등)은 §2.

### 8.12 구글 HTTP 어댑터
- **위치**: `services/api/src/adapters/google-http.ts`(`GoogleHttpClient`, `GoogleOAuthPort`와 `GoogleCalendarPort`를 함께 구현)
- **책임**: 구글로 나가는 모든 HTTP. Node 내장 `fetch`만 쓰고 구글 SDK는 쓰지 않는다. 호출하는 호스트는 `oauth2.googleapis.com`(토큰 `/token`, 폐기 `/revoke`)과 `www.googleapis.com/calendar/v3`뿐이다. 동의 화면은 브라우저가 연다.
- **기능**:
  - 코드 교환, 토큰 갱신, 폐기(토큰은 URL이 아니라 폼 본문으로).
  - `calendarList.list`, `events.list`, `calendars.insert`/`delete`, `events.insert`/`patch`/`delete`.
- **규칙**:
  - 시도마다 10초 타임아웃, 최대 3회 시도.
  - 재시도 대상: 429, 5xx, 403의 `rateLimitExceeded`/`userRateLimitExceeded`, 네트워크 오류.
  - 백오프는 500ms × 2^(시도−1) × (1 + 난수), 최대 8초. `Retry-After`(초)가 있으면 그 값을 따르되 8초를 넘지 않는다.
  - `calendars.insert`는 한 번만 시도한다(어떤 오류든 재시도 안 함). id 없는 `events.insert`는 네트워크 오류 때 재시도하지 않는다.
  - 리디렉트는 따르지 않는다(`redirect: error`).
  - 응답은 페이지 모양을 검사한다: `items`가 없으면 빈 쪽, 배열이 아니면 `rejected`(`malformed_response`). 쓰기 응답에 id가 없어도 `rejected`. 토큰 응답에 access token이 없으면 `rejected`.
- **오류 분류(`GoogleApiError.kind`)와 `lastError` 코드**:

| 응답 | kind | `lastError` 코드 |
|---|---|---|
| OAuth 엔드포인트의 `invalid_grant`/`invalid_token`(또는 저장 토큰 복호 실패) | `auth_revoked` | `auth_revoked` |
| 401 | `unauthorized` | `google_rejected` |
| 429, 403 + 한도 이유 | `rate_limited` | `rate_limited` |
| 5xx, 네트워크 오류 | `unavailable` | `google_unavailable` |
| 신호로 중단 | `aborted` | `google_unavailable`(실행 한도가 지났으면 `run_deadline`) |
| 404 / 410 / 409 + `duplicate` | `not_found` / `gone` / `duplicate` | `google_rejected` |
| 그 밖의 4xx, 잘못된 응답 | `rejected` | `google_rejected` |
| 구글 오류가 아닌 예외 | — | `internal_error` |

  `too_many_events`는 어댑터가 아니라 서비스가 쪽 수 한도로 기록한다.
- **로그·오류 문구**: 동작 이름, kind, HTTP 상태, 구글의 닫힌 `reason` 토큰(정규식으로 검사)만 담는다. 토큰·응답 본문·구글 메시지·일정 제목은 담지 않는다.

### 8.13 구글 저장소
- **위치**: `services/api/src/adapters/pg-google-calendar-store.ts`, 마이그레이션 `0016_google_calendar.sql`
- **데이터**(정의는 §4):
  - `google_calendar_connection`: 소유자당 한 행, 해제 뒤에도 남아 버전이 단조 증가한다.
    - 상태, 봉투, 키 id, 허용 scope, 내보내기 캘린더 id, 설정 JSON, `last_sync_at`, `last_error`(닫힌 7개 값), 버전.
    - CHECK: `disconnected` ⇔ 봉투 없음. 봉투 있음 ⇔ 키 id 있음.
  - `google_calendar`: 마지막으로 읽은 캘린더 목록과 선택 여부. 소유자 + 구글 id 고유.
  - `calendar_day_event`: 종일 일정. 끝 날짜는 배타적이고 시작보다 커야 한다. 살아 있는 행의 외부 참조가 고유.
  - `google_export_mapping`: 종류(`block`/`commitment`/`summary`) + 로컬 키 → 구글 캘린더·일정 id, fingerprint(sha256 hex), `ends_at`. 로컬 키 고유, 구글 일정 고유.
  - `commitment_event` 확장: 출처에 `google` 추가, 외부 참조 세 열. `google`이면 참조 필수이고 `rrule`은 null(회차별 행). 아니면 참조 열이 모두 null. 살아 있는 가져온 행의 (소유자, 캘린더, 일정)이 고유.
- **연결 버전을 올리는 쓰기**: `saveGrant`, `markNeedsReauth`, `updateSettings`, `setExportCalendar`, `disconnect`, 캘린더 목록의 구성원 변화.
- **올리지 않는 쓰기**: `recordSync`, 캘린더 이름 변경, 매핑 변경.
- **가용 시간 버전을 올리는 쓰기**: 약속 변경이 있는 `applyCommitmentChanges`(트랜잭션당 한 번), 약속을 하나라도 지운 `removeImportsOutside`/`removeAllImports`/`disconnect`.
- **이식 시 주의**:
  - 계약의 `GoogleIntegration.calendars`는 최대 250개인데, 가져오기는 4쪽(최대 1,000개)까지 목록을 받는다. 250개를 넘을 때의 응답은 확인하지 않았다.
  - 시각은 모두 주입된 시계에서 온다(SQL 기본값을 쓰지 않음).
  - 소유자 격리는 모든 쿼리의 `owner_id` 조건과 (id, owner_id) 복합 외래 키로 지킨다.

---

## 9. 두 번째 구현(Rust 코어)의 현재 상태와 이식 안내

### 9.1 Rust 코어가 지금 갖고 있는 것
- **위치**: `core/` (Cargo 워크스페이스), 검사 하네스 `tests-core/`, 계획 문서 `docs/blueprint/15-DESKTOP-RUST-CORE.md`, 결정 기록 ADR-025(`docs/blueprint/13-ADR.md`), 패리티 원장 `core/PARITY.md`.
- **목적**: 같은 HTTP 계약(`packages/contracts/openapi.json`)을 Rust + SQLite로 서빙해 TypeScript 서버(§2–§8)와 Vikunja·PostgreSQL을 대체한다. TypeScript 서버는 전환 전까지 기준 구현이며 기능이 동결되어 있다(결함 수정만).
- **크레이트와 의존 방향**: `server → app → {store, scheduler, recurrence} → domain`. 의존 방향이 곧 경계 규칙이다.
  - `domain`: 표준 라이브러리만. id(UUIDv7), 시각(UTC 밀리초), 도메인 오류.
  - `scheduler`: §5의 스케줄러를 옮긴 순수 크레이트. TypeScript 구현과 출력이 **바이트 단위로 같다**(오라클 4,020건, 불일치 0).
  - `recurrence`: §5의 반복 전개(`rrule.ts`)를 옮긴 순수 크레이트. 기준 구현과 발생 단위로 같다(대조 약 42만 발생, 불일치 0).
  - `store`: SQLite의 SQL과 엔터티. 마이그레이션 `0001_core`, `0002_owner_llm`, `0003_availability`, `0004_commitments`.
  - `app`: 유스케이스. 규칙 검사와 쓰기를 한 트랜잭션에서 한다.
  - `server`: HTTP. 경로·헤더 규칙·요청 검증을 계약 파일에서 읽어 만든다(계약에 없는 경로를 만들 수 없다).
- **서빙하는 operation (19개)**: `getMe`, `updateMySettings`, `listProjects`, `createProject`, `updateProject`, `listTasks`, `createTask`, `getTask`, `updateTask`, `completeTask`, `deleteTask`, `createTaskDependency`, `getAvailability`, `putAvailability`, `listCommitments`, `createCommitment`, `updateCommitment`, `deleteCommitment`, `listCalendarDayEvents`(지금은 항상 빈 목록). 나머지는 501("아직 옮기지 않음")로 답한다.
- **일부러 서빙하지 않는 것**: `login`, `logout`, `createPushSubscription`, `deletePushSubscription` → 404. 로그인 대신 실행 토큰을 쓴다.
- **인증 모델(데스크톱용으로 설계됨)**: 127.0.0.1의 임의 포트 + 실행마다 새로 만든 256비트 토큰. 셸이 `/__boot?token=…`을 열면 코어가 `HttpOnly; SameSite=Strict` 쿠키를 준다(`Secure` 없음 — WebKit 웹뷰가 `http://127.0.0.1`의 `Secure` 쿠키를 저장하지 않기 때문). Host 검사(DNS rebinding 차단), 변경 요청의 Origin 검사. 빌드된 웹을 같은 출처로 서빙할 수 있다(`--web-dir`, CSP 포함).
- **방향 변경(2026-11-16)**: 사용자가 "노트북을 꺼도 폰과 다른 기기에서 연동"을 원해, 실사용 서버는 항상 켜진 클라우드 VM으로 옮겨졌다(지금은 TypeScript 스택). Rust 코어도 데스크톱 전용(루프백·로그인 없음)이 아니라 **서버로도 도는 방식**(서비스 실행, 여러 기기의 로그인, 0600 파일의 비밀, 백업)이 필요하다. 계획 문서 15는 아직 이 변경을 반영하지 않았다.
- **남은 단계**: 계획 API(RC-40), 오늘·세션·알림(RC-50), 다시 맞추기·추정(RC-60), LLM 크레이트(RC-70a)와 연결(RC-70b), 노트(RC-80), 구글(RC-90), 셸(RC-100a/b), 데이터 가져오기와 전환(RC-110a/b). 각 단계의 범위·수용 기준은 15 §10.

### 9.2 이식할 때 꼭 지킬 것 (제품의 성질)
아래는 저장소나 언어와 상관없이 제품이 기대는 성질이다. 이것이 깨지면 웹 클라이언트가 오동작한다.
1. **계약이 곧 인터페이스다**: 경로·메서드·헤더·스키마·선언된 상태 코드·문제 `code`(§3). 웹은 생성된 타입으로 이 계약에만 기댄다.
2. **낙관적 동시성**: 바꾸는 요청은 `If-Match`로 읽은 버전을 가리키고, 낡으면 412(§2). 계획 승인은 가용 시간 버전(`W/"availability:<n>"`)을 가리킨다 — 가용 시간이나 약속을 바꾸는 모든 쓰기가 그 버전을 같은 트랜잭션에서 올려야 낡은 계획의 승인을 막을 수 있다(§5).
3. **멱등**: 바꾸는 요청은 `Idempotency-Key`를 가진다. 같은 키 + 같은 본문은 첫 응답을 그대로 돌려주고 한 번만 쓴다. 같은 키 + 다른 본문은 422(§2).
4. **소유자 격리**: 다른 소유자의 id는 "없음"(404)으로 답하고, 존재 여부를 흘리지 않는다(§2, §4).
5. **결정론**: 스케줄러는 같은 입력(시드 포함)에 같은 출력을 낸다. 안정 정렬, UTF-16 문자열 순서, JavaScript식 수 표기, `Math.round`식 반올림까지 같아야 한다(§5). 반복 전개도 같은 입력에 같은 발생을 낸다.
6. **AI 결과는 제안이다**: LLM 출력은 스키마 검증을 거쳐 제안으로만 저장되고, 사용자가 승인해야 실제 데이터가 된다. 동의·예산·취소 규칙을 지킨다(§7).
7. **시간**: 저장은 UTC 순간 + IANA 시간대 이름. "오늘", 날짜만 있는 마감, 반복 규칙은 소유자의 시간대로 계산한다. 시계는 주입한다(테스트가 시계를 옮긴다).
8. **로그와 비밀**: 사용자 글(제목·본문·노트·프롬프트)·토큰·비밀은 로그에 남기지 않는다. 비밀은 파일 경로로만 읽는다(§2).

### 9.3 무엇을 먼저, 무엇을 버려도 되나
- **순수해서 그대로 옮기기 쉬운 것**: `packages/domain`(타입·시간·DAG), `packages/scheduler`, `application/rrule.ts`, `packages/llm`의 마스킹·예산·구조화 호출(§7). I/O가 없어 다른 프로그램에 붙여도 그대로 돈다.
- **저장소에 따라 갈아 끼우는 것**: 각 `adapters/pg-*.ts`는 포트(`application/*-ports.ts`, `packages/domain/src/ports.ts`) 하나를 PostgreSQL로 구현한 것이다. 새 프로그램의 저장소로 같은 포트를 구현하면 서비스 코드는 그대로 쓸 수 있다.
- **Vikunja 때문에만 있는 것**: `packages/provider-vikunja`, `adapters/vikunja/*`(매핑 저장소, 플래너 전용 필드 저장소, 변경 기록, 조정 작업, 소유자별 Vikunja 계정·토큰). 작업·프로젝트를 자기 저장소에 두는 프로그램에서는 필요 없다. 다만 그 어댑터가 지키는 공통 규칙(인박스, 버전, 소프트 삭제, 변경 피드)은 `packages/testkit`의 계약 테스트가 정의하므로 새 저장소도 그 테스트를 통과해야 한다(§4).
- **테스트 대역**: `adapters/fake-*`, `scripted-fake-llm.ts`, `packages/llm`의 FakeLlm. 운영에 쓰지 않는다. 테스트와 모의 모드에서만 쓴다(§7).

### 9.4 이식을 검증하는 도구 (패키지에 함께 있음)
- **계약 패리티 하네스** `tests-core/`: operation마다 정상 요청, 401, 다른 출처 403, `If-Match` 428/400/412, `Idempotency-Key` 400·재생·422, 304, 스키마 밖 입력 400, 없는 id 404를 자동으로 돌린다. 새 구현이 같은 계약을 지키는지 실제 프로세스를 띄워 본다.
- **스케줄러 오라클**: TypeScript 스케줄러로 입력·출력 팩을 만들고(`core:oracle`, `core:diff`) 새 구현과 층별로 대조한다. 불일치를 최소 입력으로 줄이는 도구(`core:shrink`)가 있다.
- **반복 전개 오라클**: 같은 방식(`core:rrule-oracle`, `core:rrule-diff`).
- **스키마 판정 대조** `core:schema-diff`: 계약 스키마마다 표본을 만들어 두 검증기의 판정이 갈리는 곳을 찾는다.
- **패리티 원장** `core/PARITY.md`: TypeScript 테스트 파일마다 "옮김 / 대체 / 해당 없음 / 아직"을 적고, 빠지면 검사가 실패한다(지금 214개 파일 중 옮김 34, 대체 15, 해당 없음 77, 아직 88).
- **E2E**: 같은 Playwright 시나리오를 두 백엔드에 돌린다(`e2e`, `e2e:core`).

### 9.5 알려진 공백과 결함 (기록된 후속 항목)
서버 쪽에 해당하는 것만 적는다. 번호는 `docs/orchestration/FOLLOW-UPS.md`.
- **계약 공백**: 인테이크 세션·계획의 목록 조회가 없다. 세션 목록에 기간 조건·집계가 없다. 추정 프로필에 요일·시간대별 값이 없다(FU-108). 보관된 프로젝트를 볼 방법, 작업 일괄 이동, "열린 것만" 한 번에 읽기, 캔버스 위치 저장, "계획된 블록 있음" 표시가 없다(FU-111). 한 줄이 할 일인지 약속인지 가리는 하나의 판독기가 없다(FU-110). 표시 이름 필드가 없다(FU-115).
- **동시성**: 두 기기에서 동시에 폴더 넣기·없애기를 하면 보관된 폴더에 할 일이 남을 수 있다. 서버가 "비어 있지 않으면 보관 거부"로 막아야 한다(FU-113).
- **반복 전개**: 시간대가 하루를 통째로 건너뛴 날(예: 2011-12-30 Pacific/Apia)에 같은 순간을 두 번 돌려주고 COUNT를 두 번 쓴다(FU-114). 기준 구현의 동작이라 Rust도 일부러 같게 옮겼다.
- **입력 검증으로 500이 나는 경우**(코드 읽기로 찾음, 실행 확인은 안 됨): 끝이 시작보다 앞선 가용 시간 창, 제목·규칙의 NUL 문자, uuid가 아닌 커서(FU-114). Rust 코어는 이것들을 422로 답한다.
- **Vikunja 어댑터**: 보관된 프로젝트 안의 작업 쓰기 거부를 503으로 보고한다(FU-109).
- **구글 연동**: 한 단계 전체가 실패해도 `lastSyncAt`이 움직이는 등 낮은 등급의 항목들(FU-103, FU-104), 폰에서 내보낸 캘린더가 안 보이는 관찰(FU-106).
- **스케줄러**: 도달할 수 없는 설명 코드 하나와 테스트 공백 하나(FU-107).

### 9.6 코드가 예상·설계와 다르게 동작하는 곳 (요약)
각 장에서 찾은 것을 모았다. 새 구현에서 그대로 옮길지, 고칠지 정할 목록이다. "그대로"는 웹 클라이언트가 그 동작에 기대고 있어 바꾸면 화면이 달라지는 것이다.

| 영역 | 지금의 동작 | 이식할 때 | 장 |
|---|---|---|---|
| 로그인 | 서버의 세션 만료는 쓸 때마다 늘어나지만 쿠키의 `Max-Age`는 갱신되지 않는다. 그래서 브라우저는 로그인 14일 뒤 쿠키를 버린다 | 고칠 것(쿠키도 늘리기) | §2.8 |
| 설정 | `main`은 `PROVIDER=memory`로 뜨지 않는다. 쿠키 `Secure`, 세션·멱등 TTL, 로그인 횟수 제한은 환경 변수로 바꿀 수 없다 | 선택 | §2.1, §2.3 |
| 멱등 | 요청 해시에 쿼리와 `If-Match`가 들어가지 않는다. 멱등 완료가 유스케이스와 같은 트랜잭션이 아니어서, 그 사이 프로세스가 죽으면 키가 24시간 `pending`(409)으로 남는다 | 한 트랜잭션으로 고칠 것(저장소가 하나면 가능) | §2.5 |
| 정리되지 않는 테이블 | `outbox_event`는 쓰기만 하고 읽는 곳이 없다. `idempotency_record`·`outbox_event`·`export_job` 행은 지우는 작업이 없다 | 고칠 것 | §2.10, §4.15 |
| 잘못된 요청 본문 | JSON이 깨졌거나 JSON이 아니거나 1 MiB를 넘는 본문이 400이 아니라 500이 된다(코드 읽기로 판단) | 고칠 것(400) | §2.6 |
| 내보내기 | 요청 안에서 바로 만들고도 202로 답한다. 결과는 zip이 아니라 JSON 파일 하나다. 내려받기 주소는 서명된 링크가 아니라 세션 쿠키가 필요한 주소다(`?download=1`, 계약에 없는 쿼리). Vikunja 모드에서 할 일·폴더는 플래너의 캐시 행만 들어간다 | 계약과 함께 정리 | §2.11, §3.12 |
| 플래너의 작업 캐시 | 계획·다시 맞추기·인테이크 승인 때 만드는 `task`·`project` 캐시 행을 갱신하는 코드가 없다. 그런데 계획·오늘은 그 행의 `status_cache`·`deleted_at`으로 작업을 거르고, 구글 내보내기는 `title_cache`를 제목으로 쓴다. 한 번도 계획에 들어간 적 없는 작업으로 집중 세션을 시작하면 FK 실패로 422가 난다 | 작업 저장소가 하나가 되면 사라진다 | §4.12 |
| 쓰지 않는 스키마 | 읽지 않는 테이블 7개, 쓰지 않는 열 몇 개(`user.llm_consent` 등) | 버려도 된다 | §4.15 |
| Vikunja 쪽에서 옮긴 작업 | Vikunja 화면에서 작업을 플래너가 모르는 프로젝트로 옮기면 작업 목록 전체가 404가 될 수 있다(코드 읽기로 판단) | Vikunja를 버리면 사라진다 | §4.11 |
| 일정안 | 불가능한 후보도 `feasible=false`로 돌려준다. 국소 개선은 블록을 ±30/±60분 옮기는 것뿐이다(설계 문서의 "교환·병합" 없음). 스케줄러 입력의 `earliestStartAt`·`bufferBeforeDueMin`·`preferredWindows`는 API가 채우지 않는다 | 그대로(결정론 대조 대상) | §5.3, §5.7 |
| 계획 상태 | `superseded`가 설정되는 곳이 없어 `active` 계획이 여럿일 수 있다. 확정은 `audit_event`를 쓰지 않는다(블록 잠금·해제만 쓴다) | 고칠 것 | §5.13, §5.14 |
| 가용 시간 검사 | 주간 창의 시작 ≥ 끝은 테이블 제약 위반으로 500, 날짜 예외의 시작 ≥ 끝은 저장된 뒤 다음 생성에서 `input_rejected` 후보가 된다 | 고칠 것(422) | §5.15 |
| 오늘 | 오늘 제안은 계획이 마지막으로 생성될 때의 가용 시간 버전을 기록한다. 그래서 가용 시간이나 약속을 한 번 바꾼 뒤에는 오늘 제안의 승인이 늘 412가 된다. `acceptToday`는 아무것도 저장하지 않는다. 줄이기는 시작을 두고 끝만 당긴다. 옮기기에서 `toDate`를 빼도 날짜를 제한하지 않는다 | 412는 고칠 것, 나머지는 계약 설명과 맞출 것 | §6.2, §6.8 |
| 집중 세션 | 오래 `active`로 남은 집중 세션을 정리하는 작업이 없다. `abandoned` 상태는 설정되지 않는다(`session-sweep-job`은 로그인 세션 정리다) | 고칠 것 | §6.3, §6.4 |
| 알림 | 서버가 만드는 알림은 블록 10분 전과 다시 맞추기 제안 두 종류뿐이다. 아침 요약은 없다. 웹 푸시는 구독을 암호화해 저장만 하고 보내지 않는다. 놓친 알림을 따라잡거나 합치지 않는다 | 기능 추가 대상 | §6.5 |
| 다시 맞추기 | 하루 한도는 승인·거절·만료·대체된 것과 사용자 요청까지 모두 센다. 자동 감지는 Vikunja + PostgreSQL 구성에서만 돈다 | 선택 | §6.7 |
| AI 프롬프트 | `replan_explanation`, `questions`, `layout_suggestion` 프롬프트는 있지만 제품에서 부르지 않는다. 인테이크 질문은 정해진 규칙으로 만들고, 다시 맞추기 설명은 스케줄러의 문장이다 | 선택 | §7.1 |
| AI 기타 | 개인정보 가리기는 되돌리지 않는 한 방향이다. 동의는 사용자 설정 JSON의 `llm.consent`에 있다. 기본 설정은 가짜 LLM이라 수동 모드로 돈다. 예산의 하루·달은 UTC 기준이다. 템플릿을 만드는 서버 코드가 없어 템플릿은 읽기 전용이다 | 예산 경계는 소유자 시간대로 고칠 것 | §7.6, §7.7, §7.19 |
| 노트 | AI 사용 기록의 `stale`은 본문 해시가 아니라 버전으로 계산한다(링크만 바꿔도 `stale`) | 선택 | §8.3 |
| 구글 | 증분 동기화 토큰을 쓰지 않고 매번 시간 범위 전체를 다시 읽는다(의도된 설계). 내보내는 블록은 상태와 계획 삭제 여부로 거른다. 캘린더 목록은 응답 스키마가 250개까지인데 가져오기는 1,000개까지 받는다 | 그대로 / 상한 정리 | §8.8–§8.10 |
| 반복 전개 | 시간대가 하루를 통째로 건너뛴 날에 같은 순간을 두 번 돌려준다 | 기준 구현과 함께 고칠지 결정 | §5.17, §9.5 |

---

## 10. 용어집 (화면의 말 ↔ 코드의 이름)

| 화면·제품의 말 | 코드·계약의 이름 | 뜻 |
|---|---|---|
| 소유자 | `owner`, `ownerId`, `user` | 데이터의 주인. 모든 행·요청이 한 소유자에 묶인다. 지금은 한 사람이 쓰지만 서버는 여러 소유자를 격리한다 |
| 할 일 | `task` | 해야 할 일 하나. 제목·마감·추정 시간·상태·의존 관계를 가진다 |
| 폴더 | `project` | 할 일의 묶음. 화면은 "폴더", 계약과 코드는 "프로젝트" |
| 인박스 (폴더 밖) | `project.kind = inbox` | 소유자마다 하나 있는 기본 프로젝트. 보관(삭제)할 수 없다 |
| 담기 | `createTask`, `parseTasks`, `parseCommitments` | 말로 적은 것을 할 일·약속 초안으로 읽고, 확인하면 만든다 |
| 목표 | `goal` | 계획 세우기가 만든 큰 일. 단계(할 일)들을 묶는다 |
| 계획 세우기 | `intake session` | 목표 → 질문 → 단계 초안 → 승인으로 가는 대화형 흐름 |
| 템플릿 | `task template` | 일의 종류별 기본 단계·시간 |
| 계획 / 일정안 | `plan` / `plan candidate` | 할 일을 시간표에 놓은 안. 계획 하나에 정책이 다른 일정안 세 개 |
| 확정 | `approvePlanCandidate` | 일정안 하나를 골라 블록으로 굳힌다 |
| 블록 | `schedule block` | 확정된 시간 칸. 잠글 수 있다(`lock`) |
| 가용 시간 | `availability` (주간 창 + 날짜 예외) | 일할 수 있는 시간. 바뀔 때마다 `availability` 버전이 올라간다 |
| 약속 | `commitment` | 고정된 일정. 반복 규칙(RRULE) 가능. 구글에서 온 것은 읽기 전용 |
| 종일 일정 | `calendar day event` | 구글의 종일 일정. 표시만 하고 시간을 막지 않는다 |
| 오늘 | `today` | 소유자 시간대의 오늘에 놓인 블록·약속·마감과 그 처리(수락·줄이기·옮기기) |
| 집중 / 집중 세션 | `work session` | 타이머로 재는 작업 시간. 시작·일시정지·재개·완료 |
| 회고 | `session review` | 세션이 끝난 뒤의 한 번 누르는 평가(잘 됨/보통/막힘 + 이유) |
| 추정 학습 | `estimation profile` | 실제 걸린 시간 ÷ 예상 시간의 학습값 |
| 다시 맞추기 | `replan proposal` | 일정이 어긋났을 때 서버가 내는 새 일정 제안(전 → 후) |
| 알림 | `notification`, `push subscription` | 앱 안 알림 목록(블록 10분 전, 다시 맞추기 제안). 웹 푸시 구독은 저장만 하고 아직 보내지 않는다(§6) |
| 노트 | `document` | 계획의 근거가 되는 Markdown 글. AI에 쓸지 노트마다 정한다(`llmAllowed`) |
| 내보내기 | `export` | 소유자 데이터 전체를 파일로 내려받기 |
| 구글 캘린더 연동 | `google integration` | 구글 일정 가져오기(시간 있는 일정 → 약속, 종일 일정 → 표시용)와 앱이 만든 캘린더로 내보내기(§8) |
| AI 동의 | 사용자 설정의 `llm.consent` (응답의 `user.llm`) | 무엇이 AI로 나가는지 보고 사용자가 동의했는지(§7) |

