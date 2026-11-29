//! Import of LinkedIn's analytics export (xlsx) and evaluation per post / hashtag.
//!
//! Only the sheet with the latest posts is read; every other sheet (audience
//! demographics etc.) is ignored on purpose.

use std::collections::BTreeMap;
use std::path::Path;

use calamine::{Data, Reader, open_workbook_auto};
use serde::Serialize;

use crate::db::{Db, Metrics, PostFilter};
use crate::error::{Error, Result};

const SHEET_NAMES: &[&str] = &["NEUESTE BEITRÄGE", "LATEST POSTS"];

/// Accepted header names (lowercase) per column.
const COL_URL: &[&str] = &["url des beitrags", "post url"];
const COL_IMPRESSIONS: &[&str] = &["impressions"];
const COL_REACHED: &[&str] = &["erreichte mitglieder", "members reached"];
const COL_REACTIONS: &[&str] = &["reaktionen", "reactions"];
const COL_COMMENTS: &[&str] = &["kommentare", "comments"];
const COL_REPOSTS: &[&str] = &["geteilte beiträge", "reposts", "shares"];

/// Posts below this count are flagged as low data in reports.
pub const LOW_DATA_THRESHOLD: usize = 3;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRow {
    pub url: String,
    /// Numeric activity/share id from the post URL.
    pub post_id: String,
    pub impressions: i64,
    pub members_reached: i64,
    pub reactions: i64,
    pub comments: i64,
    pub reposts: i64,
}

/// Parse the export end date from a file name like
/// `AggregateAnalytics_Name_2026-11-23_2026-11-29.xlsx`.
pub fn as_of_from_filename(path: &Path) -> Option<String> {
    let stem = path.file_stem()?.to_str()?;
    let last = stem.rsplit('_').next()?;
    chrono::NaiveDate::parse_from_str(last, "%Y-%m-%d")
        .ok()
        .map(|d| d.format("%Y-%m-%d").to_string())
}

/// Extract the numeric post id from a LinkedIn post URL
/// (`…-share-7529276882840838144-…`, `…urn:li:activity:7529…`, `…ugcPost-7529…`).
pub fn post_id_from_url(url: &str) -> Option<String> {
    for marker in [
        "share-",
        "share:",
        "activity-",
        "activity:",
        "ugcPost-",
        "ugcPost:",
    ] {
        if let Some(pos) = url.find(marker) {
            let digits: String = url[pos + marker.len()..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if digits.len() >= 10 {
                return Some(digits);
            }
        }
    }
    None
}

/// Numeric part of a post URN (`urn:li:share:123` → `123`).
pub fn post_id_from_urn(urn: &str) -> &str {
    urn.rsplit(':').next().unwrap_or(urn)
}

fn cell_str(d: &Data) -> String {
    match d {
        Data::String(s) => s.trim().to_string(),
        Data::Int(i) => i.to_string(),
        Data::Float(f) => f.to_string(),
        Data::Empty => String::new(),
        other => other.to_string(),
    }
}

/// Parse a count; the export stores numbers as text, possibly with thousands
/// separators (`1.234`, `1,234`, NBSP).
fn cell_int(d: &Data) -> Option<i64> {
    match d {
        Data::Int(i) => Some(*i),
        Data::Float(f) => Some(f.round() as i64),
        Data::String(s) => {
            let digits: String = s.chars().filter(|c| c.is_ascii_digit()).collect();
            if digits.is_empty() || s.contains('%') {
                None
            } else {
                digits.parse().ok()
            }
        }
        _ => None,
    }
}

fn find_col(header: &[String], names: &[&str]) -> Result<usize> {
    header
        .iter()
        .position(|h| names.contains(&h.to_lowercase().as_str()))
        .ok_or_else(|| Error::Analytics(format!("Spalte {:?} nicht gefunden", names[0])))
}

/// Read the latest-posts sheet of an export file.
pub fn read_export(path: &Path) -> Result<Vec<ExportRow>> {
    let mut wb = open_workbook_auto(path)
        .map_err(|e| Error::Analytics(format!("{}: {e}", path.display())))?;
    let sheet = wb
        .sheet_names()
        .into_iter()
        .find(|n| SHEET_NAMES.iter().any(|s| s.eq_ignore_ascii_case(n.trim())))
        .ok_or_else(|| {
            Error::Analytics(format!(
                "Blatt {:?} nicht gefunden – ist das der Export unter Analysen → Beitragsimpressionen?",
                SHEET_NAMES[0]
            ))
        })?;
    let range = wb
        .worksheet_range(&sheet)
        .map_err(|e| Error::Analytics(e.to_string()))?;
    let mut rows = range.rows();

    // The header row is the first row containing a URL column.
    let header: Vec<String> = loop {
        let Some(r) = rows.next() else {
            return Err(Error::Analytics("Kopfzeile nicht gefunden".into()));
        };
        let h: Vec<String> = r.iter().map(cell_str).collect();
        if h.iter()
            .any(|c| COL_URL.contains(&c.to_lowercase().as_str()))
        {
            break h;
        }
    };
    let c_url = find_col(&header, COL_URL)?;
    let c_imp = find_col(&header, COL_IMPRESSIONS)?;
    let c_reach = find_col(&header, COL_REACHED)?;
    let c_react = find_col(&header, COL_REACTIONS)?;
    let c_comm = find_col(&header, COL_COMMENTS)?;
    let c_rep = find_col(&header, COL_REPOSTS)?;

    let mut out = Vec::new();
    for r in rows {
        let get = |i: usize| r.get(i).unwrap_or(&Data::Empty);
        let url = cell_str(get(c_url));
        let Some(post_id) = post_id_from_url(&url) else {
            continue;
        };
        let num = |i: usize| cell_int(get(i)).unwrap_or(0);
        out.push(ExportRow {
            url,
            post_id,
            impressions: num(c_imp),
            members_reached: num(c_reach),
            reactions: num(c_react),
            comments: num(c_comm),
            reposts: num(c_rep),
        });
    }
    Ok(out)
}

#[derive(Debug, Serialize)]
pub struct ImportSummary {
    pub as_of: String,
    pub rows_in_export: usize,
    pub imported: usize,
    /// Rows for posts not published via this server (ignored).
    pub ignored: usize,
    pub imported_posts: Vec<String>,
}

pub fn import(db: &Db, path: &Path, as_of: Option<String>) -> Result<ImportSummary> {
    let as_of = match as_of {
        Some(d) => chrono::NaiveDate::parse_from_str(&d, "%Y-%m-%d")
            .map_err(|_| Error::Invalid(format!("as_of {d:?} ist kein Datum (YYYY-MM-DD)")))?
            .format("%Y-%m-%d")
            .to_string(),
        None => as_of_from_filename(path).ok_or_else(|| {
            Error::Invalid(
                "Stichtag nicht aus dem Dateinamen ablesbar – bitte `as_of` (YYYY-MM-DD) angeben."
                    .into(),
            )
        })?,
    };
    let rows = read_export(path)?;
    let posts = db.list_posts(&PostFilter {
        include_deleted: true,
        ..Default::default()
    })?;
    let by_id: BTreeMap<&str, &str> = posts
        .iter()
        .map(|p| (post_id_from_urn(&p.urn), p.urn.as_str()))
        .collect();

    let mut imported_posts = Vec::new();
    for row in &rows {
        if let Some(urn) = by_id.get(row.post_id.as_str()) {
            db.upsert_metrics(&Metrics {
                post_urn: urn.to_string(),
                as_of: as_of.clone(),
                impressions: row.impressions,
                members_reached: row.members_reached,
                reactions: row.reactions,
                comments: row.comments,
                reposts: row.reposts,
            })?;
            imported_posts.push(urn.to_string());
        }
    }
    Ok(ImportSummary {
        as_of,
        rows_in_export: rows.len(),
        imported: imported_posts.len(),
        ignored: rows.len() - imported_posts.len(),
        imported_posts,
    })
}

// ---- evaluation -------------------------------------------------------------

pub fn median(values: &mut [i64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable();
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2] as f64
    } else {
        (values[n / 2 - 1] + values[n / 2]) as f64 / 2.0
    })
}

/// (reactions + comments + reposts) / impressions, in percent.
pub fn engagement_rate(m: &Metrics) -> Option<f64> {
    (m.impressions > 0)
        .then(|| (m.reactions + m.comments + m.reposts) as f64 * 100.0 / m.impressions as f64)
}

#[derive(Debug, Serialize)]
pub struct HashtagStats {
    pub hashtag: String,
    pub posts: usize,
    /// Posts with imported metrics (the basis of the figures below).
    pub posts_with_metrics: usize,
    pub median_impressions: Option<f64>,
    pub median_reactions: Option<f64>,
    /// Sum of interactions / sum of impressions over the posts, in percent.
    pub engagement_rate_percent: Option<f64>,
    pub low_data: bool,
}

pub fn hashtag_report(db: &Db) -> Result<Vec<HashtagStats>> {
    let posts = db.list_posts(&PostFilter::default())?;
    let mut by_tag: BTreeMap<String, Vec<Option<Metrics>>> = BTreeMap::new();
    for p in &posts {
        let latest = db.latest_metrics(&p.urn)?;
        for tag in &p.hashtags {
            by_tag.entry(tag.clone()).or_default().push(latest.clone());
        }
    }
    let mut out: Vec<HashtagStats> = by_tag
        .into_iter()
        .map(|(tag, ms)| {
            let posts = ms.len();
            let ms: Vec<Metrics> = ms.into_iter().flatten().collect();
            let mut imp: Vec<i64> = ms.iter().map(|m| m.impressions).collect();
            let mut react: Vec<i64> = ms.iter().map(|m| m.reactions).collect();
            let total_imp: i64 = ms.iter().map(|m| m.impressions).sum();
            let total_inter: i64 = ms
                .iter()
                .map(|m| m.reactions + m.comments + m.reposts)
                .sum();
            HashtagStats {
                hashtag: tag,
                posts,
                posts_with_metrics: ms.len(),
                median_impressions: median(&mut imp),
                median_reactions: median(&mut react),
                engagement_rate_percent: (total_imp > 0)
                    .then(|| round2(total_inter as f64 * 100.0 / total_imp as f64)),
                low_data: ms.len() < LOW_DATA_THRESHOLD,
            }
        })
        .collect();
    out.sort_by(|a, b| {
        b.median_impressions
            .partial_cmp(&a.median_impressions)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.hashtag.cmp(&b.hashtag))
    });
    Ok(out)
}

pub fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_as_of() {
        let p = Path::new("/x/AggregateAnalytics_Max Muster_2026-11-23_2026-11-29.xlsx");
        assert_eq!(as_of_from_filename(p).as_deref(), Some("2026-11-29"));
        assert_eq!(as_of_from_filename(Path::new("export.xlsx")), None);
    }

    #[test]
    fn extracts_post_ids() {
        assert_eq!(
            post_id_from_url(
                "https://www.linkedin.com/posts/max-muster-123_rust-share-7529276882840838144-AbCd"
            )
            .as_deref(),
            Some("7529276882840838144")
        );
        assert_eq!(
            post_id_from_url(
                "https://www.linkedin.com/feed/update/urn:li:activity:7400000000000000001/"
            )
            .as_deref(),
            Some("7400000000000000001")
        );
        assert_eq!(
            post_id_from_url("https://www.linkedin.com/in/someone"),
            None
        );
        assert_eq!(post_id_from_urn("urn:li:share:42"), "42");
    }

    #[test]
    fn parses_counts() {
        assert_eq!(cell_int(&Data::String("1.234".into())), Some(1234));
        assert_eq!(cell_int(&Data::String("1\u{a0}234".into())), Some(1234));
        assert_eq!(cell_int(&Data::String("41\u{a0}%".into())), None);
        assert_eq!(cell_int(&Data::Float(3.0)), Some(3));
    }

    #[test]
    fn median_works() {
        assert_eq!(median(&mut []), None);
        assert_eq!(median(&mut [3, 1, 2]), Some(2.0));
        assert_eq!(median(&mut [4, 1, 2, 3]), Some(2.5));
    }
}
