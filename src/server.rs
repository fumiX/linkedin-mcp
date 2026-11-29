//! MCP server (stdio) exposing the LinkedIn tools.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{Local, NaiveTime, Utc};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::tool::{InputResponses, RequestState};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResponse, CallToolResult, ContentBlock, ElicitRequest, ElicitRequestParams,
    ElicitationSchema, Implementation, InputRequest, InputRequests, InputRequiredResult,
    ServerCapabilities, ServerConfig,
};
use rmcp::service::{ElicitationError, RequestContext, RoleServer};
use rmcp::{ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::analytics;
use crate::auth::{self, Token};
use crate::config::Config;
use crate::db::{Db, Draft, Post, PostFilter};
use crate::error::{ApiError, Error, Result};
use crate::linkedin::{self, LinkedIn, PostContent, Profile, Visibility};
use crate::media;
use crate::text::{self, MAX_POST_CHARS, MAX_RECOMMENDED_HASHTAGS};

const REPOST_HINT: &str = "Nicht vergessen: Beitrag über die fumiX-Company-Page reposten \
     (manuell, erfordert Super-Admin-Rechte).";

/// Where access tokens come from.
pub enum TokenSource {
    /// System keyring (written by `linkedin-mcp auth`).
    Keyring,
    /// Fixed token (tests).
    Static(Token),
}

pub struct AppState {
    pub cfg: Config,
    pub db: Mutex<Db>,
    pub api: LinkedIn,
    pub tokens: TokenSource,
    pub dry_run: bool,
    token_cache: Mutex<Option<Token>>,
    profile: tokio::sync::Mutex<Option<Profile>>,
    /// Drafts/posts currently being published or deleted (double-submit guard).
    in_flight: Mutex<HashSet<String>>,
    /// Pending confirmations for the multi-round-trip (MRTR) flow: nonce → action key.
    pending: Mutex<HashMap<String, String>>,
}

impl AppState {
    pub fn new(cfg: Config, db: Db, api: LinkedIn, tokens: TokenSource, dry_run: bool) -> Self {
        Self {
            cfg,
            db: Mutex::new(db),
            api,
            tokens,
            dry_run,
            token_cache: Mutex::new(None),
            profile: tokio::sync::Mutex::new(None),
            in_flight: Mutex::new(HashSet::new()),
            pending: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Clone)]
pub struct LinkedInServer {
    state: Arc<AppState>,
    tool_router: ToolRouter<Self>,
}

// ---- tool parameters --------------------------------------------------------

#[derive(Debug, Deserialize, JsonSchema)]
pub struct LinkInput {
    /// Target URL of the link card (http/https).
    pub url: String,
    /// Title shown on the link card.
    pub title: String,
    /// Short description/teaser shown on the link card.
    pub description: Option<String>,
    /// Local path to the thumbnail image (JPEG/PNG/GIF) inside an allowed media directory.
    pub thumbnail: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImageInput {
    /// Local path to the image (JPEG/PNG/GIF) inside an allowed media directory.
    pub path: String,
    /// Alternative text for accessibility.
    pub alt_text: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PreparePostParams {
    /// Post text as it should appear. `#wort` becomes a hashtag. Max. 3000 characters.
    pub text: String,
    /// Optional link card (cannot be combined with `image`).
    pub link: Option<LinkInput>,
    /// Optional single image (cannot be combined with `link`).
    pub image: Option<ImageInput>,
    /// PUBLIC (default) or CONNECTIONS.
    pub visibility: Option<Visibility>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct DraftIdParams {
    /// ID returned by `prepare_post`.
    pub draft_id: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PostUrnParams {
    /// URN of the post, e.g. `urn:li:share:7529276882840838144`.
    pub post_urn: String,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct ListPostsParams {
    /// Only posts published on or after this date (YYYY-MM-DD).
    pub from: Option<String>,
    /// Only posts published on or before this date (YYYY-MM-DD).
    pub to: Option<String>,
    /// Only posts with this hashtag (with or without `#`).
    pub hashtag: Option<String>,
    /// Also list posts that were deleted. Default: false.
    #[serde(default)]
    pub include_deleted: bool,
    /// Maximum number of posts (default 50).
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ImportParams {
    /// Path to the xlsx file exported from LinkedIn (Analysen → Beitragsimpressionen → Exportieren).
    pub path: String,
    /// Date the figures refer to (YYYY-MM-DD). Default: end date from the file name.
    pub as_of: Option<String>,
}

#[derive(Debug, Default, Deserialize, JsonSchema)]
pub struct PostStatsParams {
    /// URN of a single post; omit for all posts.
    pub post_urn: Option<String>,
}

/// Confirmation form shown to the user via MCP elicitation.
#[derive(Debug, Serialize, Deserialize, JsonSchema)]
pub struct Confirm {
    /// Ja – jetzt ausführen.
    pub confirm: bool,
}
rmcp::elicit_safe!(Confirm);

// ---- helpers ------------------------------------------------------------------

fn tool_error(msg: impl std::fmt::Display) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(msg.to_string())])
}

fn date_param(name: &str, v: &Option<String>) -> Result<Option<String>> {
    match v {
        None => Ok(None),
        Some(s) => chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d")
            .map(|d| Some(d.format("%Y-%m-%d").to_string()))
            .map_err(|_| Error::Invalid(format!("`{name}` muss ein Datum YYYY-MM-DD sein"))),
    }
}

/// Recommended posting windows (Leitfaden): 8–10 Uhr and 17–18:30 Uhr.
pub fn in_posting_window(t: NaiveTime) -> bool {
    let hm = |h, m| NaiveTime::from_hms_opt(h, m, 0).expect("valid time");
    (t >= hm(8, 0) && t < hm(10, 0)) || (t >= hm(17, 0) && t <= hm(18, 30))
}

/// Human-readable preview of a draft.
fn preview(d: &Draft) -> String {
    let mut s = String::new();
    s.push_str(&d.text);
    if let Some(url) = &d.link_url {
        s.push_str("\n\n[Link-Karte]\n");
        s.push_str(&format!(
            "  Titel: {}\n",
            d.link_title.as_deref().unwrap_or("")
        ));
        if let Some(desc) = &d.link_description {
            s.push_str(&format!("  Beschreibung: {desc}\n"));
        }
        s.push_str(&format!("  URL: {url}\n"));
        match &d.thumbnail_path {
            Some(t) => s.push_str(&format!("  Thumbnail: {t}\n")),
            None => s.push_str("  Thumbnail: – (keins)\n"),
        }
    }
    if let Some(img) = &d.image_path {
        s.push_str(&format!("\n\n[Bild] {img}"));
        if let Some(alt) = &d.image_alt {
            s.push_str(&format!(" (Alt-Text: {alt})"));
        }
        s.push('\n');
    }
    s.push_str(&format!("\nSichtbarkeit: {}", d.visibility));
    s
}

fn json_result(mut value: Value, warnings: Vec<String>) -> CallToolResult {
    if !warnings.is_empty() {
        value["warnings"] = json!(warnings);
    }
    CallToolResult::success(vec![ContentBlock::text(
        serde_json::to_string_pretty(&value).expect("json"),
    )])
}

fn random_id(prefix: &str) -> String {
    let n: u64 = rand::random();
    format!("{prefix}{n:016x}")
}

/// Removes the key from the in-flight set when dropped.
struct InFlight<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}
impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.set.lock().expect("lock").remove(&self.key);
    }
}

/// Outcome of asking the user for confirmation.
enum Confirmation {
    Confirmed,
    Rejected,
    /// MRTR: the client must ask the user and call the tool again.
    InputRequired(InputRequiredResult),
}

impl LinkedInServer {
    pub fn new(state: Arc<AppState>) -> Self {
        Self {
            state,
            tool_router: Self::tool_router(),
        }
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Db> {
        self.state.db.lock().expect("db lock poisoned")
    }

    /// Valid (non-expired) token or [`Error::NotAuthenticated`].
    async fn token(&self) -> Result<Token> {
        if let Some(t) = self.state.token_cache.lock().expect("lock").clone()
            && !t.is_expired(Utc::now())
        {
            return Ok(t);
        }
        let t = match &self.state.tokens {
            TokenSource::Static(t) => Some(t.clone()),
            TokenSource::Keyring => tokio::task::spawn_blocking(auth::load_token)
                .await
                .map_err(|e| Error::Keyring(e.to_string()))??,
        };
        let t = t.ok_or(Error::NotAuthenticated)?;
        if t.is_expired(Utc::now()) {
            return Err(Error::NotAuthenticated);
        }
        *self.state.token_cache.lock().expect("lock") = Some(t.clone());
        Ok(t)
    }

    fn forget_token(&self) {
        *self.state.token_cache.lock().expect("lock") = None;
    }

    /// Token-related warnings attached to every tool result.
    async fn token_warnings(&self) -> Vec<String> {
        match self.token().await {
            Ok(t) => t.expiry_warning(Utc::now()).into_iter().collect(),
            Err(Error::NotAuthenticated) => {
                vec!["Kein gültiger LinkedIn-Token – `linkedin-mcp auth` ausführen.".into()]
            }
            Err(e) => vec![e.to_string()],
        }
    }

    /// Map API errors; a 401 drops the cached token.
    fn api_err(&self, e: ApiError) -> Error {
        if matches!(e, ApiError::Unauthorized) {
            self.forget_token();
        }
        Error::Api(e)
    }

    async fn profile(&self, token: &Token) -> Result<Profile> {
        let mut cached = self.state.profile.lock().await;
        if let Some(p) = cached.as_ref() {
            return Ok(p.clone());
        }
        let p = self
            .state
            .api
            .userinfo(&token.access_token)
            .await
            .map_err(|e| self.api_err(e))?;
        *cached = Some(p.clone());
        Ok(p)
    }

    fn begin(&self, key: &str) -> Result<InFlight<'_>> {
        let mut set = self.state.in_flight.lock().expect("lock");
        if !set.insert(key.to_string()) {
            return Err(Error::Invalid(format!(
                "{key} wird bereits verarbeitet – bitte warten."
            )));
        }
        Ok(InFlight {
            set: &self.state.in_flight,
            key: key.to_string(),
        })
    }

    /// Ask the user to confirm `action_key` (e.g. `publish:<draft_id>`).
    ///
    /// Uses a server→client elicitation request on protocol versions that allow it,
    /// and an `InputRequiredResult` round trip (bound to a single-use nonce) on
    /// versions that forbid server-initiated requests. Fails if the client has no
    /// elicitation support: nothing is ever posted without the user's explicit "yes".
    async fn confirm(
        &self,
        ctx: &RequestContext<RoleServer>,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
        action_key: &str,
        message: String,
    ) -> Result<Confirmation> {
        let no_elicitation = || {
            Error::Invalid(
                "Der MCP-Client unterstützt keine Elicitation (Rückfrage an den Nutzer). \
                 Ohne ausdrückliche Bestätigung wird nichts veröffentlicht oder gelöscht."
                    .into(),
            )
        };
        let mrtr = ctx.protocol_version().is_some_and(|v| !v.has_initialize());
        if !mrtr {
            return match ctx.peer.elicit::<Confirm>(message).await {
                Ok(Some(Confirm { confirm: true })) => Ok(Confirmation::Confirmed),
                Ok(_) | Err(ElicitationError::UserDeclined | ElicitationError::UserCancelled) => {
                    Ok(Confirmation::Rejected)
                }
                Err(ElicitationError::CapabilityNotSupported) => Err(no_elicitation()),
                Err(e) => Err(Error::Invalid(format!("Bestätigung fehlgeschlagen: {e}"))),
            };
        }

        // Multi-round-trip flow.
        let caps = ctx.client_capabilities();
        if caps.and_then(|c| c.elicitation).is_none() {
            return Err(no_elicitation());
        }
        match request_state {
            None => {
                let nonce = random_id("");
                self.state
                    .pending
                    .lock()
                    .expect("lock")
                    .insert(nonce.clone(), action_key.to_string());
                let schema = ElicitationSchema::from_type::<Confirm>()
                    .map_err(|e| Error::Invalid(e.to_string()))?;
                let mut reqs = InputRequests::new();
                reqs.insert(
                    "confirm".into(),
                    InputRequest::Elicitation(ElicitRequest::new(
                        ElicitRequestParams::FormElicitationParams {
                            meta: None,
                            message,
                            requested_schema: schema,
                        },
                    )),
                );
                Ok(Confirmation::InputRequired(InputRequiredResult::new(
                    Some(reqs),
                    Some(nonce),
                )))
            }
            Some(nonce) => {
                let expected = self.state.pending.lock().expect("lock").remove(&nonce);
                if expected.as_deref() != Some(action_key) {
                    return Err(Error::Invalid(
                        "Ungültige oder bereits verwendete Bestätigung.".into(),
                    ));
                }
                let answer = input_responses
                    .as_ref()
                    .and_then(|r| r.get("confirm"))
                    .cloned()
                    .unwrap_or(Value::Null);
                let accepted = answer["action"] == "accept" && answer["content"]["confirm"] == true;
                Ok(if accepted {
                    Confirmation::Confirmed
                } else {
                    Confirmation::Rejected
                })
            }
        }
    }

    // ---- tool implementations (return crate errors; mapped to tool errors) ----

    async fn do_get_profile(&self) -> Result<Value> {
        let token = self.token().await?;
        let p = self.profile(&token).await?;
        Ok(json!({
            "urn": p.urn,
            "name": p.name,
            "email": p.email,
            "token_expires_at": token.expires_at.to_rfc3339(),
            "dry_run": self.state.dry_run,
        }))
    }

    fn do_prepare(&self, p: PreparePostParams) -> Result<(Value, Vec<String>)> {
        if p.text.trim().is_empty() {
            return Err(Error::Invalid("Der Text darf nicht leer sein.".into()));
        }
        if p.link.is_some() && p.image.is_some() {
            return Err(Error::Invalid(
                "Ein Beitrag kann entweder eine Link-Karte oder ein Bild haben, nicht beides."
                    .into(),
            ));
        }
        let formatted = text::format_post_text(&p.text);
        if formatted.visible_chars > MAX_POST_CHARS {
            return Err(Error::Invalid(format!(
                "Text ist zu lang: {} Zeichen (max. {MAX_POST_CHARS}).",
                formatted.visible_chars
            )));
        }
        let dirs = self.state.cfg.media_dirs();
        let mut warnings = Vec::new();

        let mut draft = Draft {
            id: random_id("d-"),
            created_at: Local::now().to_rfc3339(),
            text: p.text,
            link_url: None,
            link_title: None,
            link_description: None,
            thumbnail_path: None,
            image_path: None,
            image_alt: None,
            visibility: p.visibility.unwrap_or(Visibility::Public).as_str().into(),
        };
        if let Some(link) = p.link {
            let url = url::Url::parse(&link.url)
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .ok_or_else(|| Error::Invalid(format!("Ungültige Link-URL: {}", link.url)))?;
            if link.title.trim().is_empty() {
                return Err(Error::Invalid("Die Link-Karte braucht einen Titel.".into()));
            }
            draft.link_url = Some(url.to_string());
            draft.link_title = Some(link.title);
            draft.link_description = link.description.filter(|d| !d.trim().is_empty());
            match link.thumbnail {
                Some(t) => {
                    let img = media::check_image(&t, &dirs)?;
                    draft.thumbnail_path = Some(img.path.display().to_string());
                }
                None => warnings.push(
                    "Link-Karte ohne Thumbnail – LinkedIn liest die Seite nicht selbst aus, \
                     die Karte erscheint dann ohne Bild."
                        .into(),
                ),
            }
        }
        if let Some(image) = p.image {
            let img = media::check_image(&image.path, &dirs)?;
            draft.image_path = Some(img.path.display().to_string());
            draft.image_alt = image.alt_text.filter(|a| !a.trim().is_empty());
            if draft.image_alt.is_none() {
                warnings.push("Bild ohne Alt-Text.".into());
            }
        }
        if formatted.hashtags.len() > MAX_RECOMMENDED_HASHTAGS {
            warnings.push(format!(
                "{} Hashtags – empfohlen sind höchstens {MAX_RECOMMENDED_HASHTAGS}.",
                formatted.hashtags.len()
            ));
        }
        let now = Local::now();
        if !in_posting_window(now.time()) {
            warnings.push(format!(
                "Aktuelle Uhrzeit {} liegt außerhalb der empfohlenen Zeitfenster \
                 (8–10 Uhr, 17–18:30 Uhr) – nur ein Hinweis.",
                now.format("%H:%M")
            ));
        }
        self.db().insert_draft(&draft)?;
        Ok((
            json!({
                "draft_id": draft.id,
                "preview": preview(&draft),
                "hashtags": formatted.hashtags,
                "characters": formatted.visible_chars,
                "next_step": "Vorschau dem Nutzer zeigen. Zum Veröffentlichen `publish_post` mit dieser \
                              draft_id aufrufen – der Nutzer wird dabei direkt vom Server um Bestätigung gebeten.",
            }),
            warnings,
        ))
    }

    async fn do_publish(
        &self,
        draft_id: &str,
        ctx: &RequestContext<RoleServer>,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
    ) -> Result<std::result::Result<Value, InputRequiredResult>> {
        let draft = self
            .db()
            .get_draft(draft_id)?
            .ok_or_else(|| Error::NotFound(format!("Entwurf {draft_id}")))?;
        let _guard = self.begin(&format!("Entwurf {draft_id}"))?;

        // Re-validate everything: files may have changed since prepare_post.
        let formatted = text::format_post_text(&draft.text);
        if formatted.visible_chars > MAX_POST_CHARS {
            return Err(Error::Invalid("Text ist zu lang.".into()));
        }
        let visibility = Visibility::parse(&draft.visibility).ok_or_else(|| {
            Error::Invalid(format!("Ungültige Sichtbarkeit {}", draft.visibility))
        })?;
        let dirs = self.state.cfg.media_dirs();
        let thumb = draft
            .thumbnail_path
            .as_deref()
            .map(|p| media::check_image(p, &dirs))
            .transpose()?;
        let image = draft
            .image_path
            .as_deref()
            .map(|p| media::check_image(p, &dirs))
            .transpose()?;

        let token = self.token().await?;
        let profile = self.profile(&token).await?;

        let dry = if self.state.dry_run {
            " [DRY-RUN – es wird nichts gesendet]"
        } else {
            ""
        };
        let message = format!(
            "Diesen Beitrag jetzt auf LinkedIn veröffentlichen (als {})?{dry}\n\n{}",
            profile.name.as_deref().unwrap_or(&profile.urn),
            preview(&draft)
        );
        match self
            .confirm(
                ctx,
                request_state,
                input_responses,
                &format!("publish:{draft_id}"),
                message,
            )
            .await?
        {
            Confirmation::Confirmed => {}
            Confirmation::Rejected => {
                return Ok(Ok(json!({
                    "published": false,
                    "message": "Nicht veröffentlicht – der Nutzer hat nicht bestätigt. Der Entwurf bleibt erhalten.",
                    "draft_id": draft_id,
                })));
            }
            Confirmation::InputRequired(r) => return Ok(Err(r)),
        }

        // Upload media.
        let upload = |img: media::CheckedImage| {
            let token = token.access_token.clone();
            let owner = profile.urn.clone();
            async move {
                let bytes = media::read_image(&img)?;
                if self.state.dry_run {
                    return Ok::<_, Error>("urn:li:image:DRY-RUN".to_string());
                }
                self.state
                    .api
                    .upload_image(&token, &owner, bytes, img.kind.mime())
                    .await
                    .map_err(|e| self.api_err(e))
            }
        };
        let content = if let Some(url) = &draft.link_url {
            let thumbnail = match thumb {
                Some(t) => Some(upload(t).await?),
                None => None,
            };
            Some(PostContent::Article {
                source: url.clone(),
                title: draft.link_title.clone().unwrap_or_default(),
                description: draft.link_description.clone(),
                thumbnail,
            })
        } else if let Some(img) = image {
            Some(PostContent::Image {
                id: upload(img).await?,
                alt_text: draft.image_alt.clone(),
            })
        } else {
            None
        };

        let body = linkedin::build_post_body(
            &profile.urn,
            &formatted.commentary,
            visibility,
            content.as_ref(),
        );
        if self.state.dry_run {
            return Ok(Ok(json!({
                "published": false,
                "dry_run": true,
                "message": "Dry-Run: Bestätigung erhalten, aber nichts an LinkedIn gesendet. Der Entwurf bleibt erhalten.",
                "request_body": body,
            })));
        }

        // No retry here, ever: a retried POST could create a duplicate post.
        let urn = self
            .state
            .api
            .create_post(&token.access_token, &body)
            .await
            .map_err(|e| self.api_err(e))?;
        let post = Post {
            url: linkedin::post_url(&urn),
            urn: urn.clone(),
            published_at: Local::now().to_rfc3339(),
            text: draft.text.clone(),
            link_url: draft.link_url.clone(),
            visibility: draft.visibility.clone(),
            deleted_at: None,
            hashtags: formatted.hashtags.clone(),
        };
        if let Err(e) = self
            .state
            .db
            .lock()
            .expect("lock")
            .record_published(&post, Some(draft_id))
        {
            return Err(Error::Invalid(format!(
                "Beitrag wurde veröffentlicht ({urn}), aber nicht in der lokalen Historie gespeichert: {e}"
            )));
        }
        Ok(Ok(json!({
            "published": true,
            "post_urn": post.urn,
            "post_url": post.url,
            "hashtags": post.hashtags,
            "hint": REPOST_HINT,
        })))
    }

    async fn do_delete(
        &self,
        urn: &str,
        ctx: &RequestContext<RoleServer>,
        request_state: Option<String>,
        input_responses: Option<rmcp::model::InputResponses>,
    ) -> Result<std::result::Result<Value, InputRequiredResult>> {
        let post = self
            .db()
            .get_post(urn)?
            .ok_or_else(|| {
                Error::NotFound(format!(
                    "{urn} ist nicht in der lokalen Historie – gelöscht werden können nur über diesen Server veröffentlichte Beiträge."
                ))
            })?;
        if post.deleted_at.is_some() {
            return Err(Error::Invalid(format!("{urn} wurde bereits gelöscht.")));
        }
        let _guard = self.begin(&format!("Beitrag {urn}"))?;
        let token = self.token().await?;
        let excerpt: String = post.text.chars().take(300).collect();
        let dry = if self.state.dry_run { " [DRY-RUN]" } else { "" };
        let message = format!(
            "Diesen LinkedIn-Beitrag endgültig löschen?{dry}\n\nVeröffentlicht: {}\n{}\n\n{excerpt}{}",
            post.published_at,
            post.url,
            if post.text.chars().count() > 300 {
                " …"
            } else {
                ""
            }
        );
        match self
            .confirm(
                ctx,
                request_state,
                input_responses,
                &format!("delete:{urn}"),
                message,
            )
            .await?
        {
            Confirmation::Confirmed => {}
            Confirmation::Rejected => {
                return Ok(Ok(json!({
                    "deleted": false,
                    "message": "Nicht gelöscht – der Nutzer hat nicht bestätigt.",
                })));
            }
            Confirmation::InputRequired(r) => return Ok(Err(r)),
        }
        if self.state.dry_run {
            return Ok(Ok(json!({ "deleted": false, "dry_run": true })));
        }
        self.state
            .api
            .delete_post(&token.access_token, urn)
            .await
            .map_err(|e| self.api_err(e))?;
        self.db().mark_deleted(urn, &Local::now().to_rfc3339())?;
        Ok(Ok(json!({ "deleted": true, "post_urn": urn })))
    }

    fn do_list_posts(&self, p: ListPostsParams) -> Result<Value> {
        let filter = PostFilter {
            from: date_param("from", &p.from)?,
            to: date_param("to", &p.to)?,
            hashtag: p.hashtag,
            include_deleted: p.include_deleted,
        };
        let mut posts = self.db().list_posts(&filter)?;
        let total = posts.len();
        posts.truncate(p.limit.unwrap_or(50));
        Ok(json!({ "total": total, "posts": posts }))
    }

    fn do_import(&self, p: ImportParams) -> Result<Value> {
        let path = crate::config::expand_tilde(&p.path);
        let summary = analytics::import(&self.db(), &path, p.as_of)?;
        Ok(serde_json::to_value(summary).expect("json"))
    }

    fn do_post_stats(&self, p: PostStatsParams) -> Result<Value> {
        let db = self.db();
        let stats = |post: &Post| -> Result<Value> {
            let latest = db.latest_metrics(&post.urn)?;
            Ok(json!({
                "post_urn": post.urn,
                "post_url": post.url,
                "published_at": post.published_at,
                "hashtags": post.hashtags,
                "text_excerpt": post.text.chars().take(120).collect::<String>(),
                "metrics": latest,
                "engagement_rate_percent": latest.as_ref()
                    .and_then(analytics::engagement_rate)
                    .map(analytics::round2),
            }))
        };
        match p.post_urn {
            Some(urn) => {
                let post = db
                    .get_post(&urn)?
                    .ok_or_else(|| Error::NotFound(format!("Beitrag {urn}")))?;
                let mut v = stats(&post)?;
                v["history"] = json!(db.metrics_history(&urn)?);
                Ok(v)
            }
            None => {
                let posts = db.list_posts(&PostFilter::default())?;
                let list = posts.iter().map(stats).collect::<Result<Vec<_>>>()?;
                Ok(json!({ "posts": list }))
            }
        }
    }

    fn do_hashtag_report(&self) -> Result<Value> {
        let report = analytics::hashtag_report(&self.db())?;
        Ok(json!({
            "hashtags": report,
            "note": format!(
                "Basis: letzter importierter Stand je Beitrag. `low_data` = weniger als {} Beiträge mit Kennzahlen. \
                 Externe Popularitätsdaten gibt es per API nicht.",
                analytics::LOW_DATA_THRESHOLD
            ),
        }))
    }

    async fn finish(&self, r: Result<Value>) -> CallToolResult {
        self.finish_with(r.map(|v| (v, Vec::new()))).await
    }

    async fn finish_with(&self, r: Result<(Value, Vec<String>)>) -> CallToolResult {
        match r {
            Ok((v, mut warnings)) => {
                warnings.extend(self.token_warnings().await);
                json_result(v, warnings)
            }
            Err(e) => tool_error(e),
        }
    }

    async fn finish_confirmable(
        &self,
        r: Result<std::result::Result<Value, InputRequiredResult>>,
    ) -> CallToolResponse {
        match r {
            Ok(Err(input)) => input.into(),
            Ok(Ok(v)) => self.finish(Ok(v)).await.into(),
            Err(e) => tool_error(e).into(),
        }
    }
}

#[tool_router]
impl LinkedInServer {
    #[tool(
        description = "Profil (Name, Person-URN) und Token-Gültigkeit abrufen; dient auch als Verbindungstest.",
        annotations(read_only_hint = true)
    )]
    async fn get_profile(&self) -> CallToolResult {
        let r = self.do_get_profile().await;
        self.finish(r).await
    }

    #[tool(
        description = "LinkedIn-Beitrag als Entwurf anlegen (veröffentlicht NICHTS). Gibt draft_id, \
                       Vorschau, erkannte Hashtags und Warnungen zurück. Optional Link-Karte \
                       (url, title, description, thumbnail) ODER Bild (path, alt_text); Bilder nur \
                       als lokale Dateien in den erlaubten Verzeichnissen."
    )]
    async fn prepare_post(&self, Parameters(p): Parameters<PreparePostParams>) -> CallToolResult {
        let r = self.do_prepare(p);
        self.finish_with(r).await
    }

    #[tool(
        description = "Entwurf auf LinkedIn veröffentlichen. Der Server fragt den Nutzer selbst per \
                       Rückfrage (Elicitation) mit Vorschau um Bestätigung; ohne Bestätigung wird \
                       nichts gepostet.",
        annotations(
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    async fn publish_post(
        &self,
        Parameters(p): Parameters<DraftIdParams>,
        ctx: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        InputResponses(responses): InputResponses,
    ) -> CallToolResponse {
        let r = self.do_publish(&p.draft_id, &ctx, state, responses).await;
        self.finish_confirmable(r).await
    }

    #[tool(description = "Entwurf verwerfen.")]
    async fn discard_draft(&self, Parameters(p): Parameters<DraftIdParams>) -> CallToolResult {
        let r = self.db().delete_draft(&p.draft_id).and_then(|deleted| {
            if deleted {
                Ok(json!({ "discarded": p.draft_id }))
            } else {
                Err(Error::NotFound(format!("Entwurf {}", p.draft_id)))
            }
        });
        self.finish(r).await
    }

    #[tool(
        description = "Eigenen, über diesen Server veröffentlichten Beitrag bei LinkedIn löschen. \
                       Der Server fragt den Nutzer selbst um Bestätigung.",
        annotations(destructive_hint = true, open_world_hint = true)
    )]
    async fn delete_post(
        &self,
        Parameters(p): Parameters<PostUrnParams>,
        ctx: RequestContext<RoleServer>,
        RequestState(state): RequestState,
        InputResponses(responses): InputResponses,
    ) -> CallToolResponse {
        let r = self.do_delete(&p.post_urn, &ctx, state, responses).await;
        self.finish_confirmable(r).await
    }

    #[tool(
        description = "Lokale Historie der über diesen Server veröffentlichten Beiträge, neueste zuerst; \
                       filterbar nach Zeitraum (from/to, YYYY-MM-DD) und Hashtag.",
        annotations(read_only_hint = true)
    )]
    async fn list_posts(&self, Parameters(p): Parameters<ListPostsParams>) -> CallToolResult {
        let r = self.do_list_posts(p);
        self.finish(r).await
    }

    #[tool(
        description = "LinkedIn-Analytics-Export (xlsx, Analysen → Beitragsimpressionen → Exportieren) \
                       einlesen. Nur das Blatt mit den neuesten Beiträgen und nur über diesen Server \
                       veröffentlichte Beiträge werden übernommen; Stichtag = Exportende aus dem Dateinamen."
    )]
    async fn import_analytics(&self, Parameters(p): Parameters<ImportParams>) -> CallToolResult {
        let r = self.do_import(p);
        self.finish(r).await
    }

    #[tool(
        description = "Kennzahlen (Impressions, erreichte Mitglieder, Reaktionen, Kommentare, Reposts, \
                       Engagement-Rate) eines Beitrags inkl. Verlauf oder aller Beiträge.",
        annotations(read_only_hint = true)
    )]
    async fn post_stats(&self, Parameters(p): Parameters<PostStatsParams>) -> CallToolResult {
        let r = self.do_post_stats(p);
        self.finish(r).await
    }

    #[tool(
        description = "Auswertung je Hashtag: Anzahl Beiträge, Median Impressionen, Median Reaktionen, \
                       Engagement-Rate; Kennzeichnung bei geringer Datenbasis (< 3 Beiträge).",
        annotations(read_only_hint = true)
    )]
    async fn hashtag_report(&self) -> CallToolResult {
        let r = self.do_hashtag_report();
        self.finish(r).await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for LinkedInServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new(
                "linkedin-mcp",
                env!("CARGO_PKG_VERSION"),
            ))
            .with_instructions(
                "LinkedIn-Beiträge vom persönlichen Profil. Ablauf: prepare_post → Vorschau dem \
                 Nutzer zeigen → publish_post (der Server holt die Bestätigung selbst ein). \
                 Danach an den Repost über die Company-Page erinnern. Kennzahlen: \
                 import_analytics → post_stats / hashtag_report.",
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posting_window() {
        let t = |h, m| NaiveTime::from_hms_opt(h, m, 0).unwrap();
        assert!(!in_posting_window(t(7, 59)));
        assert!(in_posting_window(t(8, 0)));
        assert!(in_posting_window(t(9, 59)));
        assert!(!in_posting_window(t(10, 0)));
        assert!(in_posting_window(t(17, 0)));
        assert!(in_posting_window(t(18, 30)));
        assert!(!in_posting_window(t(18, 31)));
    }
}
