//! End-to-end: MCP client ↔ server over an in-memory pipe, LinkedIn mocked.
//! Focus: nothing is published without the user's explicit confirmation.

use std::sync::{Arc, Mutex};

use chrono::{Duration, Utc};
use linkedin_mcp::auth::Token;
use linkedin_mcp::config::Config;
use linkedin_mcp::db::{Db, PostFilter};
use linkedin_mcp::linkedin::LinkedIn;
use linkedin_mcp::server::{AppState, LinkedInServer, TokenSource};
use rmcp::model::{
    CallToolRequestParams, CallToolResult, ClientCapabilities, ClientConfig, ElicitRequestParams,
    ElicitResult, ElicitationAction, Implementation,
};
use rmcp::service::{RequestContext, RoleClient, RunningService};
use rmcp::{ClientHandler, ErrorData, ServiceExt};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[derive(Clone, Copy)]
enum Answer {
    Yes,
    UncheckedAccept,
    Decline,
}

#[derive(Clone)]
struct TestClient {
    elicitation: bool,
    answer: Answer,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ClientHandler for TestClient {
    fn get_info(&self) -> ClientConfig {
        let caps = if self.elicitation {
            ClientCapabilities::builder().enable_elicitation().build()
        } else {
            ClientCapabilities::default()
        };
        ClientConfig::new(caps, Implementation::new("test-client", "0.0.0"))
    }

    async fn create_elicitation(
        &self,
        request: ElicitRequestParams,
        _ctx: RequestContext<RoleClient>,
    ) -> Result<ElicitResult, ErrorData> {
        if let ElicitRequestParams::FormElicitationParams { message, .. } = &request {
            self.prompts.lock().unwrap().push(message.clone());
        }
        Ok(match self.answer {
            Answer::Yes => ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({ "confirm": true })),
            Answer::UncheckedAccept => ElicitResult::new(ElicitationAction::Accept)
                .with_content(json!({ "confirm": false })),
            Answer::Decline => ElicitResult::new(ElicitationAction::Decline),
        })
    }
}

struct Harness {
    mock: MockServer,
    state: Arc<AppState>,
    client: RunningService<RoleClient, TestClient>,
    prompts: Arc<Mutex<Vec<String>>>,
    media: tempfile::TempDir,
}

async fn harness(elicitation: bool, answer: Answer, dry_run: bool) -> Harness {
    let mock = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v2/userinfo"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sub": "abc", "name": "Jane Doe"
        })))
        .mount(&mock)
        .await;

    let media = tempfile::tempdir().unwrap();
    let cfg = Config {
        media_dirs: vec![media.path().display().to_string()],
        ..Config::default()
    };
    let token = Token {
        access_token: "tkn".into(),
        expires_at: Utc::now() + Duration::days(30),
        scope: None,
    };
    let state = Arc::new(AppState::new(
        cfg,
        Db::open_in_memory().unwrap(),
        LinkedIn::with_base(&mock.uri(), "202610").unwrap(),
        TokenSource::Static(token),
        dry_run,
    ));
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let server = LinkedInServer::new(state.clone());
    tokio::spawn(async move {
        if let Ok(running) = server.serve(server_io).await {
            let _ = running.waiting().await;
        }
    });
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let client = TestClient {
        elicitation,
        answer,
        prompts: prompts.clone(),
    }
    .serve(client_io)
    .await
    .unwrap();
    Harness {
        mock,
        state,
        client,
        prompts,
        media,
    }
}

async fn call(h: &Harness, tool: &'static str, args: Value) -> CallToolResult {
    h.client
        .call_tool(
            CallToolRequestParams::new(tool).with_arguments(args.as_object().unwrap().clone()),
        )
        .await
        .unwrap()
}

fn text(r: &CallToolResult) -> String {
    r.content[0].as_text().unwrap().text.clone()
}

fn json_of(r: &CallToolResult) -> Value {
    assert_ne!(r.is_error, Some(true), "tool error: {}", text(r));
    serde_json::from_str(&text(r)).unwrap()
}

async fn prepare(h: &Harness, args: Value) -> String {
    let r = call(h, "prepare_post", args).await;
    json_of(&r)["draft_id"].as_str().unwrap().to_string()
}

async fn mount_post(h: &Harness, expect: u64) {
    Mock::given(method("POST"))
        .and(path("/rest/posts"))
        .respond_with(
            ResponseTemplate::new(201)
                .insert_header("x-restli-id", "urn:li:share:7000000000000000001"),
        )
        .expect(expect)
        .mount(&h.mock)
        .await;
}

fn post_count(h: &Harness) -> usize {
    h.state
        .db
        .lock()
        .unwrap()
        .list_posts(&PostFilter::default())
        .unwrap()
        .len()
}

#[tokio::test]
async fn publishes_after_confirmation() {
    let h = harness(true, Answer::Yes, false).await;
    mount_post(&h, 1).await;
    let id = prepare(&h, json!({ "text": "New article #Rust #MCP" })).await;

    let r = call(&h, "publish_post", json!({ "draft_id": id })).await;
    let v = json_of(&r);
    assert_eq!(v["published"], true);
    assert_eq!(v["post_urn"], "urn:li:share:7000000000000000001");
    assert!(v["hint"].as_str().unwrap().contains("company page"));

    let prompts = h.prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 1);
    assert!(
        prompts[0].contains("New article #Rust #MCP"),
        "{}",
        prompts[0]
    );

    let posts = h
        .state
        .db
        .lock()
        .unwrap()
        .list_posts(&PostFilter::default())
        .unwrap();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].hashtags, vec!["mcp", "rust"]);
    // Draft is consumed: publishing it again fails and posts nothing.
    let again = call(&h, "publish_post", json!({ "draft_id": id })).await;
    assert_eq!(again.is_error, Some(true));

    // The body sent to LinkedIn used hashtag templates.
    let reqs = h.mock.received_requests().await.unwrap();
    let post_req = reqs.iter().find(|r| r.url.path() == "/rest/posts").unwrap();
    let body: Value = serde_json::from_slice(&post_req.body).unwrap();
    assert_eq!(
        body["commentary"],
        "New article {hashtag|\\#|Rust} {hashtag|\\#|MCP}"
    );
    assert_eq!(body["author"], "urn:li:person:abc");
}

#[tokio::test]
async fn declined_confirmation_posts_nothing() {
    for answer in [Answer::Decline, Answer::UncheckedAccept] {
        let h = harness(true, answer, false).await;
        mount_post(&h, 0).await;
        let id = prepare(&h, json!({ "text": "Hello" })).await;
        let v = json_of(&call(&h, "publish_post", json!({ "draft_id": id })).await);
        assert_eq!(v["published"], false);
        assert_eq!(post_count(&h), 0);
        // draft is kept
        assert!(h.state.db.lock().unwrap().get_draft(&id).unwrap().is_some());
    }
}

#[tokio::test]
async fn client_without_elicitation_cannot_publish() {
    let h = harness(false, Answer::Yes, false).await;
    mount_post(&h, 0).await;
    let id = prepare(&h, json!({ "text": "Hello" })).await;
    let r = call(&h, "publish_post", json!({ "draft_id": id })).await;
    assert_eq!(r.is_error, Some(true));
    assert!(text(&r).contains("elicitation"), "{}", text(&r));
    assert_eq!(post_count(&h), 0);
}

#[tokio::test]
async fn dry_run_sends_nothing() {
    let h = harness(true, Answer::Yes, true).await;
    mount_post(&h, 0).await;
    let png = h.media.path().join("kv.png");
    std::fs::write(&png, b"\x89PNG\r\n\x1a\n....").unwrap();
    let id = prepare(
        &h,
        json!({
            "text": "Article",
            "link": { "url": "https://example.com/blog/a", "title": "A", "thumbnail": png.to_str().unwrap() }
        }),
    )
    .await;
    let v = json_of(&call(&h, "publish_post", json!({ "draft_id": id })).await);
    assert_eq!(v["dry_run"], true);
    assert_eq!(
        v["request_body"]["content"]["article"]["source"],
        "https://example.com/blog/a"
    );
    assert_eq!(post_count(&h), 0);
    let reqs = h.mock.received_requests().await.unwrap();
    assert!(reqs.iter().all(|r| r.method.as_str() == "GET"));
}

#[tokio::test]
async fn prepare_validates_and_warns() {
    let h = harness(true, Answer::Yes, false).await;
    let long = "x".repeat(3001);
    let r = call(&h, "prepare_post", json!({ "text": long })).await;
    assert_eq!(r.is_error, Some(true));

    let r = call(
        &h,
        "prepare_post",
        json!({ "text": "#a1 #b #c #d #e #f", "link": { "url": "https://example.com", "title": "T" } }),
    )
    .await;
    let v = json_of(&r);
    let warnings = v["warnings"].to_string();
    assert!(warnings.contains("without thumbnail"), "{warnings}");
    assert!(warnings.contains("6 hashtags"), "{warnings}");

    let r = call(
        &h,
        "prepare_post",
        json!({ "text": "x", "image": { "path": "/etc/passwd" } }),
    )
    .await;
    assert_eq!(r.is_error, Some(true));
}

#[tokio::test]
async fn delete_requires_confirmation_and_own_post() {
    let h = harness(true, Answer::Yes, false).await;
    mount_post(&h, 1).await;
    Mock::given(method("DELETE"))
        .and(path("/rest/posts/urn%3Ali%3Ashare%3A7000000000000000001"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&h.mock)
        .await;

    let r = call(&h, "delete_post", json!({ "post_urn": "urn:li:share:1" })).await;
    assert_eq!(r.is_error, Some(true));

    let id = prepare(&h, json!({ "text": "Hello" })).await;
    json_of(&call(&h, "publish_post", json!({ "draft_id": id })).await);
    let v = json_of(
        &call(
            &h,
            "delete_post",
            json!({ "post_urn": "urn:li:share:7000000000000000001" }),
        )
        .await,
    );
    assert_eq!(v["deleted"], true);
    assert_eq!(post_count(&h), 0);
    assert_eq!(h.prompts.lock().unwrap().len(), 2);
}

/// Protocol 2026-07-28 forbids server→client requests; confirmation then runs as a
/// multi-round-trip (InputRequiredResult) that the rmcp client fulfils automatically.
#[tokio::test]
async fn publishes_via_multi_round_trip_on_new_protocol() {
    use rmcp::model::{InitializeResult, ProtocolVersion, ServerCapabilities};
    use rmcp::service::{RoleServer, serve_directly};

    for (answer, expect_posts) in [(Answer::Yes, 1u64), (Answer::Decline, 0)] {
        let h = harness(true, answer, false).await; // only used for mock + state
        mount_post(&h, expect_posts).await;
        let id = prepare(&h, json!({ "text": "MRTR #Rust" })).await;

        let (server_io, client_io) = tokio::io::duplex(64 * 1024);
        let prompts = Arc::new(Mutex::new(Vec::new()));
        let tc = TestClient {
            elicitation: true,
            answer,
            prompts: prompts.clone(),
        };
        let client_cfg = tc
            .get_info()
            .with_protocol_version(ProtocolVersion::V_2026_07_28);
        let mut server_cfg =
            InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
        server_cfg.protocol_version = ProtocolVersion::V_2026_07_28;

        let server = LinkedInServer::new(h.state.clone());
        let _srv = serve_directly::<RoleServer, _, _, _, _>(server, server_io, Some(client_cfg));
        let client =
            serve_directly::<RoleClient, _, _, _, _>(tc, client_io, Some(server_cfg.into()));

        let r = client
            .call_tool(
                CallToolRequestParams::new("publish_post")
                    .with_arguments(json!({ "draft_id": id }).as_object().unwrap().clone()),
            )
            .await
            .unwrap();
        let v = json_of(&r);
        assert_eq!(v["published"], expect_posts == 1, "{v}");
        assert_eq!(prompts.lock().unwrap().len(), 1);
        assert_eq!(post_count(&h) as u64, expect_posts);
    }
}

#[tokio::test]
async fn forged_request_state_is_rejected() {
    use rmcp::model::{InitializeResult, ProtocolVersion, ServerCapabilities};
    use rmcp::service::{RoleServer, serve_directly};

    let h = harness(true, Answer::Yes, false).await;
    mount_post(&h, 0).await;
    let id = prepare(&h, json!({ "text": "x" })).await;
    let (server_io, client_io) = tokio::io::duplex(64 * 1024);
    let tc = TestClient {
        elicitation: true,
        answer: Answer::Yes,
        prompts: Default::default(),
    };
    let client_cfg = tc
        .get_info()
        .with_protocol_version(ProtocolVersion::V_2026_07_28);
    let mut server_cfg =
        InitializeResult::new(ServerCapabilities::builder().enable_tools().build());
    server_cfg.protocol_version = ProtocolVersion::V_2026_07_28;
    let _srv = serve_directly::<RoleServer, _, _, _, _>(
        LinkedInServer::new(h.state.clone()),
        server_io,
        Some(client_cfg),
    );
    let client = serve_directly::<RoleClient, _, _, _, _>(tc, client_io, Some(server_cfg.into()));

    let mut params = CallToolRequestParams::new("publish_post")
        .with_arguments(json!({ "draft_id": id }).as_object().unwrap().clone());
    params.request_state = Some("forged".into());
    params.input_responses = Some(
        [(
            "confirm".to_string(),
            json!({ "action": "accept", "content": { "confirm": true } }),
        )]
        .into_iter()
        .collect(),
    );
    let r = client.call_tool(params).await.unwrap();
    assert_eq!(r.is_error, Some(true), "{}", text(&r));
    assert_eq!(post_count(&h), 0);
}
