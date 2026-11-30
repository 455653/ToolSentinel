//! T10a: Deterministic local Chinese/English multi-tag classifier with scoring & explainable reasons (Ch.13).

use crate::catalog::db::TagInput;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::sync::OnceLock;

pub const CLASSIFY_DICT_VERSION: &str = "classify-dict-v1";
const DICT_JSON: &str = include_str!("../resources/classify_dict_v1.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DictFile {
    version: String,
    threshold: i32,
    categories: Vec<CategoryRule>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategoryRule {
    tag: String,
    rule_id: String,
    keywords: Vec<String>,
    #[serde(default)]
    cooccur_keywords: Vec<String>,
    #[serde(default)]
    cooccur_required: Vec<String>,
}

fn load_dict() -> &'static DictFile {
    static DICT: OnceLock<DictFile> = OnceLock::new();
    DICT.get_or_init(|| {
        serde_json::from_str(DICT_JSON).expect("embedded classify_dict_v1.json must be valid")
    })
}

pub fn dictionary_version() -> &'static str {
    &load_dict().version
}

/// ASCII word-boundary check for short ASCII tokens (e.g. `go`, `ui`, `db`, `ci`, `cd`, `web`),
/// substring match for CJK or longer phrases.
fn field_matches_keyword(field_lower: &str, kw_lower: &str) -> bool {
    if kw_lower.is_empty() || field_lower.is_empty() {
        return false;
    }
    let is_short_ascii = kw_lower.is_ascii() && kw_lower.len() <= 4;
    if !is_short_ascii {
        return field_lower.contains(kw_lower);
    }

    let bytes = field_lower.as_bytes();
    let kw_bytes = kw_lower.as_bytes();
    let mut start = 0;
    while let Some(pos) = field_lower[start..].find(kw_lower) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let end = abs + kw_bytes.len();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

#[derive(Debug, Clone)]
pub struct ClassificationOutcome {
    pub tags: Vec<TagInput>,
    pub primary_tag: String,
    pub alias_tags_text: String,
}

/// Classify an extension record using weighted field hits:
/// - normalized name / explicit key: +5
/// - description / summary: +3
/// - guide titles: +2
///
/// Each keyword counted at most once per field; threshold >= 3.
pub fn classify_entry(name: &str, summary: &str, guide_titles: &[&str]) -> ClassificationOutcome {
    let dict = load_dict();
    let name_l = name.to_lowercase();
    let summary_l = summary.to_lowercase();
    let titles_l = guide_titles.join(" ").to_lowercase();
    let combined_l = format!("{name_l} {summary_l} {titles_l}");

    let mut scored: Vec<(i32, TagInput, BTreeSet<String>)> = Vec::new();

    for cat in &dict.categories {
        let mut score = 0i32;
        let mut reasons: Vec<String> = Vec::new();
        let mut matched_aliases: BTreeSet<String> = BTreeSet::new();

        for kw in &cat.keywords {
            let kw_l = kw.to_lowercase();
            let mut hit_here = false;
            if field_matches_keyword(&name_l, &kw_l) {
                score += 5;
                if reasons.len() < 2 {
                    reasons.push(format!("名称含 {kw}"));
                }
                hit_here = true;
            }
            if field_matches_keyword(&summary_l, &kw_l) {
                score += 3;
                if reasons.len() < 2 {
                    reasons.push(format!("描述含 {kw}"));
                }
                hit_here = true;
            }
            if field_matches_keyword(&titles_l, &kw_l) {
                score += 2;
                if reasons.len() < 2 {
                    reasons.push(format!("指南标题含 {kw}"));
                }
                hit_here = true;
            }
            if hit_here {
                matched_aliases.insert(kw_l);
            }
        }

        // Ambiguous short keywords (e.g. `web`, `go`) only count if a required co-occurring word is present.
        if !cat.cooccur_keywords.is_empty()
            && cat
                .cooccur_required
                .iter()
                .any(|req| field_matches_keyword(&combined_l, &req.to_lowercase()))
        {
            for kw in &cat.cooccur_keywords {
                let kw_l = kw.to_lowercase();
                if field_matches_keyword(&name_l, &kw_l) {
                    score += 5;
                    reasons.push(format!("共现词 {kw}"));
                    matched_aliases.insert(kw_l);
                } else if field_matches_keyword(&summary_l, &kw_l) {
                    score += 3;
                    reasons.push(format!("共现词 {kw}"));
                    matched_aliases.insert(kw_l);
                }
            }
        }

        if score >= dict.threshold {
            let reason = format!("{} → {}", reasons.join("、"), cat.tag);
            scored.push((
                score,
                TagInput {
                    tag: cat.tag.clone(),
                    rule_id: cat.rule_id.clone(),
                    reason,
                },
                matched_aliases,
            ));
        }
    }

    // Sort highest score first; deterministic tie-break by tag name.
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.tag.cmp(&b.1.tag)));

    if scored.is_empty() {
        return ClassificationOutcome {
            tags: vec![TagInput {
                tag: "未分类".to_string(),
                rule_id: "cat_fallback_v1".to_string(),
                reason: "无足够关键词证据，归入未分类".to_string(),
            }],
            primary_tag: "未分类".to_string(),
            alias_tags_text: "未分类".to_string(),
        };
    }

    let primary_tag = scored[0].1.tag.clone();
    let mut alias_tokens: BTreeSet<String> = BTreeSet::new();
    let mut tags = Vec::with_capacity(scored.len());
    for (_, tag_input, aliases) in scored {
        alias_tokens.insert(tag_input.tag.to_lowercase());
        for a in aliases {
            alias_tokens.insert(a);
        }
        tags.push(tag_input);
    }

    let alias_tags_text = alias_tokens.into_iter().collect::<Vec<_>>().join(" ");
    ClassificationOutcome {
        tags,
        primary_tag,
        alias_tags_text,
    }
}
