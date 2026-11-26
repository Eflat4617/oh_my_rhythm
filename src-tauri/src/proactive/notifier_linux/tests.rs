//! The sending rules against a fake server (no D-Bus): what each kind of
//! notification says and opens, replacing by target, a missing server and a
//! server without actions. The real path, a private session bus with a test
//! server, is `scripts/real-app-check.mjs --scenario notifications`.
use super::*;
use crate::storage::{calendar::DueReminder, proactive::DueBlockReminder};

struct Fake {
    capabilities: Result<Capabilities, String>,
    shown: Mutex<Vec<Request>>,
    /// Refuses `Notify` (the server went away after answering).
    refuse: bool,
}

impl Fake {
    fn new(actions: bool, body_markup: bool) -> Self {
        Self {
            capabilities: Ok(Capabilities {
                actions,
                body_markup,
            }),
            shown: Mutex::default(),
            refuse: false,
        }
    }
    fn requests(&self) -> Vec<Request> {
        self.shown.lock().unwrap().clone()
    }
}

impl Server for Fake {
    async fn capabilities(&self) -> Result<Capabilities, String> {
        self.capabilities.clone()
    }
    async fn show(&self, request: &Request) -> Result<u32, String> {
        if self.refuse {
            return Err("org.freedesktop.DBus.Error.ServiceUnknown".into());
        }
        let mut shown = self.shown.lock().unwrap();
        shown.push(request.clone());
        // Like GNOME Shell: a replaced notification keeps its id.
        Ok(match request.replaces_id {
            0 => shown.len() as u32,
            id => id,
        })
    }
}

fn identity() -> Identity {
    Identity {
        app_name: "Rhythm".into(),
        desktop_entry: "io.github.eflat4617.ohmyrhythm".into(),
    }
}

/// Sends through the fake as a pass does: the server's capabilities first.
async fn shown(fake: &Fake, ledger: &Mutex<Ledger>, message: Message) -> Result<u32, String> {
    let capabilities = fake.capabilities().await?;
    send(fake, capabilities, &identity(), ledger, message).await
}

fn activation() -> NotificationActivation {
    NotificationActivation {
        event_id: 7,
        document_id: 3,
        revision_id: 4,
        attempt_count: 1,
        event_ids: vec![7, 8],
        event_attempts: vec![(7, 1), (8, 1)],
    }
}

fn block(id: &str, start_ms: i64) -> DueBlockReminder {
    DueBlockReminder {
        block_id: id.into(),
        title: "운영체제 보고서 <초안> & 정리".into(),
        start_at: ohmydate_domain::Instant::from_epoch_ms(start_ms).unwrap(),
        end_at: ohmydate_domain::Instant::from_epoch_ms(start_ms + 3_600_000).unwrap(),
    }
}

#[tokio::test]
async fn each_kind_says_its_text_and_opens_its_target() {
    let fake = Fake::new(true, false);
    let ledger = Mutex::new(Ledger::default());
    let reminder = DueReminder {
        todo_id: "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c55".into(),
        title: "보고서 제출".into(),
        day: "2026-11-05".into(),
        time: Some("21:05".into()),
        minutes: 10,
    };
    let (todo_title, todo_body) = super::super::reminders::text(&reminder, "12h");
    let due = block("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c66", 1_795_000_000_000);
    let (block_title, block_body) =
        super::super::blocks::text(&due, "24h", Some("로욜라 인벤툼 II · 빈 좌석 12석"));
    let messages = [
        Message::notices(
            "새 소식 2건".into(),
            "학사 공지 · 수강 정정 외 1건의 새 소식이 있습니다.".into(),
            activation(),
        ),
        Message::todo(
            &reminder.todo_id,
            todo_title.clone(),
            todo_body.clone(),
            "a".repeat(64),
        ),
        Message::block(
            &due.block_id,
            block_title.clone(),
            block_body.clone(),
            "b".repeat(64),
        ),
        Message::replan(
            "0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c77",
            "다시 맞추기 제안".into(),
            "운영체제 보고서\n약속과 겹친 블록을 옮겨 보세요.".into(),
            "c".repeat(64),
        ),
        Message::overload(
            "2026-11-30",
            "과부하 주".into(),
            "11월 30일 주의 계획이 쓸 수 있는 시간을 넘습니다.".into(),
            "d".repeat(64),
        ),
        Message::seat(
            "loyola-1",
            "원하는 열람실 좌석이 확인됐습니다".into(),
            "로욜라 인벤툼 I · 빈 좌석 3석".into(),
            "e".repeat(64),
        ),
    ];
    for message in messages.clone() {
        shown(&fake, &ledger, message).await.unwrap();
    }
    let requests = fake.requests();
    assert_eq!(requests.len(), 6);
    for (request, message) in requests.iter().zip(&messages) {
        assert_eq!(request.app_name, "Rhythm");
        assert_eq!(request.desktop_entry, "io.github.eflat4617.ohmyrhythm");
        assert_eq!(request.summary, message.title);
        // No markup: the body goes as it is, lines and all.
        assert_eq!(request.body, message.body);
        assert_eq!(request.actions, ["default", "열기"]);
        assert_eq!(request.replaces_id, 0);
    }
    assert_eq!(requests[1].summary, "할 일 알림");
    assert_eq!(requests[1].body, "보고서 제출\n11월 5일 오후 9:05");
    assert_eq!(requests[2].summary, "곧 시작하는 블록");
    assert!(requests[2]
        .body
        .starts_with("운영체제 보고서 <초안> & 정리\n"));
    assert!(requests[2]
        .body
        .ends_with("\n로욜라 인벤툼 II · 빈 좌석 12석"));

    // Each click opens its own target, once.
    let mut ledger = ledger.into_inner().unwrap();
    assert!(
        matches!(ledger.invoked(1, "default"), Some((Click::Notices(activation), None)) if activation.event_attempts == [(7, 1), (8, 1)])
    );
    assert!(
        matches!(ledger.invoked(2, "default"), Some((Click::Todo(token), None)) if token == "a".repeat(64))
    );
    assert!(
        matches!(ledger.invoked(3, "default"), Some((Click::Block(token), None)) if token == "b".repeat(64))
    );
    assert!(
        matches!(ledger.invoked(4, "default"), Some((Click::Replan(token), None)) if token == "c".repeat(64))
    );
    assert!(
        matches!(ledger.invoked(5, "default"), Some((Click::Overload(token), None)) if token == "d".repeat(64))
    );
    assert!(
        matches!(ledger.invoked(6, "default"), Some((Click::Seat(token), None)) if token == "e".repeat(64))
    );
    for id in 1..=6 {
        assert!(
            ledger.invoked(id, "default").is_none(),
            "notification {id} opened twice"
        );
    }
}

#[tokio::test]
async fn a_markup_server_gets_an_escaped_body() {
    let fake = Fake::new(true, true);
    let ledger = Mutex::new(Ledger::default());
    let due = block("0193a8f2-6c1e-7b41-9a2e-1f1d6a0b3c66", 1_795_000_000_000);
    let (title, body) = super::super::blocks::text(&due, "24h", None);
    shown(
        &fake,
        &ledger,
        Message::block(&due.block_id, title, body, "b".repeat(64)),
    )
    .await
    .unwrap();
    let request = &fake.requests()[0];
    assert!(
        request
            .body
            .starts_with("운영체제 보고서 &lt;초안&gt; &amp; 정리\n"),
        "{}",
        request.body
    );
    // The summary is never markup.
    assert_eq!(request.summary, "곧 시작하는 블록");
}

#[tokio::test]
async fn a_newer_notification_about_the_same_target_replaces_it() {
    let fake = Fake::new(true, false);
    let ledger = Mutex::new(Ledger::default());
    let block = |id: &str, token: char| {
        Message::block(
            id,
            "곧 시작하는 블록".into(),
            "보고서\n14:00–15:00".into(),
            token.to_string().repeat(64),
        )
    };
    let notices = || {
        Message::notices(
            "새 소식이 도착했습니다".into(),
            "학사 공지 · 수강 정정".into(),
            activation(),
        )
    };

    let first = shown(&fake, &ledger, block("A", 'a')).await.unwrap();
    // The block moved and is announced again: the one on screen is replaced.
    let again = shown(&fake, &ledger, block("A", 'b')).await.unwrap();
    let other = shown(&fake, &ledger, block("B", 'c')).await.unwrap();
    // Digests never replace each other, nor a block.
    shown(&fake, &ledger, notices()).await.unwrap();
    shown(&fake, &ledger, notices()).await.unwrap();
    // The same id under another kind is another target.
    shown(
        &fake,
        &ledger,
        Message::todo("A", "할 일 알림".into(), "보고서".into(), "d".repeat(64)),
    )
    .await
    .unwrap();
    let replaced = fake
        .requests()
        .iter()
        .map(|request| request.replaces_id)
        .collect::<Vec<_>>();
    assert_eq!(replaced, [0, first, 0, 0, 0, 0]);
    assert_eq!(again, first);
    assert_ne!(other, first);

    // The replaced one's click is the newer one's.
    let mut ledger = ledger.into_inner().unwrap();
    assert!(
        matches!(ledger.invoked(first, "default"), Some((Click::Block(token), _)) if token == "b".repeat(64))
    );
    // Once closed, a notification about its target is new again.
    let ledger = Mutex::new(ledger);
    lock(&ledger).unwrap().closed(other);
    shown(&fake, &ledger, block("B", 'e')).await.unwrap();
    assert_eq!(fake.requests().last().unwrap().replaces_id, 0);
}

#[tokio::test]
async fn without_a_server_nothing_is_allowed_or_shown() {
    let state = Err::<Capabilities, _>("org.freedesktop.DBus.Error.ServiceUnknown".to_string());
    assert_eq!(authorization_of(&state), "unavailable");
    assert_eq!(authorization_of(&Ok(Capabilities::default())), "authorized");
    // The passes claim and reserve nothing then (as on Windows), quiet hours or not.
    for quiet in [false, true] {
        assert!(!super::super::scheduler::notification_authorization_permits("unavailable", quiet));
        assert!(super::super::scheduler::notification_authorization_permits(
            "authorized",
            quiet
        ));
    }
    // Without the notifier (no app: these tests) the answer is the same, and
    // nothing reaches a bus.
    assert_eq!(authorization().await, "unavailable");
    assert_eq!(state_of_no_notifier().await, ("unavailable", false));
    let message = Message::todo("A", "할 일 알림".into(), "보고서".into(), "a".repeat(64));
    assert!(super::show(message.clone()).await.is_err());

    // A server that answered and then refused the notification: an error, and nothing to click.
    let fake = Fake {
        refuse: true,
        ..Fake::new(true, false)
    };
    let ledger = Mutex::new(Ledger::default());
    assert!(shown(&fake, &ledger, message).await.is_err());
    assert!(lock(&ledger).unwrap().shown.is_empty());
}

async fn state_of_no_notifier() -> (&'static str, bool) {
    super::state().await
}

#[tokio::test]
async fn without_actions_a_notification_is_shown_but_cannot_be_clicked() {
    let fake = Fake::new(false, false);
    let ledger = Mutex::new(Ledger::default());
    let id = shown(
        &fake,
        &ledger,
        Message::block(
            "A",
            "곧 시작하는 블록".into(),
            "보고서".into(),
            "a".repeat(64),
        ),
    )
    .await
    .unwrap();
    let request = &fake.requests()[0];
    assert!(request.actions.is_empty());
    assert_eq!(request.summary, "곧 시작하는 블록");
    // Still replaced by target, but no click opens anything.
    let mut ledger = ledger.into_inner().unwrap();
    assert_eq!(ledger.shown_for(Some("block:A")), id);
    assert!(ledger.invoked(id, "default").is_none());
    assert!(Capabilities::of(&["body".into(), "persistence".into()]) == Capabilities::default());
    assert!(Capabilities::of(&["actions".into(), "body-markup".into()]).actions);
}

#[test]
fn a_click_takes_its_activation_token_and_only_the_default_action_opens() {
    let mut ledger = Ledger::default();
    ledger.record(
        5,
        Some("block:A".into()),
        Some(Click::Block("a".repeat(64))),
    );
    ledger.activation_token(5, "token-from-the-server");
    // A token for a notification the app does not know is dropped.
    ledger.activation_token(9, "stray");
    assert!(ledger.invoked(5, "dismiss").is_none());
    assert!(
        matches!(ledger.invoked(5, "default"), Some((Click::Block(_), Some(token))) if token == "token-from-the-server")
    );
    assert!(ledger.invoked(5, "default").is_none());
    assert!(ledger.invoked(9, "default").is_none());
}

#[test]
fn the_ledger_remembers_a_bounded_number_of_notifications() {
    let mut ledger = Ledger::default();
    for id in 1..=(REMEMBERED as u32 + 10) {
        ledger.record(id, None, Some(Click::Todo(id.to_string())));
    }
    assert_eq!(ledger.shown.len(), REMEMBERED);
    assert!(ledger.invoked(1, "default").is_none());
    assert!(ledger.invoked(REMEMBERED as u32 + 10, "default").is_some());
}
