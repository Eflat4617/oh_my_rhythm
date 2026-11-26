//! Exercise Client::get/attempt with DNS and wire responses replaced in memory.
//! No live school traffic; the injected connection failure is not native TLS
//! handshake evidence. R46/native compatibility still needs a platform live run.
use super::*;
use std::{collections::VecDeque, sync::Mutex as StdMutex};

enum Reply {
    Http(u16),
    ConnectionFailure,
    Pending,
    /// A 200 whose body arrives as `chunks` blocks of `CHUNK` bytes, one
    /// every `every`.
    Trickle {
        chunks: usize,
        every: Duration,
    },
}

static CHUNK: [u8; 64 * 1024] = [b'a'; 64 * 1024];

struct Trickle {
    left: usize,
    every: Duration,
    sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl http_body::Body for Trickle {
    type Data = &'static [u8];
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<http_body::Frame<Self::Data>, Self::Error>>> {
        if self.left == 0 {
            return std::task::Poll::Ready(None);
        }
        std::task::ready!(self.sleep.as_mut().poll(cx));
        self.left -= 1;
        let next = tokio::time::Instant::now() + self.every;
        self.sleep.as_mut().reset(next);
        std::task::Poll::Ready(Some(Ok(http_body::Frame::data(&CHUNK[..]))))
    }
}

pub(super) struct Script {
    addresses: Vec<SocketAddr>,
    lookups: StdMutex<Vec<(String, u16)>>,
    requests: StdMutex<Vec<reqwest::Request>>,
    replies: StdMutex<VecDeque<Reply>>,
}

impl Script {
    fn client(addresses: Vec<SocketAddr>, replies: Vec<Reply>) -> (Client, Arc<Self>) {
        let script = Arc::new(Self {
            addresses,
            lookups: StdMutex::new(Vec::new()),
            requests: StdMutex::new(Vec::new()),
            replies: StdMutex::new(replies.into()),
        });
        let mut client = Client::new(TEST_AGENT).unwrap();
        client.test_io = Some(script.clone());
        (client, script)
    }

    pub(super) fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, Failure> {
        self.lookups.lock().unwrap().push((host.into(), port));
        Ok(self.addresses.clone())
    }

    pub(super) async fn send(
        &self,
        request: reqwest::RequestBuilder,
    ) -> Result<reqwest::Response, Failure> {
        self.requests.lock().unwrap().push(request.build().unwrap());
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("Client made an unexpected extra attempt");
        match reply {
            Reply::Http(status) => Ok(http::Response::builder()
                .status(status)
                .header("Location", "/SEAT/roomview5.asp?room_no=5")
                .header("Content-Type", "text/html; charset=euc-kr")
                .body("synthetic response")
                .unwrap()
                .into()),
            Reply::ConnectionFailure => Err(Failure::Retry(CONNECTION_FAILED.into())),
            Reply::Pending => std::future::pending().await,
            Reply::Trickle { chunks, every } => Ok(http::Response::builder()
                .status(200)
                .header("Content-Type", "text/html")
                .body(reqwest::Body::wrap(Trickle {
                    left: chunks,
                    every,
                    sleep: Box::pin(tokio::time::sleep(every)),
                }))
                .unwrap()
                .into()),
        }
    }

    fn assert_one_request(&self, url: &Url) {
        assert_eq!(
            self.lookups.lock().unwrap().as_slice(),
            &[("libseat.sogang.ac.kr".into(), 444)]
        );
        let requests = self.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].url(), url);
        assert_eq!(requests[0].headers()[header::CACHE_CONTROL], "no-cache");
    }
}

fn public_addresses() -> Vec<SocketAddr> {
    vec!["8.8.8.8:444".parse().unwrap()]
}

fn status_url() -> Url {
    Url::parse(crate::studium::STATUS_URL).unwrap()
}

async fn get(client: &Client, url: &Url) -> Result<Fetch, FetchError> {
    client
        .get(url, None, 1024, &AtomicBool::new(false), Access::Studium)
        .await
}

#[tokio::test]
async fn studium_client_makes_one_attempt_on_retriable_http_or_connection_failure() {
    for reply in [
        Reply::ConnectionFailure,
        Reply::Http(408),
        Reply::Http(500),
        Reply::Http(503),
    ] {
        let (client, script) = Script::client(public_addresses(), vec![reply]);
        assert!(get(&client, &status_url()).await.is_err());
        script.assert_one_request(&status_url());
    }
}

#[tokio::test]
async fn studium_client_refuses_each_redirect_without_a_second_request() {
    for status in [301, 302, 303, 307, 308] {
        let (client, script) = Script::client(public_addresses(), vec![Reply::Http(status)]);
        assert!(get(&client, &status_url())
            .await
            .unwrap_err()
            .message
            .contains("이동 응답을 거부"));
        script.assert_one_request(&status_url());
    }
}

#[tokio::test]
async fn studium_client_only_missing_robots_policies_become_empty() {
    let url = Url::parse("https://libseat.sogang.ac.kr:444/robots.txt").unwrap();
    for status in [404, 410] {
        let (client, script) = Script::client(public_addresses(), vec![Reply::Http(status)]);
        match get(&client, &url).await.unwrap() {
            Fetch::Body { bytes, mime, .. } => {
                assert!(bytes.is_empty());
                assert_eq!(mime.as_deref(), Some("text/plain"));
            }
            _ => panic!("missing robots policy must be an empty body"),
        }
        script.assert_one_request(&url);
    }
    for status in [400, 401, 403, 429, 500] {
        let (client, script) = Script::client(public_addresses(), vec![Reply::Http(status)]);
        let error = get(&client, &url).await.unwrap_err();
        assert_eq!(error.status, Some(status));
        if status == 429 {
            assert_eq!(error.message, RATE_LIMITED);
        } else {
            assert!(error.message.contains(&format!("HTTP {status}")), "{error}");
        }
        assert_eq!(error.rate_limited(), status == 429);
        assert_eq!(error.access_denied(), matches!(status, 401 | 403));
        script.assert_one_request(&url);
    }
    // A 404 page is not a missing robots policy.
    let (client, _) = Script::client(public_addresses(), vec![Reply::Http(404)]);
    assert!(get(&client, &status_url()).await.is_err());
}

#[tokio::test]
async fn studium_client_resolves_port_444_and_checks_every_dns_answer_before_send() {
    for addresses in [
        vec![],
        vec!["127.0.0.1:444".parse().unwrap()],
        vec!["[::1]:444".parse().unwrap()],
        vec![
            "8.8.8.8:444".parse().unwrap(),
            "192.168.0.1:444".parse().unwrap(),
        ],
    ] {
        let (client, script) = Script::client(addresses, vec![]);
        assert!(get(&client, &status_url())
            .await
            .unwrap_err()
            .message
            .contains("공개 인터넷 주소"));
        assert_eq!(
            script.lookups.lock().unwrap().as_slice(),
            &[("libseat.sogang.ac.kr".into(), 444)]
        );
        assert!(script.requests.lock().unwrap().is_empty());
    }
    let (client, script) = Script::client(public_addresses(), vec![Reply::Http(200)]);
    assert!(matches!(
        get(&client, &status_url()).await,
        Ok(Fetch::Body { .. })
    ));
    script.assert_one_request(&status_url());
}

#[tokio::test]
async fn studium_client_rejects_unapproved_routes_before_resolving() {
    let (client, script) = Script::client(public_addresses(), vec![]);
    for value in [
        "https://libseat.sogang.ac.kr/SEAT/domian5.asp",
        "https://libseat.sogang.ac.kr:444/SEAT/roomview5.asp?room_no=5&extra=1",
        "https://libseat.sogang.ac.kr:444/SEAT/roomview5.asp?room_no=999",
        "https://example.com:444/SEAT/domian5.asp",
    ] {
        assert!(get(&client, &Url::parse(value).unwrap()).await.is_err());
    }
    assert!(script.lookups.lock().unwrap().is_empty());
    assert!(script.requests.lock().unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn studium_client_deadline_ends_a_hung_attempt_without_retry() {
    let (client, script) = Script::client(public_addresses(), vec![Reply::Pending]);
    let started = tokio::time::Instant::now();
    assert!(get(&client, &status_url())
        .await
        .unwrap_err()
        .message
        .contains("응답 시간이 초과"));
    assert_eq!(started.elapsed(), HEADER_WAIT);
    script.assert_one_request(&status_url());
}

#[tokio::test(start_paused = true)]
async fn studium_client_cancellation_stops_a_hung_attempt_without_retry() {
    let (client, script) = Script::client(public_addresses(), vec![Reply::Pending]);
    let cancel = Arc::new(AtomicBool::new(false));
    let signal = cancel.clone();
    let task = tokio::spawn(async move {
        client
            .get(&status_url(), None, 1024, &signal, Access::Studium)
            .await
    });
    // Poll into the request before setting the cancellation flag.
    for _ in 0..10 {
        if !script.requests.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::advance(Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(script.requests.lock().unwrap().len(), 1);
    cancel.store(true, Ordering::Release);
    tokio::time::advance(Duration::from_millis(100)).await;
    assert!(task.await.unwrap().unwrap_err().message.contains("중단"));
    script.assert_one_request(&status_url());
}

async fn get_large(client: &Client, url: &Url) -> Result<Fetch, FetchError> {
    client
        .get(url, None, 4 << 20, &AtomicBool::new(false), Access::Studium)
        .await
}

#[tokio::test(start_paused = true)]
async fn a_slow_body_within_its_deadline_completes() {
    // 1.25 MB over 60 s: what the collector's runner saw on se.sogang.ac.kr,
    // past the old 20 s total timeout.
    let (client, script) = Script::client(
        public_addresses(),
        vec![Reply::Trickle {
            chunks: 20,
            every: Duration::from_secs(3),
        }],
    );
    match get_large(&client, &status_url()).await.unwrap() {
        Fetch::Body { bytes, .. } => assert_eq!(bytes.len(), 20 * CHUNK.len()),
        _ => panic!("a slow body must still arrive"),
    }
    script.assert_one_request(&status_url());
}

#[tokio::test(start_paused = true)]
async fn a_body_past_its_deadline_is_reported_as_a_timeout() {
    let (client, script) = Script::client(
        public_addresses(),
        vec![Reply::Trickle {
            // Under the byte limit, but it would take 120 s.
            chunks: 60,
            every: Duration::from_secs(2),
        }],
    );
    let started = tokio::time::Instant::now();
    let error = get_large(&client, &status_url()).await.unwrap_err();
    assert_eq!(error.message, TIMED_OUT);
    assert_eq!(started.elapsed(), BODY_WAIT);
    script.assert_one_request(&status_url());
}

#[cfg(feature = "campus")]
async fn campus_get(client: &Client, url: &Url) -> Result<Fetch, FetchError> {
    client
        .get(url, None, 4 << 20, &AtomicBool::new(false), Access::Campus)
        .await
}

/// 생활 정보's calendar page (`Access::Campus`): one retry of a server or
/// connection failure, every attempt pinned to public answers for the exact
/// host on 443, and a redirect off its two routes refused without a request.
#[cfg(feature = "campus")]
#[tokio::test(start_paused = true)]
async fn campus_client_retries_once_and_stays_on_its_routes() {
    let url = crate::campus::calendar_url(Some(1)).unwrap();
    let public = || vec!["8.8.8.8:443".parse().unwrap()];
    let resolved_only_the_school = |script: &Script, attempts: usize| {
        let lookups = script.lookups.lock().unwrap();
        assert_eq!(lookups.len(), attempts);
        assert!(lookups
            .iter()
            .all(|lookup| *lookup == ("www.sogang.ac.kr".to_string(), 443)));
        let requests = script.requests.lock().unwrap();
        assert_eq!(requests.len(), attempts);
        assert!(requests.iter().all(|request| request.url() == &url));
    };

    let (client, script) = Script::client(public(), vec![Reply::Http(503), Reply::Http(503)]);
    assert_eq!(
        campus_get(&client, &url).await.unwrap_err().status,
        Some(503)
    );
    resolved_only_the_school(&script, 2);

    let (client, script) =
        Script::client(public(), vec![Reply::ConnectionFailure, Reply::Http(200)]);
    assert!(matches!(
        campus_get(&client, &url).await,
        Ok(Fetch::Body { .. })
    ));
    resolved_only_the_school(&script, 2);

    // Refusals are not retried.
    for status in [403, 404, 429] {
        let (client, script) = Script::client(public(), vec![Reply::Http(status)]);
        assert_eq!(
            campus_get(&client, &url).await.unwrap_err().status,
            Some(status)
        );
        resolved_only_the_school(&script, 1);
    }
    // The scripted redirect points at the seat server's route, which this
    // access does not reach: refused, never requested.
    let (client, script) = Script::client(public(), vec![Reply::Http(302)]);
    assert!(campus_get(&client, &url).await.is_err());
    resolved_only_the_school(&script, 1);

    let (client, script) = Script::client(vec!["10.0.0.1:443".parse().unwrap()], vec![]);
    assert!(campus_get(&client, &url)
        .await
        .unwrap_err()
        .message
        .contains("공개 인터넷 주소"));
    assert!(script.requests.lock().unwrap().is_empty());

    let (client, script) = Script::client(public(), vec![]);
    for value in [
        "https://www.sogang.ac.kr/ko/home",
        "https://www.sogang.ac.kr/ko/academic-support/calendar?tab=99",
        "https://libseat.sogang.ac.kr:444/SEAT/domian5.asp",
    ] {
        assert!(campus_get(&client, &Url::parse(value).unwrap())
            .await
            .is_err());
    }
    assert!(script.lookups.lock().unwrap().is_empty());
}

#[cfg(feature = "campus")]
async fn campus_post(
    client: &Client,
    url: &Url,
    body: &[u8],
    access: Access,
) -> Result<Fetch, FetchError> {
    client
        .post(url, body, 256 << 10, &AtomicBool::new(false), access)
        .await
}

/// 생활 정보's 학생식당 menu, the transport's only POST: every attempt sends
/// the one JSON body with its type, a server or connection failure is retried
/// once, and another route, body or access, or a GET of the menu route, is
/// refused before any lookup.
#[cfg(feature = "campus")]
#[tokio::test(start_paused = true)]
async fn campus_post_sends_its_one_body_and_retries_once() {
    let url = crate::campus::menu_url();
    let body = crate::campus::menu_request("2031.03.03", "2031.03.07").unwrap();
    let public = || vec!["8.8.8.8:443".parse().unwrap()];
    let sent = |script: &Script, attempts: usize| {
        let lookups = script.lookups.lock().unwrap();
        assert_eq!(lookups.len(), attempts);
        assert!(lookups
            .iter()
            .all(|lookup| *lookup == ("www.sogang.ac.kr".to_string(), 443)));
        let requests = script.requests.lock().unwrap();
        assert_eq!(requests.len(), attempts);
        for request in requests.iter() {
            assert_eq!(request.method(), reqwest::Method::POST);
            assert_eq!(request.url(), &url);
            assert_eq!(request.headers()[header::CONTENT_TYPE], "application/json");
            assert_eq!(request.headers()[header::ACCEPT], "application/json");
            assert_eq!(request.body().unwrap().as_bytes().unwrap(), &body[..]);
        }
    };

    let (client, script) =
        Script::client(public(), vec![Reply::ConnectionFailure, Reply::Http(200)]);
    assert!(matches!(
        campus_post(&client, &url, &body, Access::Campus).await,
        Ok(Fetch::Body { .. })
    ));
    sent(&script, 2);

    let (client, script) = Script::client(public(), vec![Reply::Http(503), Reply::Http(503)]);
    assert_eq!(
        campus_post(&client, &url, &body, Access::Campus)
            .await
            .unwrap_err()
            .status,
        Some(503)
    );
    sent(&script, 2);

    for status in [403, 404, 429] {
        let (client, script) = Script::client(public(), vec![Reply::Http(status)]);
        assert_eq!(
            campus_post(&client, &url, &body, Access::Campus)
                .await
                .unwrap_err()
                .status,
            Some(status)
        );
        sent(&script, 1);
    }

    let (client, script) = Script::client(public(), vec![]);
    let calendar = crate::campus::calendar_url(None).unwrap();
    assert!(campus_post(&client, &calendar, &body, Access::Campus)
        .await
        .is_err());
    assert!(campus_post(&client, &url, b"{}", Access::Campus)
        .await
        .is_err());
    for access in [Access::Source, Access::EmbeddedImage, Access::Studium] {
        assert!(campus_post(&client, &url, &body, access).await.is_err());
    }
    assert!(campus_get(&client, &url).await.is_err());
    assert!(script.lookups.lock().unwrap().is_empty());
    assert!(script.requests.lock().unwrap().is_empty());
}
