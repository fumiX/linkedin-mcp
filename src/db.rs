//! Local SQLite store: drafts, published posts, hashtags and imported metrics.

use std::path::Path;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;

use crate::error::Result;

const SCHEMA_V1: &str = r#"
CREATE TABLE drafts (
    id               TEXT PRIMARY KEY,
    created_at       TEXT NOT NULL,
    text             TEXT NOT NULL,
    link_url         TEXT,
    link_title       TEXT,
    link_description TEXT,
    thumbnail_path   TEXT,
    image_path       TEXT,
    image_alt        TEXT,
    visibility       TEXT NOT NULL
);
CREATE TABLE posts (
    urn          TEXT PRIMARY KEY,
    url          TEXT NOT NULL,
    published_at TEXT NOT NULL,
    text         TEXT NOT NULL,
    link_url     TEXT,
    visibility   TEXT NOT NULL,
    deleted_at   TEXT
);
CREATE TABLE post_hashtags (
    post_urn TEXT NOT NULL REFERENCES posts(urn) ON DELETE CASCADE,
    tag      TEXT NOT NULL,
    PRIMARY KEY (post_urn, tag)
);
CREATE INDEX post_hashtags_tag ON post_hashtags(tag);
CREATE TABLE metrics (
    post_urn        TEXT NOT NULL REFERENCES posts(urn) ON DELETE CASCADE,
    as_of           TEXT NOT NULL,
    impressions     INTEGER NOT NULL,
    members_reached INTEGER NOT NULL,
    reactions       INTEGER NOT NULL,
    comments        INTEGER NOT NULL,
    reposts         INTEGER NOT NULL,
    PRIMARY KEY (post_urn, as_of)
);
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Draft {
    pub id: String,
    pub created_at: String,
    pub text: String,
    pub link_url: Option<String>,
    pub link_title: Option<String>,
    pub link_description: Option<String>,
    pub thumbnail_path: Option<String>,
    pub image_path: Option<String>,
    pub image_alt: Option<String>,
    pub visibility: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Post {
    pub urn: String,
    pub url: String,
    pub published_at: String,
    pub text: String,
    pub link_url: Option<String>,
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<String>,
    pub hashtags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Metrics {
    pub post_urn: String,
    pub as_of: String,
    pub impressions: i64,
    pub members_reached: i64,
    pub reactions: i64,
    pub comments: i64,
    pub reposts: i64,
}

#[derive(Debug, Default, Clone)]
pub struct PostFilter {
    /// Inclusive lower bound, compared against `published_at` (ISO 8601 prefix).
    pub from: Option<String>,
    /// Inclusive upper bound date (YYYY-MM-DD).
    pub to: Option<String>,
    /// Normalized hashtag.
    pub hashtag: Option<String>,
    pub include_deleted: bool,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        Self::init(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version < 1 {
            conn.execute_batch(&format!(
                "BEGIN; {SCHEMA_V1} PRAGMA user_version = 1; COMMIT;"
            ))?;
        }
        Ok(Self { conn })
    }

    // ---- drafts -------------------------------------------------------------

    pub fn insert_draft(&self, d: &Draft) -> Result<()> {
        self.conn.execute(
            "INSERT INTO drafts (id, created_at, text, link_url, link_title, link_description,
                                 thumbnail_path, image_path, image_alt, visibility)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                d.id,
                d.created_at,
                d.text,
                d.link_url,
                d.link_title,
                d.link_description,
                d.thumbnail_path,
                d.image_path,
                d.image_alt,
                d.visibility
            ],
        )?;
        Ok(())
    }

    pub fn get_draft(&self, id: &str) -> Result<Option<Draft>> {
        Ok(self
            .conn
            .query_row(
                "SELECT id, created_at, text, link_url, link_title, link_description,
                        thumbnail_path, image_path, image_alt, visibility
                 FROM drafts WHERE id = ?1",
                [id],
                |r| {
                    Ok(Draft {
                        id: r.get(0)?,
                        created_at: r.get(1)?,
                        text: r.get(2)?,
                        link_url: r.get(3)?,
                        link_title: r.get(4)?,
                        link_description: r.get(5)?,
                        thumbnail_path: r.get(6)?,
                        image_path: r.get(7)?,
                        image_alt: r.get(8)?,
                        visibility: r.get(9)?,
                    })
                },
            )
            .optional()?)
    }

    /// Returns whether a draft was deleted.
    pub fn delete_draft(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM drafts WHERE id = ?1", [id])?
            > 0)
    }

    // ---- posts --------------------------------------------------------------

    /// Store a published post and its (normalized) hashtags; removes the draft
    /// it was published from, atomically.
    pub fn record_published(&mut self, post: &Post, draft_id: Option<&str>) -> Result<()> {
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO posts (urn, url, published_at, text, link_url, visibility)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                post.urn,
                post.url,
                post.published_at,
                post.text,
                post.link_url,
                post.visibility
            ],
        )?;
        for tag in &post.hashtags {
            tx.execute(
                "INSERT OR IGNORE INTO post_hashtags (post_urn, tag) VALUES (?1, ?2)",
                params![post.urn, crate::text::normalize_tag(tag)],
            )?;
        }
        if let Some(id) = draft_id {
            tx.execute("DELETE FROM drafts WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn mark_deleted(&self, urn: &str, at: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE posts SET deleted_at = ?2 WHERE urn = ?1",
            params![urn, at],
        )?;
        Ok(())
    }

    pub fn get_post(&self, urn: &str) -> Result<Option<Post>> {
        let post = self
            .conn
            .query_row(
                "SELECT urn, url, published_at, text, link_url, visibility, deleted_at
                 FROM posts WHERE urn = ?1",
                [urn],
                row_to_post,
            )
            .optional()?;
        match post {
            Some(mut p) => {
                p.hashtags = self.hashtags_of(&p.urn)?;
                Ok(Some(p))
            }
            None => Ok(None),
        }
    }

    fn hashtags_of(&self, urn: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tag FROM post_hashtags WHERE post_urn = ?1 ORDER BY tag")?;
        let tags = stmt
            .query_map([urn], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(tags)
    }

    /// Posts, newest first.
    pub fn list_posts(&self, f: &PostFilter) -> Result<Vec<Post>> {
        let mut sql = String::from(
            "SELECT urn, url, published_at, text, link_url, visibility, deleted_at FROM posts p
             WHERE 1=1",
        );
        let mut args: Vec<String> = Vec::new();
        if let Some(from) = &f.from {
            args.push(from.clone());
            sql.push_str(&format!(" AND published_at >= ?{}", args.len()));
        }
        if let Some(to) = &f.to {
            // `to` is an inclusive date; published_at is a full timestamp.
            args.push(format!("{to}\u{10FFFF}"));
            sql.push_str(&format!(" AND published_at <= ?{}", args.len()));
        }
        if let Some(tag) = &f.hashtag {
            args.push(crate::text::normalize_tag(tag));
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM post_hashtags h WHERE h.post_urn = p.urn AND h.tag = ?{})",
                args.len()
            ));
        }
        if !f.include_deleted {
            sql.push_str(" AND deleted_at IS NULL");
        }
        sql.push_str(" ORDER BY published_at DESC");
        let mut stmt = self.conn.prepare(&sql)?;
        let posts = stmt
            .query_map(rusqlite::params_from_iter(args.iter()), row_to_post)?
            .collect::<rusqlite::Result<Vec<Post>>>()?;
        posts
            .into_iter()
            .map(|mut p| {
                p.hashtags = self.hashtags_of(&p.urn)?;
                Ok(p)
            })
            .collect()
    }

    // ---- metrics ------------------------------------------------------------

    /// Insert or overwrite the metrics of a post for a given date.
    pub fn upsert_metrics(&self, m: &Metrics) -> Result<()> {
        self.conn.execute(
            "INSERT INTO metrics (post_urn, as_of, impressions, members_reached, reactions, comments, reposts)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (post_urn, as_of) DO UPDATE SET
               impressions = excluded.impressions,
               members_reached = excluded.members_reached,
               reactions = excluded.reactions,
               comments = excluded.comments,
               reposts = excluded.reposts",
            params![
                m.post_urn,
                m.as_of,
                m.impressions,
                m.members_reached,
                m.reactions,
                m.comments,
                m.reposts
            ],
        )?;
        Ok(())
    }

    /// All metric snapshots of a post, oldest first.
    pub fn metrics_history(&self, urn: &str) -> Result<Vec<Metrics>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT post_urn, as_of, impressions, members_reached, reactions, comments, reposts
             FROM metrics WHERE post_urn = ?1 ORDER BY as_of",
        )?;
        let rows = stmt
            .query_map([urn], row_to_metrics)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn latest_metrics(&self, urn: &str) -> Result<Option<Metrics>> {
        Ok(self
            .conn
            .query_row(
                "SELECT post_urn, as_of, impressions, members_reached, reactions, comments, reposts
                 FROM metrics WHERE post_urn = ?1 ORDER BY as_of DESC LIMIT 1",
                [urn],
                row_to_metrics,
            )
            .optional()?)
    }
}

fn row_to_post(r: &rusqlite::Row<'_>) -> rusqlite::Result<Post> {
    Ok(Post {
        urn: r.get(0)?,
        url: r.get(1)?,
        published_at: r.get(2)?,
        text: r.get(3)?,
        link_url: r.get(4)?,
        visibility: r.get(5)?,
        deleted_at: r.get(6)?,
        hashtags: Vec::new(),
    })
}

fn row_to_metrics(r: &rusqlite::Row<'_>) -> rusqlite::Result<Metrics> {
    Ok(Metrics {
        post_urn: r.get(0)?,
        as_of: r.get(1)?,
        impressions: r.get(2)?,
        members_reached: r.get(3)?,
        reactions: r.get(4)?,
        comments: r.get(5)?,
        reposts: r.get(6)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn post(urn: &str, at: &str, tags: &[&str]) -> Post {
        Post {
            urn: urn.into(),
            url: format!("https://www.linkedin.com/feed/update/{urn}/"),
            published_at: at.into(),
            text: "t".into(),
            link_url: None,
            visibility: "PUBLIC".into(),
            deleted_at: None,
            hashtags: tags.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn roundtrip_posts_and_filters() {
        let mut db = Db::open_in_memory().unwrap();
        db.record_published(
            &post(
                "urn:li:share:1",
                "2026-11-01T09:00:00+01:00",
                &["Rust", "KI"],
            ),
            None,
        )
        .unwrap();
        db.record_published(
            &post("urn:li:share:2", "2026-11-20T09:00:00+01:00", &["rust"]),
            None,
        )
        .unwrap();

        let all = db.list_posts(&PostFilter::default()).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].urn, "urn:li:share:2");
        assert_eq!(all[1].hashtags, vec!["ki", "rust"]);

        let ki = db
            .list_posts(&PostFilter {
                hashtag: Some("#KI".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ki.len(), 1);

        let early = db
            .list_posts(&PostFilter {
                to: Some("2026-11-01".into()),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(early.len(), 1);
        assert_eq!(early[0].urn, "urn:li:share:1");

        db.mark_deleted("urn:li:share:1", "2026-11-29T10:00:00+01:00")
            .unwrap();
        assert_eq!(db.list_posts(&PostFilter::default()).unwrap().len(), 1);
    }

    #[test]
    fn metrics_upsert_overwrites_same_date() {
        let mut db = Db::open_in_memory().unwrap();
        db.record_published(
            &post("urn:li:share:1", "2026-11-01T09:00:00+01:00", &[]),
            None,
        )
        .unwrap();
        let mut m = Metrics {
            post_urn: "urn:li:share:1".into(),
            as_of: "2026-11-29".into(),
            impressions: 10,
            members_reached: 5,
            reactions: 1,
            comments: 0,
            reposts: 0,
        };
        db.upsert_metrics(&m).unwrap();
        m.impressions = 20;
        db.upsert_metrics(&m).unwrap();
        let h = db.metrics_history("urn:li:share:1").unwrap();
        assert_eq!(h.len(), 1);
        assert_eq!(h[0].impressions, 20);
    }

    #[test]
    fn draft_is_removed_on_publish() {
        let mut db = Db::open_in_memory().unwrap();
        let d = Draft {
            id: "d1".into(),
            created_at: "x".into(),
            text: "t".into(),
            link_url: None,
            link_title: None,
            link_description: None,
            thumbnail_path: None,
            image_path: None,
            image_alt: None,
            visibility: "PUBLIC".into(),
        };
        db.insert_draft(&d).unwrap();
        assert_eq!(db.get_draft("d1").unwrap(), Some(d));
        db.record_published(&post("urn:li:share:9", "2026", &[]), Some("d1"))
            .unwrap();
        assert!(db.get_draft("d1").unwrap().is_none());
    }
}
