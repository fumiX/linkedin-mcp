//! Analytics import from a synthetic export file (invented values only).

use std::path::{Path, PathBuf};

use linkedin_mcp::analytics;
use linkedin_mcp::db::{Db, Post};
use rust_xlsxwriter::Workbook;

const HEADER: &[&str] = &[
    "URL des Beitrags",
    "Beitrag veröffentlicht am",
    "Art des Beitrags",
    "Impressions",
    "Impressions (im Netzwerk)",
    "Impressions (außerhalb des Netzwerks)",
    "Erreichte Mitglieder",
    "Neue Follower:innen",
    "Profilbesucher:innen",
    "Reaktionen",
    "Kommentare",
    "Geteilte Beiträge",
    "Gespeicherte Beiträge",
    "Gesendete Beiträge",
    "Interaktionen mit eigenen Buttons",
];

fn url(id: &str) -> String {
    format!("https://www.linkedin.com/posts/max-muster-1_thema-share-{id}-AbCd")
}

/// Rows: (post id, impressions, reached, reactions, comments, reposts).
/// Numbers are written as text, like the real export does.
fn write_export(dir: &Path, name: &str, rows: &[(&str, u32, u32, u32, u32, u32)]) -> PathBuf {
    let mut wb = Workbook::new();
    // Other sheets must be ignored.
    wb.add_worksheet()
        .set_name("AUFFINDBARKEIT")
        .unwrap()
        .write(0, 0, "x")
        .unwrap();
    let ws = wb.add_worksheet();
    ws.set_name("NEUESTE BEITRÄGE").unwrap();
    for (c, h) in HEADER.iter().enumerate() {
        ws.write(0, c as u16, *h).unwrap();
    }
    for (r, (id, imp, reach, react, comm, rep)) in rows.iter().enumerate() {
        let r = r as u32 + 1;
        let vals = [
            url(id),
            "19.11.2026".into(),
            "Artikel".into(),
            imp.to_string(),
            "40\u{a0}%".into(),
            "60\u{a0}%".into(),
            reach.to_string(),
            "0".into(),
            "1".into(),
            react.to_string(),
            comm.to_string(),
            rep.to_string(),
            "0".into(),
            "0".into(),
            "0".into(),
        ];
        for (c, v) in vals.iter().enumerate() {
            ws.write(r, c as u16, v.as_str()).unwrap();
        }
    }
    wb.add_worksheet()
        .set_name("DEMOGRAFISCHE DATEN ZU ZIELGRUP")
        .unwrap();
    let p = dir.join(name);
    wb.save(&p).unwrap();
    p
}

fn post(id: &str, tags: &[&str]) -> Post {
    let urn = format!("urn:li:share:{id}");
    Post {
        url: format!("https://www.linkedin.com/feed/update/{urn}/"),
        urn,
        published_at: "2026-11-19T09:00:00+01:00".into(),
        text: "t".into(),
        link_url: None,
        visibility: "PUBLIC".into(),
        deleted_at: None,
        hashtags: tags.iter().map(|s| s.to_string()).collect(),
    }
}

#[test]
fn imports_only_own_posts_and_reports_hashtags() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Db::open_in_memory().unwrap();
    db.record_published(&post("7000000000000000001", &["Rust", "KI"]), None)
        .unwrap();
    db.record_published(&post("7000000000000000002", &["Rust"]), None)
        .unwrap();
    db.record_published(&post("7000000000000000003", &["Rust"]), None)
        .unwrap();

    let file = write_export(
        dir.path(),
        "AggregateAnalytics_Max Muster_2026-11-23_2026-11-29.xlsx",
        &[
            ("7000000000000000001", 400, 300, 10, 2, 1),
            ("7000000000000000002", 100, 80, 2, 0, 0),
            ("7000000000000000003", 1200, 900, 30, 5, 3),
            ("7999999999999999999", 5000, 4000, 99, 9, 9), // not ours
        ],
    );

    let s = analytics::import(&db, &file, None).unwrap();
    assert_eq!(s.as_of, "2026-11-29");
    assert_eq!(s.rows_in_export, 4);
    assert_eq!(s.imported, 3);
    assert_eq!(s.ignored, 1);

    let m = db
        .latest_metrics("urn:li:share:7000000000000000001")
        .unwrap()
        .unwrap();
    assert_eq!(
        (
            m.impressions,
            m.members_reached,
            m.reactions,
            m.comments,
            m.reposts
        ),
        (400, 300, 10, 2, 1)
    );

    // Re-importing the same date overwrites; a later date adds a snapshot.
    let file2 = write_export(
        dir.path(),
        "AggregateAnalytics_Max Muster_2026-11-23_2026-11-29 (1).xlsx",
        &[("7000000000000000001", 450, 310, 11, 2, 1)],
    );
    assert!(analytics::as_of_from_filename(&file2).is_none());
    analytics::import(&db, &file2, Some("2026-11-29".into())).unwrap();
    analytics::import(&db, &file2, Some("2026-12-06".into())).unwrap();
    let h = db
        .metrics_history("urn:li:share:7000000000000000001")
        .unwrap();
    assert_eq!(h.len(), 2);
    assert_eq!(h[0].impressions, 450);

    let report = analytics::hashtag_report(&db).unwrap();
    let rust = report.iter().find(|r| r.hashtag == "rust").unwrap();
    assert_eq!(rust.posts, 3);
    assert_eq!(rust.median_impressions, Some(450.0)); // 100, 450, 1200
    assert!(!rust.low_data);
    let ki = report.iter().find(|r| r.hashtag == "ki").unwrap();
    assert!(ki.low_data);
    assert_eq!(ki.engagement_rate_percent, Some(3.11)); // 14 / 450
}

#[test]
fn rejects_file_without_posts_sheet() {
    let dir = tempfile::tempdir().unwrap();
    let mut wb = Workbook::new();
    wb.add_worksheet().set_name("ENGAGEMENT").unwrap();
    let p = dir.path().join("x_2026-11-29.xlsx");
    wb.save(&p).unwrap();
    let db = Db::open_in_memory().unwrap();
    let err = analytics::import(&db, &p, None).unwrap_err();
    assert!(err.to_string().contains("NEUESTE BEITRÄGE"), "{err}");
}
