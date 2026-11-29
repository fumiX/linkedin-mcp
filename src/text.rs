//! Post text handling: hashtag detection and LinkedIn "little text" escaping.
//!
//! LinkedIn's `commentary` field uses the "little text" format, in which
//! `\ | { } @ [ ] ( ) < > # * _ ~` are reserved and must be escaped with `\`.
//! Hashtags are written as templates: `{hashtag|\#|<tag>}`.

/// Maximum length of a post's commentary.
pub const MAX_POST_CHARS: usize = 3000;
/// Above this many hashtags a warning is emitted.
pub const MAX_RECOMMENDED_HASHTAGS: usize = 5;

const RESERVED: &[char] = &[
    '\\', '|', '{', '}', '@', '[', ']', '(', ')', '<', '>', '#', '*', '_', '~',
];

/// Characters (besides whitespace) after which a `#` may start a hashtag.
/// Notably excludes `/`, so URL fragments (`…/#top`) stay literal.
const HASHTAG_OPENERS: &[char] = &['(', '[', '{', '"', '\'', '„', '“', '‚', '‘', '«', '»'];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedText {
    /// Text for the `commentary` field (little text format).
    pub commentary: String,
    /// Hashtags in order of first appearance, as written (without `#`), deduplicated
    /// case-insensitively.
    pub hashtags: Vec<String>,
    /// Number of visible characters (what LinkedIn counts against the limit).
    pub visible_chars: usize,
}

/// Escape all reserved little-text characters.
pub fn escape_little_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + s.len() / 8);
    for c in s.chars() {
        if RESERVED.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Normalized form of a hashtag used for storage and grouping.
pub fn normalize_tag(tag: &str) -> String {
    tag.trim_start_matches('#').to_lowercase()
}

/// Convert user text into LinkedIn commentary, turning `#word` into hashtag templates.
///
/// A `#` starts a hashtag if it is at the start, after whitespace or an opening
/// bracket/quote, and is
/// followed by letters/digits containing at least one letter. Everything else is
/// escaped literally.
pub fn format_post_text(text: &str) -> FormattedText {
    let chars: Vec<char> = text.chars().collect();
    let mut commentary = String::with_capacity(text.len() + 32);
    let mut hashtags: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '#' {
            let prev_ok = i == 0 || {
                let p = chars[i - 1];
                p.is_whitespace() || HASHTAG_OPENERS.contains(&p)
            };
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_alphanumeric() {
                j += 1;
            }
            let tag: String = chars[i + 1..j].iter().collect();
            if prev_ok && tag.chars().any(char::is_alphabetic) {
                commentary.push_str("{hashtag|\\#|");
                commentary.push_str(&tag);
                commentary.push('}');
                if !hashtags
                    .iter()
                    .any(|t| normalize_tag(t) == normalize_tag(&tag))
                {
                    hashtags.push(tag);
                }
                i = j;
                continue;
            }
        }
        if RESERVED.contains(&c) {
            commentary.push('\\');
        }
        commentary.push(c);
        i += 1;
    }
    FormattedText {
        commentary,
        hashtags,
        visible_chars: chars.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escapes_all_reserved_characters() {
        assert_eq!(
            escape_little_text(r"a\b|c{d}e@f[g]h(i)j<k>l#m*n_o~p"),
            r"a\\b\|c\{d\}e\@f\[g\]h\(i\)j\<k\>l\#m\*n\_o\~p"
        );
    }

    #[test]
    fn plain_text_unchanged() {
        let f = format_post_text("Hallo Welt! Größe: 3 + 4 = 7.");
        assert_eq!(f.commentary, "Hallo Welt! Größe: 3 + 4 = 7.");
        assert!(f.hashtags.is_empty());
    }

    #[test]
    fn converts_hashtags() {
        let f = format_post_text("Neuer Artikel #Rust und #KI.\n#MCP");
        assert_eq!(
            f.commentary,
            "Neuer Artikel {hashtag|\\#|Rust} und {hashtag|\\#|KI}.\n{hashtag|\\#|MCP}"
        );
        assert_eq!(f.hashtags, vec!["Rust", "KI", "MCP"]);
    }

    #[test]
    fn hashtag_with_umlauts_and_digits() {
        let f = format_post_text("#Künstliche_Intelligenz #web3");
        assert_eq!(
            f.commentary,
            "{hashtag|\\#|Künstliche}\\_Intelligenz {hashtag|\\#|web3}"
        );
        assert_eq!(f.hashtags, vec!["Künstliche", "web3"]);
    }

    #[test]
    fn non_hashtags_are_escaped() {
        // number only, inside a word, double hash, lone hash, URL fragment
        let f = format_post_text("Platz #1, C#, ##x, # , https://a.de/#top");
        assert_eq!(
            f.commentary,
            "Platz \\#1, C\\#, \\#\\#x, \\# , https://a.de/\\#top"
        );
        assert!(f.hashtags.is_empty());
    }

    #[test]
    fn hashtags_after_punctuation() {
        let f = format_post_text("(#Rust) \"#Go\"");
        assert_eq!(
            f.commentary,
            "\\({hashtag|\\#|Rust}\\) \"{hashtag|\\#|Go}\""
        );
    }

    #[test]
    fn hashtags_deduplicated_case_insensitive() {
        let f = format_post_text("#Rust #rust #RUST");
        assert_eq!(f.hashtags, vec!["Rust"]);
        assert_eq!(normalize_tag("#RuSt"), "rust");
    }

    #[test]
    fn counts_chars_not_bytes() {
        assert_eq!(format_post_text("äöü").visible_chars, 3);
    }

    #[test]
    fn mention_is_escaped() {
        assert_eq!(format_post_text("@fumiX").commentary, "\\@fumiX");
    }
}
