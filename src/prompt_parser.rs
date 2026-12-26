use crate::types::DocumentStyle;
use serde::{Deserialize, Serialize};

pub const TRIGGER_TAG: &str = "#startup-shoelace";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ParsedPrompt {
    pub triggered: bool,
    pub raw_prompt: String,
    pub title: String,
    pub goal: String,
    pub style: DocumentStyle,
    pub agenda: Vec<String>,
    pub document_limit: usize,
    pub pdf_limit: usize,
}

pub fn detect_document_style(prompt: &str) -> DocumentStyle {
    let l = prompt.to_ascii_lowercase();
    if l.contains("arxiv")
        || l.contains("research paper")
        || l.contains("ieee")
        || l.contains("academic paper")
        || l.contains("journal paper")
        || l.contains("two-column paper")
        || l.contains("2-column paper")
    {
        DocumentStyle::Arxiv
    } else if l.contains("cheat sheet")
        || l.contains("cheatsheet")
        || l.contains("formula sheet")
        || l.contains("one-pager")
        || l.contains("compact sheet")
    {
        DocumentStyle::CompactSheet
    } else if l.contains("research report")
        || l.contains("technical report")
        || l.contains("project report")
        || l.contains("business report")
        || l.contains("whitepaper")
        || l.contains("executive report")
        || l.contains("report")
    {
        DocumentStyle::Report
    } else {
        DocumentStyle::StudyNotes
    }
}

/// Check if a raw prompt contains the case-insensitive `#startup-shoelace` trigger.
pub fn has_shoelace_trigger(prompt: &str) -> bool {
    prompt.to_ascii_lowercase().contains(TRIGGER_TAG)
}

/// Remove `#startup-shoelace` (case-insensitive) and common trailing trigger boilerplate
/// like "for this document", "for this pdf", "for this report".
fn strip_trigger_phrase(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    let Some(pos) = lower.find(TRIGGER_TAG) else {
        return text.trim().to_string();
    };

    // Also strip trailing conversational trigger intros right before `#startup-shoelace`
    // like "this is my project agenda", "use", "run", etc.
    let mut before = text[..pos].trim_end_matches(|c: char| {
        c.is_whitespace() || matches!(c, ',' | ';' | '-' | '—' | '–' | ':')
    });
    let before_lower = before.to_ascii_lowercase();
    for lead in [
        "this is my project agenda",
        "this is my agenda",
        "here is my agenda",
        "this is the agenda",
        "please run",
        "run",
    ] {
        if before_lower.ends_with(lead) {
            before = before[..before.len() - lead.len()].trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, '.' | ',' | ';' | '-' | ':')
            });
            break;
        }
    }

    let after_raw = &text[pos + TRIGGER_TAG.len()..];
    let after_lower = after_raw.trim_start().to_ascii_lowercase();

    let boilerplate_prefixes = [
        "for this document",
        "for this pdf",
        "for this report",
        "for this study guide",
        "for this file",
        "for this",
        "for it",
        "now",
        "please",
    ];

    let mut after_clean = after_raw.trim_start();
    for bp in boilerplate_prefixes {
        if after_lower.starts_with(bp) {
            after_clean = after_clean[bp.len()..].trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '.' | ',' | '!' | ';' | '-' | ':')
            });
            break;
        }
    }

    // Drop trailing layout-instruction clauses after the trigger (e.g. "keep the layout in a professional arxiv style layout")
    let after_clean_lower = after_clean.to_ascii_lowercase();
    if after_clean_lower.starts_with("keep the layout")
        || after_clean_lower.starts_with("use ")
        || after_clean_lower.starts_with("make it ")
        || after_clean_lower.starts_with("format as ")
        || after_clean_lower.starts_with("in a ")
        || after_clean_lower.starts_with("in an ")
    {
        after_clean = "";
    }

    if before.is_empty() {
        after_clean.trim().to_string()
    } else if after_clean.is_empty() {
        before.trim().to_string()
    } else {
        format!("{}\n{}", before.trim(), after_clean.trim())
    }
}

fn strip_markdown_emphasis(s: &str) -> String {
    s.replace("**", "").replace("__", "")
}

fn clean_title(raw: &str) -> String {
    let mut s = collapse_spaces(&strip_markdown_emphasis(raw));
    // Strip leading labels like "Project Title:", "Document Title:", "Title:"
    for prefix in [
        "project title:",
        "document title:",
        "report title:",
        "paper title:",
        "title:",
    ] {
        if s.to_ascii_lowercase().starts_with(prefix) {
            s = s[prefix.len()..].trim().to_string();
        }
    }
    // Strip trailing orphan "Project" / "Document" that belonged to "**Project Agenda:**"
    for suffix in [" project", " document", " report", " paper"] {
        if s.to_ascii_lowercase().ends_with(suffix) {
            s = s[..s.len() - suffix.len()].trim().to_string();
        }
    }
    s.trim_matches(|c: char| matches!(c, ',' | ';' | '-' | '—' | '–' | ':' | '*'))
        .trim()
        .to_string()
}

fn clean_item(raw: &str) -> String {
    let owned = strip_markdown_emphasis(raw);
    let mut s = owned.trim();
    // Strip leading bullets or list numbers: "- ", "* ", "• ", "1. ", "1) "
    for prefix in ["- ", "* ", "• ", "– ", "— "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim();
        }
    }
    if let Some(idx) = s.find(|c: char| c == '.' || c == ')') {
        if idx > 0 && idx <= 3 && s[..idx].chars().all(|c| c.is_ascii_digit()) {
            s = s[idx + 1..].trim();
        }
    }
    // If the item is "Heading: Long explanation sentence...", keep the concise heading as the agenda slot title!
    if let Some(colon) = s.find(':') {
        let head = s[..colon].trim();
        let tail = s[colon + 1..].trim();
        if !head.is_empty() && head.len() <= 80 && tail.len() > 35 {
            s = head;
        }
    }
    s.trim_matches(|c: char| matches!(c, ',' | ';' | '.' | '*' | ':'))
        .trim()
        .to_string()
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Find the byte index of the standalone word `agenda` (case-insensitive).
fn find_agenda_keyword(text: &str) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = "agenda";
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find(needle) {
        let start = search_from + rel;
        let end = start + needle.len();
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return Some((start, end));
        }
        search_from = end;
    }
    None
}

/// Extract goal prefix + first agenda item from a lead line like:
/// `"exam notes for Matrix properties"` -> `("exam notes", "Matrix properties")`
/// `"shortened study guide: Matrix properties"` -> `("shortened study guide", "Matrix properties")`
fn split_goal_and_first_item(line: &str) -> (Option<String>, String) {
    let trimmed = line.trim();
    let lower = trimmed.to_ascii_lowercase();

    // Pattern 1: "<goal> for <first_topic>" (e.g. "exam notes for Matrix properties")
    if let Some(pos) = lower.find(" for ") {
        let left = trimmed[..pos].trim();
        let right = trimmed[pos + 5..].trim();
        if !left.is_empty() && !right.is_empty() && left.len() <= 60 {
            return (Some(left.to_string()), right.to_string());
        }
    }

    // Pattern 2: "<goal>: <first_topic>"
    if let Some(pos) = trimmed.find(':') {
        let left = trimmed[..pos].trim();
        let right = trimmed[pos + 1..].trim();
        if !left.is_empty() && !right.is_empty() && left.len() <= 45 {
            return (Some(left.to_string()), right.to_string());
        }
    }

    (None, trimmed.to_string())
}

/// Deterministically parse a natural freeform user prompt containing `#startup-shoelace`
/// into exact title, goal, and ordered agenda items with ZERO hallucinated items.
pub fn parse_shoelace_prompt(raw_prompt: &str) -> Result<ParsedPrompt, String> {
    if !has_shoelace_trigger(raw_prompt) {
        return Err(format!(
            "Prompt does not contain required trigger '{TRIGGER_TAG}' (case-insensitive)."
        ));
    }

    let cleaned_full = strip_trigger_phrase(raw_prompt);
    let mut title = String::new();
    let mut goal = String::new();
    let mut agenda: Vec<String> = Vec::new();

    if let Some((ag_start, ag_end)) = find_agenda_keyword(&cleaned_full) {
        let before_agenda = &cleaned_full[..ag_start];
        title = clean_title(before_agenda);

        // Only strip inline separators (':', '*', '-', spaces) immediately following "Agenda",
        // stopping BEFORE any newline so leading bullet markers (`* `, `- `) on the next line stay intact!
        let after_agenda = cleaned_full[ag_end..]
            .trim_start_matches(|c: char| matches!(c, ' ' | '\t' | ':' | '-' | '—' | '–' | '=' | ',' | '*'))
            .trim_start_matches(['\r', '\n']);

        let raw_lines: Vec<&str> = after_agenda
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !strip_markdown_emphasis(l).trim().is_empty())
            .collect();

        if let Some((first_line, rest_lines)) = raw_lines.split_first() {
            let first_clean_emph = strip_markdown_emphasis(first_line);
            let is_bullet = first_line.starts_with('*') || first_line.starts_with('-');
            let (maybe_goal, first_part) = if is_bullet {
                (None, first_clean_emph)
            } else {
                split_goal_and_first_item(&first_clean_emph)
            };
            if let Some(g) = maybe_goal {
                goal = g;
            }

            if rest_lines.is_empty() {
                // Single-line comma/semicolon-separated agenda
                for piece in first_part.split([',', ';']) {
                    let item = clean_item(piece);
                    if !item.is_empty() {
                        agenda.push(item);
                    }
                }
            } else {
                let first_item = clean_item(&first_part);
                if !first_item.is_empty() {
                    agenda.push(first_item);
                }
                for line in rest_lines {
                    let item = clean_item(line);
                    if !item.is_empty() {
                        agenda.push(item);
                    }
                }
            }
        }
    } else {
        // No explicit "agenda" keyword: first line is title, subsequent lines are agenda items.
        let raw_lines: Vec<&str> = cleaned_full
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !strip_markdown_emphasis(l).trim().is_empty())
            .collect();
        if let Some((first, rest)) = raw_lines.split_first() {
            title = clean_title(first);
            for line in rest {
                let item = clean_item(line);
                if !item.is_empty() {
                    agenda.push(item);
                }
            }
        }
    }

    // Deduplicate agenda while preserving exact order
    let mut deduped = Vec::new();
    for item in agenda {
        if !deduped
            .iter()
            .any(|existing: &String| existing.eq_ignore_ascii_case(&item))
        {
            deduped.push(item);
        }
    }

    if title.is_empty() {
        title = deduped
            .first()
            .cloned()
            .unwrap_or_else(|| "Shoelace Document".to_string());
    }

    if goal.is_empty() {
        goal = "Single source-grounded document strictly following the user prompt and agenda (no hallucinated content).".to_string();
    } else {
        goal = format!(
            "{goal} — strictly grounded in selected sources (1 document, 1 PDF, no hallucination)."
        );
    }

    let style = detect_document_style(raw_prompt);

    Ok(ParsedPrompt {
        triggered: true,
        raw_prompt: raw_prompt.trim().to_string(),
        title,
        goal,
        style,
        agenda: deduped,
        document_limit: 1,
        pdf_limit: 1,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_exact_user_mlf_prompt() {
        let prompt = "\
MLF Complete Preparation — Topic 1:
Linear Algebra, agenda - exam notes for Matrix properties
Eigenvalues and eigenvectors
Hermitian and unitary matrices
Positive semidefinite matrices
Rank and nullspaces
Singular Value Decomposition (SVD)
Least Squares
PCA, #startup-shoelace for this document";

        let parsed = parse_shoelace_prompt(prompt).expect("should parse trigger prompt");
        assert!(parsed.triggered);
        assert_eq!(
            parsed.title,
            "MLF Complete Preparation — Topic 1: Linear Algebra"
        );
        assert!(parsed.goal.starts_with("exam notes"));
        assert_eq!(parsed.document_limit, 1);
        assert_eq!(parsed.pdf_limit, 1);
        assert_eq!(
            parsed.agenda,
            vec![
                "Matrix properties",
                "Eigenvalues and eigenvectors",
                "Hermitian and unitary matrices",
                "Positive semidefinite matrices",
                "Rank and nullspaces",
                "Singular Value Decomposition (SVD)",
                "Least Squares",
                "PCA",
            ]
        );
    }

    #[test]
    fn trigger_is_case_insensitive_and_required() {
        assert!(has_shoelace_trigger("Build notes #STARTUP-SHOELACE now"));
        assert!(has_shoelace_trigger("#Startup-Shoelace topic"));
        assert!(!has_shoelace_trigger("Build notes without trigger"));
        assert!(parse_shoelace_prompt("Just some text").is_err());
    }

    #[test]
    fn detects_arxiv_report_and_compact_styles_from_prompt() {
        let p_arxiv = parse_shoelace_prompt(
            "Attention Mechanisms Survey, agenda - arXiv research paper for Introduction\nMethodology\nResults, #startup-shoelace",
        )
        .unwrap();
        assert_eq!(p_arxiv.style, DocumentStyle::Arxiv);

        let p_report = parse_shoelace_prompt(
            "Q4 Infrastructure Audit, agenda - technical report for Overview\nMetrics, #startup-shoelace",
        )
        .unwrap();
        assert_eq!(p_report.style, DocumentStyle::Report);

        let p_sheet = parse_shoelace_prompt(
            "Linear Algebra, agenda - formula sheet for Norms\nSVD, #startup-shoelace",
        )
        .unwrap();
        assert_eq!(p_sheet.style, DocumentStyle::CompactSheet);
    }

    #[test]
    fn parses_markdown_project_title_and_arxiv_agenda_cleanly() {
        let prompt = "**Project Title:**\nMulti-Generation Daz 3D (Genesis 8, 8.1 & 9) to Rigged MetaHuman Conversion Pipeline\n\n**Project Agenda:**\n* **Compatibility Matrix & Scope Definition:** Audit supported Daz 3D generations and map structural differences.\n* **Source Asset Standardization:** Establish a repeatable Daz Studio preparation workflow covering neutral A-pose setup.\n* **Validation, QA & Archival Formatting:** Establish rig deformation checks and archive format. this is my project agenda #startup-shoelace for it, keep the layout in a professional arxiv style layout";

        let parsed = parse_shoelace_prompt(prompt).unwrap();
        assert_eq!(
            parsed.title,
            "Multi-Generation Daz 3D (Genesis 8, 8.1 & 9) to Rigged MetaHuman Conversion Pipeline"
        );
        assert_eq!(parsed.style, DocumentStyle::Arxiv);
        assert_eq!(
            parsed.agenda,
            vec![
                "Compatibility Matrix & Scope Definition",
                "Source Asset Standardization",
                "Validation, QA & Archival Formatting",
            ]
        );
    }
}
