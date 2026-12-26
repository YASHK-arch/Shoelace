use crate::slicer::ParsedPage;
use crate::types::{SourceKind, Warning};
use chrono::{NaiveDate, Utc};
use std::collections::HashMap;

pub fn tokenize(text: &str) -> Vec<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '_')
        .filter(|t| t.len() >= 2)
        .filter(|t| {
            !matches!(
                *t,
                "the" | "and" | "for" | "with" | "how" | "what" | "from" | "that" | "this"
                    | "into" | "in" | "of" | "to" | "is" | "are" | "on" | "does" | "can"
                    | "about" | "your" | "their" | "have" | "has"
            )
        })
        .map(|s| s.to_string())
        .collect()
}

pub fn age_days(date_str: Option<&str>) -> Option<i64> {
    let raw = date_str?;
    let date_part = raw.split('T').next().unwrap_or(raw).trim();
    let parsed = NaiveDate::parse_from_str(date_part, "%Y-%m-%d").ok()?;
    let today = Utc::now().date_naive();
    Some((today - parsed).num_days().max(0))
}

pub fn freshness_window_days(freshness: &str) -> Option<i64> {
    match freshness.trim().to_ascii_lowercase().as_str() {
        "" | "any" | "all" => None,
        "latest" | "30d" | "month" => Some(30),
        "90d" | "quarter" => Some(90),
        "recent" | "180d" | "6m" => Some(180),
        "1y" | "365d" | "year" => Some(365),
        other => other
            .strip_suffix('d')
            .unwrap_or(other)
            .parse::<i64>()
            .ok()
            .filter(|d| *d > 0),
    }
}

pub fn parse_semver_tuple(v: &str) -> Option<(u32, u32, u32)> {
    let clean = v.trim().trim_start_matches('v');
    let mut parts = clean.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn latest_versions(pages: &[ParsedPage]) -> HashMap<String, (String, (u32, u32, u32))> {
    let mut map: HashMap<String, (String, (u32, u32, u32))> = HashMap::new();
    for page in pages {
        let (Some(family), Some(ver_str)) = (&page.doc_family, &page.version) else {
            continue;
        };
        let Some(ver) = parse_semver_tuple(ver_str) else {
            continue;
        };
        match map.get(family) {
            Some((_, existing)) if *existing >= ver => {}
            _ => {
                map.insert(family.clone(), (ver_str.clone(), ver));
            }
        }
    }
    map
}

pub fn is_superseded(
    page: &ParsedPage,
    latest_map: &HashMap<String, (String, (u32, u32, u32))>,
) -> Option<String> {
    let family = page.doc_family.as_ref()?;
    let ver_str = page.version.as_ref()?;
    let ver = parse_semver_tuple(ver_str)?;
    let (latest_str, latest_ver) = latest_map.get(family)?;
    if *latest_ver > ver {
        Some(latest_str.clone())
    } else {
        None
    }
}

pub fn role_multiplier(role: &str, page: &ParsedPage) -> f64 {
    let r = role.trim().to_ascii_lowercase();
    let tag_bonus = if !r.is_empty() && page.role_tags.iter().any(|t| t == &r) {
        1.28
    } else if !r.is_empty() && !page.role_tags.is_empty() {
        0.82
    } else {
        1.0
    };

    let kind_mult = match r.as_str() {
        "student" | "study" => match page.source_kind {
            SourceKind::LocalPdf => 1.20,
            SourceKind::OfficialDocs => 1.12,
            SourceKind::PrimarySpec => 1.08,
            SourceKind::MaintainerBlog => 1.0,
            SourceKind::SeoBlog => 0.50,
            _ => 0.90,
        },
        "developer" | "engineering" | "engineer" | "dev" => match page.source_kind {
            SourceKind::OfficialDocs => 1.16,
            SourceKind::ReleaseNotes => 1.12,
            SourceKind::PrimarySpec => 1.08,
            SourceKind::LocalPdf => 1.05,
            SourceKind::MaintainerBlog => 1.02,
            SourceKind::Forum => 0.85,
            SourceKind::SeoBlog => 0.50,
            _ => 0.85,
        },
        "security" | "ops" | "sre" => match page.source_kind {
            SourceKind::ReleaseNotes => 1.18,
            SourceKind::OfficialDocs => 1.15,
            SourceKind::PrimarySpec => 1.12,
            SourceKind::SeoBlog => 0.45,
            _ => 0.85,
        },
        "sales" | "buyer" => match page.source_kind {
            SourceKind::OfficialDocs => 1.15,
            SourceKind::PrimarySpec => 1.08,
            SourceKind::SeoBlog => 0.55,
            _ => 0.92,
        },
        "researcher" => match page.source_kind {
            SourceKind::PrimarySpec => 1.20,
            SourceKind::LocalPdf => 1.16,
            SourceKind::OfficialDocs => 1.10,
            SourceKind::SeoBlog => 0.45,
            _ => 0.85,
        },
        _ => 1.0,
    };

    kind_mult * tag_bonus
}

pub fn evaluate_warnings(
    page: &ParsedPage,
    freshness: &str,
    latest_map: &HashMap<String, (String, (u32, u32, u32))>,
) -> Vec<Warning> {
    let mut warnings = page.injection_warnings.clone();

    if page.is_auth_wall {
        warnings.push(Warning {
            code: "auth_wall".to_string(),
            message: "Page returned a login/sign-in gate instead of real content.".to_string(),
            location: Some("body".to_string()),
        });
    }

    if page.is_js_shell {
        warnings.push(Warning {
            code: "js_shell".to_string(),
            message: "Page appears to require JavaScript rendering; static body is nearly empty."
                .to_string(),
            location: Some("body".to_string()),
        });
    }

    if let Some(newer) = is_superseded(page, latest_map) {
        let current = page.version.as_deref().unwrap_or("unknown");
        warnings.push(Warning {
            code: "superseded_version".to_string(),
            message: format!(
                "Covers version {current}, but newer version {newer} exists for this topic."
            ),
            location: Some("meta[name=doc-version]".to_string()),
        });
    }

    match age_days(page.date.as_deref()) {
        None => warnings.push(Warning {
            code: "missing_date".to_string(),
            message: "No publication or last-modified date found in metadata.".to_string(),
            location: Some("head".to_string()),
        }),
        Some(days) => {
            if let Some(window) = freshness_window_days(freshness) {
                if days > window {
                    warnings.push(Warning {
                        code: "stale".to_string(),
                        message: format!(
                            "Source is {days} days old, outside the requested '{freshness}' window ({window}d)."
                        ),
                        location: Some("meta[date]".to_string()),
                    });
                }
            }
        }
    }

    if page.has_seo_signals {
        warnings.push(Warning {
            code: "seo_pattern".to_string(),
            message: "Contains SEO/affiliate listicle signals; prefer primary sources.".to_string(),
            location: Some("document".to_string()),
        });
    }

    if page.source_kind.base_trust() < 0.55 {
        warnings.push(Warning {
            code: "low_trust".to_string(),
            message: format!(
                "Source type '{}' has low baseline trust ({:.2}).",
                page.source_kind.as_str(),
                page.source_kind.base_trust()
            ),
            location: None,
        });
    }

    warnings
}

pub fn compute_trust_score(
    page: &ParsedPage,
    freshness: &str,
    latest_map: &HashMap<String, (String, (u32, u32, u32))>,
) -> f64 {
    let mut score = page.source_kind.base_trust();

    if page.url.starts_with("https://") || page.url.starts_with("file:///") {
        score += 0.03;
    } else if page.url.starts_with("http://") {
        score -= 0.12;
    }

    if page.has_canonical {
        score += 0.02;
    }
    if page.has_seo_signals {
        score -= 0.25;
    }
    if page.is_js_shell || page.is_auth_wall {
        score -= 0.38;
    }
    if !page.injection_warnings.is_empty() {
        score -= 0.22;
    }
    if is_superseded(page, latest_map).is_some() {
        score -= 0.28;
    }

    match age_days(page.date.as_deref()) {
        None => score -= 0.14,
        Some(days) => {
            if let Some(window) = freshness_window_days(freshness) {
                if days > window {
                    let over = ((days - window) as f64 / window.max(30) as f64).min(1.5);
                    score -= 0.18 + 0.12 * over;
                }
            }
        }
    }

    round2(score.clamp(0.05, 0.99))
}

pub fn relevance_score(
    query_tokens: &[String],
    title: &str,
    text_lower: &str,
) -> (f64, Vec<String>) {
    if query_tokens.is_empty() {
        return (0.5, Vec::new());
    }
    let title_lower = title.to_ascii_lowercase();
    let mut matched = Vec::new();
    let mut score = 0.0;

    for tok in query_tokens {
        let in_title = title_lower.contains(tok);
        let in_body = text_lower.contains(tok);
        if in_title || in_body {
            matched.push(tok.clone());
            if in_title {
                score += 1.0;
            }
            if in_body {
                score += 0.55;
            }
        }
    }

    let max_possible = query_tokens.len() as f64 * 1.55;
    (round2((score / max_possible).clamp(0.0, 1.0)), matched)
}

pub fn slice_relevance(query_tokens: &[String], heading: &str, content: &str) -> f64 {
    let (score, _) = relevance_score(query_tokens, heading, &content.to_ascii_lowercase());
    score
}

pub fn build_why(
    page: &ParsedPage,
    matched: &[String],
    age: Option<i64>,
    freshness: &str,
    superseded_by: Option<&str>,
    trust_score: f64,
    role: &str,
) -> String {
    let mut reasons = Vec::new();

    if matched.is_empty() {
        reasons.push(format!("{} candidate for role '{role}'", page.source_kind.as_str()));
    } else {
        reasons.push(format!(
            "{} match on {}",
            page.source_kind.as_str(),
            matched
                .iter()
                .take(4)
                .map(|m| format!("'{m}'"))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }

    if !role.is_empty() && page.role_tags.iter().any(|t| t == &role.to_ascii_lowercase()) {
        reasons.push(format!("role fit ({role})"));
    }

    if let Some(ver) = &page.version {
        if let Some(newer) = superseded_by {
            reasons.push(format!("outdated v{ver} (superseded by v{newer})"));
        } else {
            reasons.push(format!("latest v{ver}"));
        }
    }

    match age {
        Some(days) => {
            if let Some(window) = freshness_window_days(freshness) {
                if days <= window {
                    reasons.push(format!("fresh ({days}d old)"));
                } else {
                    reasons.push(format!("stale ({days}d old > {window}d)"));
                }
            } else {
                reasons.push(format!("{days}d old"));
            }
        }
        None => reasons.push("no date metadata".to_string()),
    }

    if !page.injection_warnings.is_empty() {
        reasons.push(format!(
            "{} hidden instruction(s) quarantined",
            page.injection_warnings.len()
        ));
    }
    if page.has_seo_signals {
        reasons.push("penalized for SEO/affiliate signals".to_string());
    }
    if page.is_auth_wall {
        reasons.push("blocked behind login wall".to_string());
    }
    if page.is_js_shell {
        reasons.push("JS-only shell".to_string());
    }

    reasons.push(format!("trust {trust_score:.2}"));
    reasons.join("; ")
}

pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
