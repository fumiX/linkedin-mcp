# Spec: LinkedIn-MCP-Server (Rust)

- **Status:** Entwurf, 2026-11-29
- **Zweck:** Beiträge (v. a. fuBlog-Artikel) vom persönlichen LinkedIn-Profil aus Claude Code posten, eigene Beitragshistorie führen, Kennzahlen auswerten, Hashtag-Wahl unterstützen.
- **Bezug:** Leitfaden [Vertrieb-Wiki LinkedIn](https://redmine.fumix.de/projects/vertrieb/wiki/LinkedIn) (persönlich posten → Company-Page repostet), Skill `blog-article` Schritt 7.

## Ziele

- Text-, Bild- und Link-Beiträge (Link-Karte **mit Thumbnail**) im persönlichen Profil veröffentlichen.
- Veröffentlichen nur nach ausdrücklicher Bestätigung durch den Nutzer – im Server erzwungen, nicht nur per Tool-Beschreibung.
- Lokale Historie aller über den Server erstellten Beiträge (Text, Link, Hashtags, Zeitpunkt).
- Kennzahlen aus dem LinkedIn-Analytics-Export importieren und je Beitrag/Hashtag auswerten.

## Nicht-Ziele (vorerst)

- Zeitgesteuertes Posten (Scheduling) – ggf. später.
- Posten oder Reposten als Unternehmensseite (bleibt manuell, siehe Leitfaden).
- Kommentartexte lesen, Personen hinter Reaktionen (`r_member_social` ist bei LinkedIn geschlossen).
- Kennzahlen per API (`r_member_postAnalytics` erfordert Community Management API → späterer Ausbau).
- Scraping, Cookies, inoffizielle Endpunkte.
- Mehrbenutzerbetrieb / gehosteter Server; kein HTTP-Modus.

## LinkedIn-Voraussetzungen

- Eigene Developer-App, verknüpft mit einer LinkedIn-Page.
- Produkte: „Sign In with LinkedIn using OpenID Connect“, „Share on LinkedIn“.
- Scopes: `openid profile email w_member_social`.
- Redirect-URL: `http://localhost:8787/callback`.
- Access-Token 60 Tage gültig, kein Refresh → erneutes `auth`.
- Header `LinkedIn-Version: YYYYMM` konfigurierbar (Versionen laufen nach ca. 12 Monaten aus).

## Architektur

- Ein Binary `linkedin-mcp`, Subcommands:
  - `auth` – OAuth-Authorization-Code-Flow mit lokalem Callback, `state`-Prüfung; Token in System-Keyring.
  - `serve` – MCP-Server über stdio (Standard).
  - `status` – Token-Gültigkeit, Profil, DB-Pfad.
- Crates: `rmcp`, `tokio`, `reqwest` (rustls), `oauth2`, `serde`/`serde_json`, `rusqlite`, `calamine`, `keyring`, `thiserror`, `tracing`.
- Daten: SQLite unter `~/.local/share/linkedin-mcp/db.sqlite`; Konfiguration unter `~/.config/linkedin-mcp/config.toml`.
- Netzwerk: ausschließlich `api.linkedin.com`, `www.linkedin.com` und von LinkedIn gelieferte Upload-URLs. Keine Telemetrie.

## Tools

| Tool | Zweck | Schreibt bei LinkedIn? |
|---|---|---|
| `get_profile` | Name, Person-URN; Verbindungstest | nein |
| `prepare_post` | Entwurf anlegen, Vorschau + Hinweise zurückgeben | nein |
| `publish_post` | Entwurf veröffentlichen (mit Bestätigung) | **ja** |
| `discard_draft` | Entwurf verwerfen | nein |
| `delete_post` | eigenen Beitrag löschen (mit Bestätigung) | **ja** |
| `list_posts` | lokale Historie, filterbar nach Zeitraum/Hashtag | nein |
| `import_analytics` | Analytics-Export (xlsx) einlesen | nein |
| `post_stats` | Kennzahlen eines oder aller Beiträge | nein |
| `hashtag_report` | Auswertung je Hashtag | nein |

### `prepare_post`

- Eingabe: `text`; optional `link { url, title, description, thumbnail }` **oder** `image { path, alt_text }`; `visibility` (`PUBLIC` Standard, `CONNECTIONS`).
- Hashtags aus `#wort` erkennen und als LinkedIn-Hashtags formatieren; übriger Text im „little text“-Format escapen.
- Ausgabe: `draft_id`, Vorschau (Klartext wie er erscheint), erkannte Hashtags, Warnungen:
  - Text > 3000 Zeichen (Fehler), Link-Karte ohne Thumbnail, mehr als 5 Hashtags,
  - aktuelle Uhrzeit außerhalb 8–10 / 17–18:30 Uhr (Leitfaden; nur Hinweis).
- Bilder/Thumbnails nur aus konfigurierten Verzeichnissen (Standard: `…/fumiX/Marketing/articles/`), Typ per Magic Bytes geprüft (JPEG, PNG, GIF). Keine URLs.

### `publish_post`

- Eingabe: `draft_id`.
- Bestätigung per **MCP-Elicitation**: der Server zeigt dem Nutzer Vorschau und fragt direkt „Veröffentlichen?“. Ohne Elicitation-Unterstützung des Clients: Abbruch mit Fehlermeldung (kein stilles Posten).
- Ablauf: Bild/Thumbnail über Images API hochladen → `POST /rest/posts` (bei Link: `content.article { source, title, description, thumbnail }`) → URN und URL speichern.
- Ausgabe: Post-URN, Post-URL, Hinweis „Repost über Company-Page (Super-Admin)“.

### `import_analytics`

- Eingabe: Pfad zur von LinkedIn exportierten Datei (Profil → Analysen → Beitragsimpressionen → Exportieren).
- Gelesen wird nur das Blatt `NEUESTE BEITRÄGE` (engl. vermutlich „Latest posts“): je Beitrag URL, Impressions, erreichte Mitglieder, Reaktionen, Kommentare, geteilte Beiträge.
- Nur Beiträge, die über den Server veröffentlicht wurden; alle anderen Zeilen und Blätter werden ignoriert.
- Zuordnung: numerische ID aus der URL (`…-share-7529276882840838144-…`) = numerischer Teil der gespeicherten Post-URN.
- Werte sind kumuliert seit Veröffentlichung → als Stand zum Exportende (aus Dateiname) speichern; erneuter Import desselben Stands überschreibt.
- Export-Datei enthält Zielgruppendaten → nicht in Git.

### `hashtag_report`

- Je Hashtag: Anzahl Beiträge, Median Impressionen, Median Reaktionen, Engagement-Rate.
- Kennzeichnung bei geringer Datenbasis (< 3 Beiträge).
- Keine externen Popularitätsdaten (gibt es per API nicht).

## Datenmodell (SQLite)

- `drafts(id, created_at, text, link_url, link_title, link_description, thumbnail_path, image_path, image_alt, visibility)`
- `posts(urn, url, published_at, text, link_url, visibility)`
- `post_hashtags(post_urn, tag)`
- `metrics(post_urn, as_of, impressions, members_reached, reactions, comments, reposts)`

## Fehlerbehandlung

- 401 / Token abgelaufen → Meldung „`linkedin-mcp auth` ausführen“; Warnung ab 7 Tage vor Ablauf in jedem Tool-Ergebnis.
- 403 → Hinweis auf fehlendes Produkt/Scope.
- 422 → LinkedIn-Fehlermeldung durchreichen (z. B. Textformat).
- 429 → keine automatische Wiederholung beim Veröffentlichen (Doppelpost-Gefahr).
- Kein Token, kein Client-Secret und kein Request-Body mit Token in Logs.

## Integration Skill `blog-article`

- Schritt 7: nach `fublog-cli publish` → `prepare_post` mit Artikel-URL, Titel, Teaser und Key Visual als Thumbnail → Nutzer prüft → `publish_post`.
- Danach Erinnerung: Repost über die fumiX-Company-Page (manuell).
- Wöchentlich (manuell): Analytics exportieren → `import_analytics` → `hashtag_report` beim Schreiben des nächsten Beitrags nutzen.

## Tests

- Unit-Tests für Text-Escaping und Hashtag-Erkennung.
- API-Client gegen Mock-Server (`wiremock`), inkl. Bild-Upload und Fehlerfälle.
- `--dry-run` für `serve`: alles außer den schreibenden LinkedIn-Aufrufen.

## Implementierungshinweise

Aus dem Review von [vlpmedialtd/linkedin-mcp](https://github.com/vlpmedialtd/linkedin-mcp) (TypeScript, MIT, Commit `d580c69`) – als Referenz lesen, nicht kopieren:

- Header bei `/rest/*`: `Authorization: Bearer …`, `LinkedIn-Version: YYYYMM`, `X-Restli-Protocol-Version: 2.0.0`.
- Person-URN: `GET /v2/userinfo` (unversioniert) → `urn:li:person:<sub>`.
- `POST /rest/posts`: Body `author, commentary, visibility, distribution { feedDistribution: MAIN_FEED, targetEntities: [], thirdPartyDistributionChannels: [] }, lifecycleState: PUBLISHED, isReshareDisabledByAuthor: false`; Post-URN steht im Response-Header `x-restli-id`.
- Link-Karte: LinkedIn liest die URL **nicht** selbst aus → `content.article { source, title, description, thumbnail: <image-URN> }` vollständig mitgeben (fehlt bei vlpmedialtd).
- Bild-Upload: `POST /rest/images?action=initializeUpload` mit `{ initializeUploadRequest: { owner } }` → `PUT` der Bytes auf `uploadUrl` mit Bearer-Token → `image`-URN verwenden.
- „little text“-Format: `\ | { } @ [ ] ( ) < > # * _ ~` mit `\` escapen; Hashtag als `{hashtag|\#|<tag>}`.
- Kommentare/Reaktionen (falls später nötig): nur die unversionierten `/v2/socialActions/…`, `/v2/reactions` funktionieren mit `w_member_social`.
- Lesen von Beiträgen/Kennzahlen per API scheitert mit 403 (`r_member_social` geschlossen, `r_member_postAnalytics` nur mit Community Management API).
- Beispiel-Export für Tests: `fumiX/Marketing/AggregateAnalytics_…_2026-11-23_2026-11-29.xlsx` – enthält echte Daten, für Testfixtures nur das Blatt `NEUESTE BEITRÄGE` mit erfundenen Werten nachbauen.

## Offene Fragen

- Unterstützt Claude Code MCP-Elicitation für stdio-Server zuverlässig? Sonst Alternative: Bestätigungscode, den nur der Nutzer sieht.
- Erwähnung der Company-Page im Text (`@fumiX`) mit `w_member_social` möglich? Testen.
- Repo-Ort (Vorschlag: `gitlab.fumix.net`, eigenes Projekt, nicht im `fumiX`-Dokumentenordner).
- Antrag Community Management API für die fumiX Informatik GmbH & Co. KG (für API-Kennzahlen)?

## Später

- Scheduling (`publish-due` per systemd-Timer).
- Kennzahlen per API nach Freigabe der Community Management API.
- Mehrere Mitarbeiter (je eigener Token, gemeinsame App).
