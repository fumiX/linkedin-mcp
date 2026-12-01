# linkedin-mcp

MCP server (stdio) for posting to your personal LinkedIn profile from Claude Code,
with a local post history and evaluation of the LinkedIn analytics export.
Specification: [`linkedin-mcp-spec.md`](linkedin-mcp-spec.md).

## Setup

1. Create a LinkedIn developer app at <https://www.linkedin.com/developers/apps> with the
   products "Sign In with LinkedIn using OpenID Connect" and "Share on LinkedIn"; add the
   redirect URL `http://localhost:8787/callback` (it must match exactly).
2. Create `~/.config/linkedin-mcp/config.toml`:

   ```toml
   client_id = "<Client ID>"
   linkedin_version = "202610"          # YYYYMM, expires after ~12 months
   media_dirs = ["~/Pictures/linkedin"]    # images/thumbnails may only come from here
   redirect_port = 8787
   ```

3. `cargo install --path .`
4. `linkedin-mcp auth` – asks once for the client secret (or reads `LINKEDIN_CLIENT_SECRET`)
   and stores secret and token in the system keyring. The token is valid for 60 days.
5. Register it with Claude Code:

   ```sh
   claude mcp add linkedin -- linkedin-mcp serve
   # for testing without any writing LinkedIn calls:
   claude mcp add linkedin-dry -- linkedin-mcp serve --dry-run
   ```

`linkedin-mcp status` shows token validity, profile and paths; `linkedin-mcp logout`
removes the token.

## Tools

| Tool | Purpose |
|---|---|
| `get_profile` | Name, person URN, token expiry |
| `prepare_post` | Draft with preview, hashtags and warnings (posts nothing) |
| `publish_post` | Publish a draft – **user confirmation via elicitation, enforced in the server** |
| `discard_draft` | Discard a draft |
| `delete_post` | Delete an own post (also requires confirmation) |
| `list_posts` | Local history, filter by period/hashtag |
| `import_analytics` | Import the analytics export (xlsx) |
| `post_stats` | Metrics per post including history |
| `hashtag_report` | Median impressions/reactions and engagement rate per hashtag |

With protocol versions up to 2025-11-25 the confirmation is a server-to-client elicitation
request; from 2026-07-28 on it is a multi-round trip (`InputRequiredResult`, bound to a
single-use nonce). If the client does not support elicitation, nothing is posted.

## Data

- SQLite: `~/.local/share/linkedin-mcp/db.sqlite`
- Token and client secret: system keyring (service `linkedin-mcp`)
- Analytics exports contain audience data – `*.xlsx` is excluded via `.gitignore`.

## Development

```sh
cargo test     # unit tests, wiremock API tests, MCP end-to-end tests of the confirmation flow
LINKEDIN_MCP_LOG=debug linkedin-mcp serve   # logs go to stderr
```

CI (GitHub Actions) runs `cargo fmt --check`, `cargo clippy` and `cargo test` on every
pull request; Dependabot keeps crates and actions up to date.

## License

[MIT](LICENSE)
