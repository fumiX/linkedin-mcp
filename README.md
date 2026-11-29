# linkedin-mcp

MCP-Server (stdio) zum Posten auf dem persönlichen LinkedIn-Profil aus Claude Code,
mit lokaler Beitragshistorie und Auswertung des LinkedIn-Analytics-Exports.
Spezifikation: [`linkedin-mcp-spec.md`](linkedin-mcp-spec.md).

## Einrichtung

1. LinkedIn-Developer-App mit den Produkten „Sign In with LinkedIn using OpenID Connect“
   und „Share on LinkedIn“; Redirect-URL `http://localhost:8787/callback`.
2. `~/.config/linkedin-mcp/config.toml`:

   ```toml
   client_id = "<Client ID>"
   linkedin_version = "202610"          # YYYYMM, läuft nach ~12 Monaten aus
   media_dirs = ["~/Dokumente/fumiX/Marketing/articles"]
   redirect_port = 8787
   ```

3. `cargo install --path .`
4. `linkedin-mcp auth` – fragt einmalig das Client-Secret ab (oder `LINKEDIN_CLIENT_SECRET`)
   und legt Secret und Token im System-Keyring ab. Der Token gilt 60 Tage.
5. In Claude Code registrieren:

   ```sh
   claude mcp add linkedin -- linkedin-mcp serve
   # zum Testen ohne schreibende LinkedIn-Aufrufe:
   claude mcp add linkedin-dry -- linkedin-mcp serve --dry-run
   ```

`linkedin-mcp status` zeigt Token-Gültigkeit, Profil und Pfade; `linkedin-mcp logout`
entfernt den Token.

## Tools

| Tool | Zweck |
|---|---|
| `get_profile` | Name, Person-URN, Token-Ablauf |
| `prepare_post` | Entwurf mit Vorschau, Hashtags, Warnungen (postet nichts) |
| `publish_post` | Entwurf veröffentlichen – **Bestätigung durch den Nutzer per Elicitation, im Server erzwungen** |
| `discard_draft` | Entwurf verwerfen |
| `delete_post` | eigenen Beitrag löschen (ebenfalls mit Bestätigung) |
| `list_posts` | lokale Historie, Filter Zeitraum/Hashtag |
| `import_analytics` | Analytics-Export (xlsx) einlesen |
| `post_stats` | Kennzahlen je Beitrag inkl. Verlauf |
| `hashtag_report` | Median Impressionen/Reaktionen und Engagement-Rate je Hashtag |

Die Bestätigung läuft bei Protokoll ≤ 2025-11-25 als Server→Client-Elicitation, ab
2026-07-28 als Multi-Round-Trip (`InputRequiredResult`, an eine einmalige Nonce gebunden).
Unterstützt der Client keine Elicitation, wird nicht gepostet.

## Daten

- SQLite: `~/.local/share/linkedin-mcp/db.sqlite`
- Token und Client-Secret: System-Keyring (Dienst `linkedin-mcp`)
- Analytics-Exporte enthalten Zielgruppendaten – `*.xlsx` ist per `.gitignore` ausgeschlossen.

## Entwicklung

```sh
cargo test     # Unit-Tests, wiremock-API-Tests, MCP-End-to-End-Tests der Bestätigung
LINKEDIN_MCP_LOG=debug linkedin-mcp serve   # Logs gehen nach stderr
```
