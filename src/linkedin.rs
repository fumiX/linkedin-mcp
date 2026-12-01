//! Minimal LinkedIn REST client: userinfo, image upload, create/delete post.
//!
//! Network access is restricted to the configured API base and to upload URLs
//! on `linkedin.com` handed out by the Images API. Redirects are not followed.

use reqwest::{Response, StatusCode, header};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

use crate::error::ApiError;

pub const API_BASE: &str = "https://api.linkedin.com";

#[derive(Debug, Clone)]
pub struct LinkedIn {
    http: reqwest::Client,
    base: Url,
    version: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Profile {
    pub urn: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum Visibility {
    Public,
    Connections,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "PUBLIC",
            Visibility::Connections => "CONNECTIONS",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "PUBLIC" => Some(Self::Public),
            "CONNECTIONS" => Some(Self::Connections),
            _ => None,
        }
    }
}

/// Optional attachment of a post.
#[derive(Debug, Clone, PartialEq)]
pub enum PostContent {
    /// Link card. LinkedIn does not scrape the URL, so all fields are sent explicitly.
    Article {
        source: String,
        title: String,
        description: Option<String>,
        thumbnail: Option<String>,
    },
    Image {
        id: String,
        alt_text: Option<String>,
    },
}

/// JSON body for `POST /rest/posts`.
pub fn build_post_body(
    author: &str,
    commentary: &str,
    visibility: Visibility,
    content: Option<&PostContent>,
) -> Value {
    let mut body = json!({
        "author": author,
        "commentary": commentary,
        "visibility": visibility.as_str(),
        "distribution": {
            "feedDistribution": "MAIN_FEED",
            "targetEntities": [],
            "thirdPartyDistributionChannels": []
        },
        "lifecycleState": "PUBLISHED",
        "isReshareDisabledByAuthor": false
    });
    match content {
        Some(PostContent::Article {
            source,
            title,
            description,
            thumbnail,
        }) => {
            let mut article = json!({ "source": source, "title": title });
            if let Some(d) = description {
                article["description"] = json!(d);
            }
            if let Some(t) = thumbnail {
                article["thumbnail"] = json!(t);
            }
            body["content"] = json!({ "article": article });
        }
        Some(PostContent::Image { id, alt_text }) => {
            let mut media = json!({ "id": id });
            if let Some(a) = alt_text {
                media["altText"] = json!(a);
            }
            body["content"] = json!({ "media": media });
        }
        None => {}
    }
    body
}

/// Public URL of a post.
pub fn post_url(urn: &str) -> String {
    format!("https://www.linkedin.com/feed/update/{urn}/")
}

impl LinkedIn {
    pub fn new(version: impl Into<String>) -> Self {
        Self::with_base(API_BASE, version).expect("valid base url")
    }

    pub fn with_base(base: &str, version: impl Into<String>) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("linkedin-mcp/", env!("CARGO_PKG_VERSION")))
            .timeout(std::time::Duration::from_secs(60))
            .build()?;
        Ok(Self {
            http,
            base: Url::parse(base).map_err(|e| ApiError::Unexpected(e.to_string()))?,
            version: version.into(),
        })
    }

    fn url(&self, path: &str) -> Url {
        self.base.join(path).expect("static path")
    }

    fn rest(&self, method: reqwest::Method, path: &str, token: &str) -> reqwest::RequestBuilder {
        self.http
            .request(method, self.url(path))
            .bearer_auth(token)
            .header("LinkedIn-Version", &self.version)
            .header("X-Restli-Protocol-Version", "2.0.0")
    }

    /// `GET /v2/userinfo` (OpenID Connect, unversioned).
    pub async fn userinfo(&self, token: &str) -> Result<Profile, ApiError> {
        #[derive(Deserialize)]
        struct UserInfo {
            sub: String,
            name: Option<String>,
            email: Option<String>,
        }
        let resp = self
            .http
            .get(self.url("/v2/userinfo"))
            .bearer_auth(token)
            .send()
            .await?;
        let info: UserInfo = check(resp).await?.json().await?;
        Ok(Profile {
            urn: format!("urn:li:person:{}", info.sub),
            name: info.name,
            email: info.email,
        })
    }

    /// Upload an image via the Images API; returns the image URN.
    pub async fn upload_image(
        &self,
        token: &str,
        owner: &str,
        bytes: Vec<u8>,
        mime: &str,
    ) -> Result<String, ApiError> {
        #[derive(Deserialize)]
        struct Init {
            value: InitValue,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct InitValue {
            upload_url: String,
            image: String,
        }
        let resp = self
            .rest(
                reqwest::Method::POST,
                "/rest/images?action=initializeUpload",
                token,
            )
            .json(&json!({ "initializeUploadRequest": { "owner": owner } }))
            .send()
            .await?;
        let init: Init = check(resp).await?.json().await?;
        let upload_url = Url::parse(&init.value.upload_url)
            .map_err(|_| ApiError::Unexpected("invalid uploadUrl".into()))?;
        if !self.is_allowed_upload_host(&upload_url) {
            return Err(ApiError::Unexpected(format!(
                "uploadUrl points to a host that is not allowed: {:?}",
                upload_url.host_str()
            )));
        }
        let resp = self
            .http
            .put(upload_url)
            .bearer_auth(token)
            .header(header::CONTENT_TYPE, mime)
            .body(bytes)
            .send()
            .await?;
        check(resp).await?;
        Ok(init.value.image)
    }

    fn is_allowed_upload_host(&self, url: &Url) -> bool {
        let same_as_base = url.scheme() == self.base.scheme()
            && url.host_str() == self.base.host_str()
            && url.port_or_known_default() == self.base.port_or_known_default();
        let linkedin = url.scheme() == "https"
            && url
                .host_str()
                .is_some_and(|h| h == "linkedin.com" || h.ends_with(".linkedin.com"));
        same_as_base || linkedin
    }

    /// `POST /rest/posts`; returns the post URN from the `x-restli-id` header.
    pub async fn create_post(&self, token: &str, body: &Value) -> Result<String, ApiError> {
        let resp = self
            .rest(reqwest::Method::POST, "/rest/posts", token)
            .json(body)
            .send()
            .await?;
        let resp = check(resp).await?;
        resp.headers()
            .get("x-restli-id")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
            .ok_or_else(|| {
                ApiError::Unexpected(
                    "post created, but no x-restli-id header in the response".into(),
                )
            })
    }

    /// `DELETE /rest/posts/{urn}`.
    pub async fn delete_post(&self, token: &str, urn: &str) -> Result<(), ApiError> {
        let encoded = urn.replace(':', "%3A");
        let resp = self
            .rest(
                reqwest::Method::DELETE,
                &format!("/rest/posts/{encoded}"),
                token,
            )
            .send()
            .await?;
        check(resp).await?;
        Ok(())
    }
}

/// Map non-success responses to [`ApiError`]. Response bodies are LinkedIn
/// error documents and never contain the token.
async fn check(resp: Response) -> Result<Response, ApiError> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let text = resp.text().await.unwrap_or_default();
    let message = serde_json::from_str::<Value>(&text)
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_string))
        .unwrap_or_else(|| text.chars().take(500).collect());
    Err(match status {
        StatusCode::UNAUTHORIZED => ApiError::Unauthorized,
        StatusCode::FORBIDDEN => ApiError::Forbidden(message),
        StatusCode::UNPROCESSABLE_ENTITY => ApiError::Unprocessable(message),
        StatusCode::TOO_MANY_REQUESTS => ApiError::RateLimited,
        s => ApiError::Status {
            status: s.as_u16(),
            message,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn article_body() {
        let body = build_post_body(
            "urn:li:person:abc",
            "Hello",
            Visibility::Public,
            Some(&PostContent::Article {
                source: "https://example.com/blog/x".into(),
                title: "Title".into(),
                description: Some("Teaser".into()),
                thumbnail: Some("urn:li:image:1".into()),
            }),
        );
        assert_eq!(body["author"], "urn:li:person:abc");
        assert_eq!(body["lifecycleState"], "PUBLISHED");
        assert_eq!(body["distribution"]["feedDistribution"], "MAIN_FEED");
        assert_eq!(body["content"]["article"]["thumbnail"], "urn:li:image:1");
        assert_eq!(body["content"]["article"]["description"], "Teaser");
    }

    #[test]
    fn upload_host_allow_list() {
        let li = LinkedIn::new("202610");
        let ok = |s: &str| li.is_allowed_upload_host(&Url::parse(s).unwrap());
        assert!(ok("https://www.linkedin.com/dms-uploads/abc"));
        assert!(ok("https://api.linkedin.com/mediaUpload/x"));
        assert!(!ok("http://www.linkedin.com/x"));
        assert!(!ok("https://linkedin.com.evil.example/x"));
        assert!(!ok("https://example.com/x"));
    }
}
