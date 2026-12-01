//! LinkedIn API client against a wiremock server.

use linkedin_mcp::error::ApiError;
use linkedin_mcp::linkedin::{LinkedIn, PostContent, Visibility, build_post_body};
use serde_json::json;
use wiremock::matchers::{body_bytes, body_partial_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "test-token";

async fn setup() -> (MockServer, LinkedIn) {
    let server = MockServer::start().await;
    let api = LinkedIn::with_base(&server.uri(), "202610").unwrap();
    (server, api)
}

#[tokio::test]
async fn userinfo_builds_person_urn() {
    let (server, api) = setup().await;
    Mock::given(method("GET"))
        .and(path("/v2/userinfo"))
        .and(header("authorization", "Bearer test-token"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "sub": "abc123", "name": "Jane Doe", "email": "jane@example.com"
        })))
        .expect(1)
        .mount(&server)
        .await;
    let p = api.userinfo(TOKEN).await.unwrap();
    assert_eq!(p.urn, "urn:li:person:abc123");
    assert_eq!(p.name.as_deref(), Some("Jane Doe"));
}

#[tokio::test]
async fn image_upload_then_article_post() {
    let (server, api) = setup().await;
    let upload_url = format!("{}/upload/xyz?sig=1", server.uri());
    Mock::given(method("POST"))
        .and(path("/rest/images"))
        .and(query_param("action", "initializeUpload"))
        .and(header("LinkedIn-Version", "202610"))
        .and(header("X-Restli-Protocol-Version", "2.0.0"))
        .and(body_partial_json(json!({
            "initializeUploadRequest": { "owner": "urn:li:person:abc" }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": { "uploadUrl": upload_url, "image": "urn:li:image:C4E10AQ" }
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/upload/xyz"))
        .and(header("authorization", "Bearer test-token"))
        .and(header("content-type", "image/png"))
        .and(body_bytes(b"PNGDATA".to_vec()))
        .respond_with(ResponseTemplate::new(201))
        .expect(1)
        .mount(&server)
        .await;

    let image = api
        .upload_image(TOKEN, "urn:li:person:abc", b"PNGDATA".to_vec(), "image/png")
        .await
        .unwrap();
    assert_eq!(image, "urn:li:image:C4E10AQ");

    let body = build_post_body(
        "urn:li:person:abc",
        "Neu: {hashtag|\\#|Rust}",
        Visibility::Public,
        Some(&PostContent::Article {
            source: "https://example.com/blog/a".into(),
            title: "A".into(),
            description: None,
            thumbnail: Some(image),
        }),
    );
    Mock::given(method("POST"))
        .and(path("/rest/posts"))
        .and(body_partial_json(json!({
            "content": { "article": { "thumbnail": "urn:li:image:C4E10AQ", "source": "https://example.com/blog/a" } },
            "lifecycleState": "PUBLISHED"
        })))
        .respond_with(
            ResponseTemplate::new(201).insert_header("x-restli-id", "urn:li:share:7529276882840838144"),
        )
        .expect(1)
        .mount(&server)
        .await;
    let urn = api.create_post(TOKEN, &body).await.unwrap();
    assert_eq!(urn, "urn:li:share:7529276882840838144");
}

#[tokio::test]
async fn upload_to_foreign_host_is_refused() {
    let (server, api) = setup().await;
    Mock::given(method("POST"))
        .and(path("/rest/images"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "value": { "uploadUrl": "https://evil.example/upload", "image": "urn:li:image:1" }
        })))
        .mount(&server)
        .await;
    let err = api
        .upload_image(TOKEN, "urn:li:person:abc", vec![1], "image/png")
        .await
        .unwrap_err();
    assert!(matches!(err, ApiError::Unexpected(_)), "{err:?}");
}

async fn post_error(status: u16, body: serde_json::Value) -> ApiError {
    let (server, api) = setup().await;
    Mock::given(method("POST"))
        .and(path("/rest/posts"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        // No automatic retry: exactly one request even on 429.
        .expect(1)
        .mount(&server)
        .await;
    api.create_post(TOKEN, &json!({})).await.unwrap_err()
}

#[tokio::test]
async fn error_mapping() {
    assert!(matches!(
        post_error(401, json!({})).await,
        ApiError::Unauthorized
    ));
    assert!(matches!(
        post_error(403, json!({"message": "Not enough permissions"})).await,
        ApiError::Forbidden(m) if m.contains("Not enough permissions")
    ));
    let e = post_error(422, json!({"message": "commentary invalid"})).await;
    assert!(e.to_string().contains("commentary invalid"), "{e}");
    assert!(matches!(
        post_error(429, json!({})).await,
        ApiError::RateLimited
    ));
    assert!(matches!(
        post_error(500, json!({"message": "boom"})).await,
        ApiError::Status { status: 500, .. }
    ));
}

#[tokio::test]
async fn error_messages_never_contain_token() {
    let e = post_error(401, json!({})).await;
    assert!(!e.to_string().contains(TOKEN));
}

#[tokio::test]
async fn delete_encodes_urn() {
    let (server, api) = setup().await;
    Mock::given(method("DELETE"))
        .and(path("/rest/posts/urn%3Ali%3Ashare%3A42"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    api.delete_post(TOKEN, "urn:li:share:42").await.unwrap();
}
