# Spec: LinkedIn MCP Server (Rust)

- **Status:** Draft, 2026-11-29
- **Purpose:** Post content (mainly fuBlog articles) from the personal LinkedIn profile via Claude Code, keep a history of own posts, evaluate metrics, support the choice of hashtags.
- **Context:** Guideline [Sales wiki LinkedIn](https://redmine.fumix.de/projects/vertrieb/wiki/LinkedIn) (post personally → company page reposts), skill `blog-article` step 7.

## Goals

- Publish text, image and link posts (link card **with thumbnail**) on the personal profile.
- Publish only after explicit confirmation by the user – enforced in the server, not just via the tool description.
- Local history of all posts created through the server (text, link, hashtags, time).
- Import metrics from the LinkedIn analytics export and evaluate them per post/hashtag.

## Non-goals (for now)

- Scheduled posting – possibly later.
- Posting or reposting as a company page (stays manual, see guideline).
- Reading comment texts, people behind reactions (`r_member_social` is closed by LinkedIn).
- Metrics via API (`r_member_postAnalytics` requires the Community Management API → later extension).
- Scraping, cookies, unofficial endpoints.
- Multi-user operation / hosted server; no HTTP mode.

## LinkedIn prerequisites

- Own developer app, associated with a LinkedIn page.
- Products: "Sign In with LinkedIn using OpenID Connect", "Share on LinkedIn".
- Scopes: `openid profile email w_member_social`.
- Redirect URL: `http://localhost:8787/callback`.
- Access token valid for 60 days, no refresh → run `auth` again.
- Header `LinkedIn-Version: YYYYMM` configurable (versions expire after about 12 months).

## Architecture

- One binary `linkedin-mcp`, subcommands:
  - `auth` – OAuth authorization code flow with local callback, `state` check; token in the system keyring.
  - `serve` – MCP server over stdio (default).
  - `status` – token validity, profile, DB path.
- Crates: `rmcp`, `tokio`, `reqwest` (rustls), `oauth2`, `serde`/`serde_json`, `rusqlite`, `calamine`, `keyring`, `thiserror`, `tracing`.
- Data: SQLite at `~/.local/share/linkedin-mcp/db.sqlite`; configuration at `~/.config/linkedin-mcp/config.toml`.
- Network: only `api.linkedin.com`, `www.linkedin.com` and upload URLs provided by LinkedIn. No telemetry.

## Tools

| Tool | Purpose | Writes to LinkedIn? |
|---|---|---|
| `get_profile` | Name, person URN; connection test | no |
| `prepare_post` | Create draft, return preview + hints | no |
| `publish_post` | Publish draft (with confirmation) | **yes** |
| `discard_draft` | Discard draft | no |
| `delete_post` | Delete own post (with confirmation) | **yes** |
| `list_posts` | Local history, filterable by period/hashtag | no |
| `import_analytics` | Read analytics export (xlsx) | no |
| `post_stats` | Metrics of one or all posts | no |
| `hashtag_report` | Evaluation per hashtag | no |

### `prepare_post`

- Input: `text`; optional `link { url, title, description, thumbnail }` **or** `image { path, alt_text }`; `visibility` (`PUBLIC` default, `CONNECTIONS`).
- Detect hashtags from `#word` and format them as LinkedIn hashtags; escape the remaining text in "little text" format.
- Output: `draft_id`, preview (plain text as it will appear), detected hashtags, warnings:
  - text > 3000 characters (error), link card without thumbnail, more than 5 hashtags,
  - current time outside 8–10 am / 5–6:30 pm (guideline; hint only).
- Images/thumbnails only from configured directories (default: `…/fumiX/Marketing/articles/`), type checked via magic bytes (JPEG, PNG, GIF). No URLs.

### `publish_post`

- Input: `draft_id`.
- Confirmation via **MCP elicitation**: the server shows the user the preview and asks directly "Publish?". If the client does not support elicitation: abort with an error message (no silent posting).
- Flow: upload image/thumbnail via the Images API → `POST /rest/posts` (for links: `content.article { source, title, description, thumbnail }`) → store URN and URL.
- Output: post URN, post URL, hint "Repost via company page (super admin)".

### `import_analytics`

- Input: path to the file exported from LinkedIn (profile → analytics → post impressions → export).
- Only the sheet `NEUESTE BEITRÄGE` (English presumably "Latest posts") is read: per post URL, impressions, members reached, reactions, comments, reposts.
- Only posts published through the server; all other rows and sheets are ignored.
- Matching: numeric ID from the URL (`…-share-7529276882840838144-…`) = numeric part of the stored post URN.
- Values are cumulative since publication → store as of the export end date (from the file name); re-importing the same date overwrites.
- The export file contains audience data → not in Git.

### `hashtag_report`

- Per hashtag: number of posts, median impressions, median reactions, engagement rate.
- Flag when the data basis is small (< 3 posts).
- No external popularity data (not available via API).

## Data model (SQLite)

- `drafts(id, created_at, text, link_url, link_title, link_description, thumbnail_path, image_path, image_alt, visibility)`
- `posts(urn, url, published_at, text, link_url, visibility)`
- `post_hashtags(post_urn, tag)`
- `metrics(post_urn, as_of, impressions, members_reached, reactions, comments, reposts)`

## Error handling

- 401 / token expired → message "run `linkedin-mcp auth`"; warning in every tool result from 7 days before expiry.
- 403 → hint about missing product/scope.
- 422 → pass on LinkedIn's error message (e.g. text format).
- 429 → no automatic retry when publishing (risk of duplicate posts).
- No token, no client secret and no request body containing a token in logs.

## Integration with skill `blog-article`

- Step 7: after `fublog-cli publish` → `prepare_post` with article URL, title, teaser and key visual as thumbnail → user reviews → `publish_post`.
- Afterwards reminder: repost via the fumiX company page (manual).
- Weekly (manual): export analytics → `import_analytics` → use `hashtag_report` when writing the next post.

## Tests

- Unit tests for text escaping and hashtag detection.
- API client against a mock server (`wiremock`), including image upload and error cases.
- `--dry-run` for `serve`: everything except the writing LinkedIn calls.

## Implementation notes

From the review of [vlpmedialtd/linkedin-mcp](https://github.com/vlpmedialtd/linkedin-mcp) (TypeScript, MIT, commit `d580c69`) – read as a reference, do not copy:

- Headers for `/rest/*`: `Authorization: Bearer …`, `LinkedIn-Version: YYYYMM`, `X-Restli-Protocol-Version: 2.0.0`.
- Person URN: `GET /v2/userinfo` (unversioned) → `urn:li:person:<sub>`.
- `POST /rest/posts`: body `author, commentary, visibility, distribution { feedDistribution: MAIN_FEED, targetEntities: [], thirdPartyDistributionChannels: [] }, lifecycleState: PUBLISHED, isReshareDisabledByAuthor: false`; the post URN is in the response header `x-restli-id`.
- Link card: LinkedIn does **not** read the URL itself → pass `content.article { source, title, description, thumbnail: <image URN> }` in full (missing in vlpmedialtd).
- Image upload: `POST /rest/images?action=initializeUpload` with `{ initializeUploadRequest: { owner } }` → `PUT` the bytes to `uploadUrl` with bearer token → use the `image` URN.
- "Little text" format: escape `\ | { } @ [ ] ( ) < > # * _ ~` with `\`; hashtag as `{hashtag|\#|<tag>}`.
- Comments/reactions (if needed later): only the unversioned `/v2/socialActions/…`, `/v2/reactions` work with `w_member_social`.
- Reading posts/metrics via API fails with 403 (`r_member_social` closed, `r_member_postAnalytics` only with the Community Management API).
- Sample export for tests: `fumiX/Marketing/AggregateAnalytics_…_2026-11-23_2026-11-29.xlsx` – contains real data; for test fixtures only rebuild the sheet `NEUESTE BEITRÄGE` with invented values.

## Open questions

- Does Claude Code support MCP elicitation for stdio servers reliably? Otherwise alternative: a confirmation code that only the user sees. **Resolved:** confirmed working in Claude Code.
- Is mentioning the company page in the text (`@fumiX`) possible with `w_member_social`? To be tested.
- Repo location (proposal: `gitlab.fumix.net`, own project, not in the `fumiX` documents folder). **Resolved:** `github.com/fumiX/linkedin-mcp`.
- Apply for the Community Management API for fumiX Informatik GmbH & Co. KG (for API metrics)?

## Later

- Scheduling (`publish-due` via systemd timer).
- Metrics via API once the Community Management API is approved.
- Multiple employees (each with their own token, shared app).
