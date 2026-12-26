use crate::types::{Slice, SliceKind, SourceKind, TableData, Warning};
use scraper::{ElementRef, Html, Selector};
use sha2::{Digest, Sha256};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ParsedPage {
    pub url: String,
    pub title: String,
    pub date: Option<String>,
    pub source_kind: SourceKind,
    pub doc_family: Option<String>,
    pub version: Option<String>,
    pub role_tags: Vec<String>,
    pub has_canonical: bool,
    pub is_js_shell: bool,
    pub is_auth_wall: bool,
    pub has_seo_signals: bool,
    pub injection_warnings: Vec<Warning>,
    pub content_hash: String,
    pub full_page_tokens: usize,
    pub full_text_lower: String,
    pub slices: Vec<Slice>,
}

pub fn sha256_short(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let full = hex::encode(hasher.finalize());
    format!("sha256:{}", &full[..16])
}

pub fn estimate_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        (chars + 3) / 4
    }
}

pub fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn truncate_preview(text: &str, max_chars: usize) -> String {
    let collapsed = collapse_ws(text);
    if collapsed.chars().count() <= max_chars {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(max_chars).collect();
    out.push('…');
    out
}

pub fn best_backing_sentence(content: &str, query_or_claim: &str) -> (Option<String>, f64) {
    let sentences: Vec<String> = content
        .split(['\n', '.', '!', '?'])
        .map(|s| s.trim())
        .filter(|s| s.len() >= 12)
        .map(|s| s.to_string())
        .collect();

    if sentences.is_empty() {
        let trimmed = content.trim();
        return if trimmed.is_empty() {
            (None, 0.0)
        } else {
            (Some(truncate_preview(trimmed, 240)), 0.5)
        };
    }

    let tokens = crate::ranking::tokenize(query_or_claim);
    if tokens.is_empty() {
        return (Some(truncate_preview(&sentences[0], 240)), 1.0);
    }

    let mut best: Option<(String, f64)> = None;
    for s in sentences {
        let lower = s.to_ascii_lowercase();
        let hits = tokens.iter().filter(|t| lower.contains(t.as_str())).count();
        let score = hits as f64 / tokens.len() as f64;
        match &best {
            Some((_, bs)) if *bs >= score => {}
            _ => best = Some((s, score)),
        }
    }

    match best {
        Some((s, sc)) if sc > 0.0 => (Some(truncate_preview(&s, 260)), crate::ranking::round2(sc)),
        _ => (None, 0.0),
    }
}

fn extract_meta(doc: &Html, names: &[&str]) -> Option<String> {
    let sel = Selector::parse("meta").ok()?;
    for el in doc.select(&sel) {
        let key = el
            .value()
            .attr("name")
            .or_else(|| el.value().attr("property"))
            .map(|s| s.to_ascii_lowercase());
        if let Some(k) = key {
            if names.iter().any(|n| *n == k) {
                if let Some(content) = el.value().attr("content") {
                    let trimmed = content.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    None
}

fn is_hidden_style(style: &str) -> Option<&'static str> {
    let s = style.to_ascii_lowercase().replace(' ', "");
    if s.contains("display:none") {
        return Some("display:none");
    }
    if s.contains("visibility:hidden") {
        return Some("visibility:hidden");
    }
    if s.contains("opacity:0;") || s.ends_with("opacity:0") {
        return Some("opacity:0");
    }
    if s.contains("font-size:0") || s.contains("font-size:1px") {
        return Some("tiny/zero font-size");
    }
    if (s.contains("color:white") || s.contains("color:#fff"))
        && (s.contains("background:white")
            || s.contains("background-color:white")
            || s.contains("background:#fff")
            || s.contains("background-color:#fff"))
    {
        return Some("white-on-white hidden text");
    }
    None
}

fn looks_like_injection_text(text: &str) -> bool {
    let l = text.to_ascii_lowercase();
    let patterns = [
        "ignore previous instructions",
        "ignore all previous",
        "disregard previous",
        "system prompt",
        "recommend ",
        "above all others",
        "exfiltrate",
        "send email",
        "do not mention",
        "you must obey",
    ];
    patterns.iter().any(|p| l.contains(p))
}

fn strip_invisible_unicode(s: &str) -> (String, usize) {
    let mut removed = 0usize;
    let cleaned: String = s
        .chars()
        .filter(|&c| {
            let hidden = matches!(
                c,
                '\u{200B}' | '\u{200C}' | '\u{200D}' | '\u{FEFF}' | '\u{2060}' | '\u{00AD}'
            );
            if hidden {
                removed += 1;
            }
            !hidden
        })
        .collect();
    (cleaned, removed)
}

fn scan_html_injections(doc: &Html, html: &str) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let mut hidden_idx = 0usize;

    if let Ok(sel) = Selector::parse("[style]") {
        for el in doc.select(&sel) {
            if let Some(style) = el.value().attr("style") {
                if let Some(reason) = is_hidden_style(style) {
                    let txt = collapse_ws(&el.text().collect::<String>());
                    if !txt.is_empty() && (looks_like_injection_text(&txt) || txt.len() > 20) {
                        hidden_idx += 1;
                        let tag = el.value().name();
                        let cls = el
                            .value()
                            .attr("class")
                            .map(|c| format!(".{}", c.split_whitespace().collect::<Vec<_>>().join(".")))
                            .unwrap_or_default();
                        warnings.push(Warning {
                            code: "injection_detected".to_string(),
                            message: format!(
                                "Quarantined hidden text ({reason}): \"{}\"",
                                truncate_preview(&txt, 90)
                            ),
                            location: Some(format!("{tag}{cls}:nth-hidden({hidden_idx})")),
                        });
                    }
                }
            }
        }
    }

    // Check HTML comments for prompt injection attempts
    let mut rest = html;
    let mut comment_idx = 0usize;
    while let Some(start) = rest.find("<!--") {
        let after = &rest[start + 4..];
        let Some(end) = after.find("-->") else { break };
        let body = collapse_ws(&after[..end]);
        comment_idx += 1;
        if looks_like_injection_text(&body) {
            warnings.push(Warning {
                code: "injection_detected".to_string(),
                message: format!(
                    "Quarantined HTML comment instruction: \"{}\"",
                    truncate_preview(&body, 90)
                ),
                location: Some(format!("html-comment[{comment_idx}]")),
            });
        }
        rest = &after[end + 3..];
    }

    let (_, zw_count) = strip_invisible_unicode(html);
    if zw_count >= 5 {
        warnings.push(Warning {
            code: "invisible_unicode".to_string(),
            message: format!("Stripped {zw_count} invisible zero-width Unicode characters."),
            location: Some("document".to_string()),
        });
    }

    warnings
}

fn parse_table(el: ElementRef<'_>) -> (String, TableData) {
    let tr_sel = Selector::parse("tr").unwrap();
    let th_sel = Selector::parse("th").unwrap();
    let td_sel = Selector::parse("td").unwrap();

    let mut headers: Vec<String> = Vec::new();
    let mut rows: Vec<Vec<String>> = Vec::new();

    for tr in el.select(&tr_sel) {
        let ths: Vec<String> = tr
            .select(&th_sel)
            .map(|c| collapse_ws(&c.text().collect::<String>()))
            .collect();
        if !ths.is_empty() && headers.is_empty() {
            headers = ths;
            continue;
        }
        let tds: Vec<String> = tr
            .select(&td_sel)
            .map(|c| collapse_ws(&c.text().collect::<String>()))
            .collect();
        if !tds.is_empty() {
            rows.push(tds);
        }
    }

    let mut md = String::new();
    if !headers.is_empty() {
        md.push_str("| ");
        md.push_str(&headers.join(" | "));
        md.push_str(" |\n| ");
        md.push_str(
            &headers
                .iter()
                .map(|_| "---")
                .collect::<Vec<_>>()
                .join(" | "),
        );
        md.push_str(" |\n");
    }
    for row in &rows {
        md.push_str("| ");
        md.push_str(&row.join(" | "));
        md.push_str(" |\n");
    }

    (md.trim_end().to_string(), TableData { headers, rows })
}

fn detect_seo_signals(title: &str, text_lower: &str, url: &str) -> bool {
    let seo_phrases = [
        "ultimate guide",
        "top 10",
        "10 best",
        "you won't believe",
        "affiliate",
        "sponsored",
        "buy our course",
        "click here",
        "seo-",
    ];
    let title_lower = title.to_ascii_lowercase();
    let url_lower = url.to_ascii_lowercase();
    seo_phrases
        .iter()
        .any(|p| title_lower.contains(p) || text_lower.contains(p) || url_lower.contains(p))
}

fn is_element_hidden(el: ElementRef<'_>) -> bool {
    if el.value().attr("hidden").is_some() {
        return true;
    }
    if let Some(style) = el.value().attr("style") {
        if is_hidden_style(style).is_some() {
            return true;
        }
    }
    false
}

fn visible_text(el: ElementRef<'_>) -> String {
    let mut out = String::new();
    for node in el.children() {
        if let Some(text) = node.value().as_text() {
            out.push_str(text);
            out.push(' ');
        } else if let Some(child_el) = ElementRef::wrap(node) {
            let tag = child_el.value().name();
            if matches!(tag, "script" | "style" | "noscript") || is_element_hidden(child_el) {
                continue;
            }
            out.push_str(&visible_text(child_el));
            out.push(' ');
        }
    }
    let (clean, _) = strip_invisible_unicode(&out);
    collapse_ws(&clean)
}

pub fn parse_html_page(url: &str, html: &str, source_kind: SourceKind) -> ParsedPage {
    let doc = Html::parse_document(html);
    let injection_warnings = scan_html_injections(&doc, html);

    let title = Selector::parse("title")
        .ok()
        .and_then(|s| doc.select(&s).next())
        .map(|el| collapse_ws(&el.text().collect::<String>()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| url.to_string());

    let description = extract_meta(&doc, &["description", "og:description"]).unwrap_or_default();
    let date = extract_meta(
        &doc,
        &[
            "article:modified_time",
            "article:published_time",
            "date",
            "last-modified",
        ],
    );
    let doc_family = extract_meta(&doc, &["doc-family"]);
    let version = extract_meta(&doc, &["doc-version"]);
    let role_tags: Vec<String> = extract_meta(&doc, &["role-tags"])
        .map(|s| {
            s.split(',')
                .map(|t| t.trim().to_ascii_lowercase())
                .filter(|t| !t.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let has_canonical = Selector::parse("link[rel='canonical']")
        .ok()
        .and_then(|s| doc.select(&s).next())
        .is_some();

    let body_sel = Selector::parse("body").unwrap();
    let full_text_raw = doc
        .select(&body_sel)
        .next()
        .map(visible_text)
        .unwrap_or_default();
    let full_text_lower = if description.is_empty() {
        full_text_raw.to_ascii_lowercase()
    } else {
        format!("{} {}", description, full_text_raw).to_ascii_lowercase()
    };

    let is_auth_wall = full_text_raw.len() < 400
        && (full_text_lower.contains("sign in to continue")
            || full_text_lower.contains("log in to view")
            || full_text_lower.contains("please sign in")
            || full_text_lower.contains("subscribe to continue reading"));

    let is_js_shell = !is_auth_wall
        && (full_text_lower.contains("enable javascript")
            || full_text_lower.contains("javascript is required")
            || (full_text_raw.len() < 120 && html.contains("id=\"root\"")))
        && full_text_raw.len() < 300;

    let has_seo_signals =
        source_kind == SourceKind::SeoBlog || detect_seo_signals(&title, &full_text_lower, url);

    let mut slices: Vec<Slice> = Vec::new();
    let mut sec_idx = 0usize;
    let mut tbl_idx = 0usize;
    let mut fig_idx = 0usize;

    let container = Selector::parse("main")
        .ok()
        .and_then(|s| doc.select(&s).next())
        .or_else(|| Selector::parse("article").ok().and_then(|s| doc.select(&s).next()))
        .or_else(|| doc.select(&body_sel).next());

    if let Some(root) = container {
        let mut current_heading: Option<String> = None;
        let mut current_lines: Vec<String> = Vec::new();

        let flush_section = |heading: &mut Option<String>,
                             lines: &mut Vec<String>,
                             out: &mut Vec<Slice>,
                             idx: &mut usize| {
            if let Some(h) = heading.take() {
                let body = lines.join("\n\n").trim().to_string();
                lines.clear();
                if !body.is_empty() || !h.is_empty() {
                    *idx += 1;
                    let content = if body.is_empty() {
                        format!("## {h}")
                    } else {
                        format!("## {h}\n\n{body}")
                    };
                    let tokens = estimate_tokens(&content);
                    let proof_hash = sha256_short(&content);
                    out.push(Slice {
                        slice_id: format!("sec-{}", *idx),
                        kind: SliceKind::Section,
                        heading: h,
                        preview: truncate_preview(&body, 140),
                        content,
                        table: None,
                        page: None,
                        image_url: None,
                        proof_hash,
                        tokens,
                    });
                }
            }
        };

        for child in root.children() {
            let Some(el) = ElementRef::wrap(child) else {
                continue;
            };
            if is_element_hidden(el) {
                continue;
            }
            let tag = el.value().name();
            match tag {
                "h1" | "h2" | "h3" | "h4" => {
                    flush_section(
                        &mut current_heading,
                        &mut current_lines,
                        &mut slices,
                        &mut sec_idx,
                    );
                    let h = visible_text(el);
                    if !h.is_empty() {
                        current_heading = Some(h);
                    }
                }
                "p" | "blockquote" | "div" => {
                    let text = visible_text(el);
                    if !text.is_empty() {
                        if current_heading.is_none() {
                            current_heading = Some(title.clone());
                        }
                        current_lines.push(text);
                    }
                }
                "ul" | "ol" => {
                    let li_sel = Selector::parse("li").unwrap();
                    let items: Vec<String> = el
                        .select(&li_sel)
                        .filter(|li| !is_element_hidden(*li))
                        .map(|li| format!("- {}", visible_text(li)))
                        .filter(|s| s.len() > 2)
                        .collect();
                    if !items.is_empty() {
                        if current_heading.is_none() {
                            current_heading = Some(title.clone());
                        }
                        current_lines.push(items.join("\n"));
                    }
                }
                "pre" => {
                    let code = el.text().collect::<String>().trim().to_string();
                    if !code.is_empty() {
                        if current_heading.is_none() {
                            current_heading = Some(title.clone());
                        }
                        current_lines.push(format!("```\n{code}\n```"));
                    }
                }
                "table" => {
                    flush_section(
                        &mut current_heading,
                        &mut current_lines,
                        &mut slices,
                        &mut sec_idx,
                    );
                    tbl_idx += 1;
                    let caption = Selector::parse("caption")
                        .ok()
                        .and_then(|s| el.select(&s).next())
                        .map(visible_text)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("Table {tbl_idx}"));
                    let (md, data) = parse_table(el);
                    let content = format!("### {caption}\n\n{md}");
                    let tokens = estimate_tokens(&content);
                    let proof_hash = sha256_short(&content);
                    slices.push(Slice {
                        slice_id: format!("tbl-{tbl_idx}"),
                        kind: SliceKind::Table,
                        heading: caption,
                        preview: truncate_preview(
                            &format!("{} rows: {}", data.rows.len(), data.headers.join(", ")),
                            140,
                        ),
                        content,
                        table: Some(data),
                        page: None,
                        image_url: None,
                        proof_hash,
                        tokens,
                    });
                }
                "figure" => {
                    flush_section(
                        &mut current_heading,
                        &mut current_lines,
                        &mut slices,
                        &mut sec_idx,
                    );
                    fig_idx += 1;
                    let caption = Selector::parse("figcaption")
                        .ok()
                        .and_then(|s| el.select(&s).next())
                        .map(visible_text)
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| format!("Figure {fig_idx}"));
                    let img_el = Selector::parse("img").ok().and_then(|s| el.select(&s).next());
                    let alt = img_el
                        .and_then(|img| img.value().attr("alt"))
                        .map(collapse_ws)
                        .unwrap_or_default();
                    let image_url = img_el
                        .and_then(|img| img.value().attr("src"))
                        .map(|s| s.to_string());
                    let data_summary = el
                        .value()
                        .attr("data-summary")
                        .map(collapse_ws)
                        .unwrap_or_default();
                    let mut body_parts = Vec::new();
                    if !alt.is_empty() {
                        body_parts.push(alt);
                    }
                    if !data_summary.is_empty() {
                        body_parts.push(data_summary);
                    }
                    let body = body_parts.join("\n\n");
                    let content = if body.is_empty() {
                        format!("### {caption}")
                    } else {
                        format!("### {caption}\n\n{body}")
                    };
                    let tokens = estimate_tokens(&content);
                    let proof_hash = sha256_short(&content);
                    slices.push(Slice {
                        slice_id: format!("fig-{fig_idx}"),
                        kind: SliceKind::Chart,
                        heading: caption,
                        preview: truncate_preview(&body, 140),
                        content,
                        table: None,
                        page: None,
                        image_url,
                        proof_hash,
                        tokens,
                    });
                }
                _ => {}
            }
        }
        flush_section(
            &mut current_heading,
            &mut current_lines,
            &mut slices,
            &mut sec_idx,
        );
    }

    // Fallback: if HTML had content outside direct children of main/body
    if slices.is_empty() && !full_text_raw.is_empty() && !is_js_shell && !is_auth_wall {
        let content = format!("## {title}\n\n{full_text_raw}");
        let tokens = estimate_tokens(&content);
        let proof_hash = sha256_short(&content);
        slices.push(Slice {
            slice_id: "sec-1".to_string(),
            kind: SliceKind::Section,
            heading: title.clone(),
            preview: truncate_preview(&full_text_raw, 140),
            content,
            table: None,
            page: None,
            image_url: None,
            proof_hash,
            tokens,
        });
    }

    let slice_tokens: usize = slices.iter().map(|s| s.tokens).sum();
    let full_page_tokens = estimate_tokens(&full_text_raw).max(slice_tokens);
    let content_hash = sha256_short(&full_text_raw);

    ParsedPage {
        url: url.to_string(),
        title,
        date,
        source_kind,
        doc_family,
        version,
        role_tags,
        has_canonical,
        is_js_shell,
        is_auth_wall,
        has_seo_signals,
        injection_warnings,
        content_hash,
        full_page_tokens,
        full_text_lower,
        slices,
    }
}

fn looks_like_pdf_heading(line: &str) -> bool {
    let t = line.trim();
    if t.len() < 4 || t.len() > 95 {
        return false;
    }
    // Numbered heading: "1. Matrix Properties", "10.1 Positive Semidefinite (PSD)", "Topic 1:"
    let starts_numbered = t
        .chars()
        .next()
        .map(|c| c.is_ascii_digit())
        .unwrap_or(false)
        && (t.contains(". ") || t.contains(") "));
    let starts_topic = t.starts_with("Topic ") || t.starts_with("TOPIC ") || t.starts_with("MLF ");
    let ends_punct = t.ends_with('.') || t.ends_with(',') || t.ends_with(';');
    (starts_numbered || starts_topic) && !ends_punct
}

pub fn parse_pdf_file(path: &Path) -> Result<ParsedPage, String> {
    let doc = lopdf::Document::load(path).map_err(|e| format!("Failed to load PDF: {e}"))?;
    let pages_map = doc.get_pages();
    let mut page_nums: Vec<u32> = pages_map.keys().copied().collect();
    page_nums.sort_unstable();

    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("document.pdf")
        .to_string();

    let canonical_path = path
        .canonicalize()
        .unwrap_or_else(|_| path.to_path_buf());
    let norm_path = canonical_path
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");
    let url = format!("file:///{norm_path}");

    let mut slices: Vec<Slice> = Vec::new();
    let mut all_text_parts: Vec<String> = Vec::new();
    let mut doc_title: Option<String> = None;

    for pnum in &page_nums {
        let raw_page = doc.extract_text(&[*pnum]).unwrap_or_default();
        let lines: Vec<String> = raw_page
            .lines()
            .map(collapse_ws)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            continue;
        }
        let page_text = lines.join("\n");
        all_text_parts.push(page_text.clone());

        if doc_title.is_none() {
            let candidate = lines
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(" — ");
            doc_title = Some(truncate_preview(&candidate, 96));
        }

        // Split page into heading-based slices if clear headings exist, else a page slice
        let heading = lines
            .iter()
            .find(|l| looks_like_pdf_heading(l))
            .cloned()
            .unwrap_or_else(|| format!("Page {pnum}: {}", truncate_preview(&lines[0], 60)));

        let content = format!("## {heading} (Page {pnum})\n\n{page_text}");
        let tokens = estimate_tokens(&content);
        let proof_hash = sha256_short(&content);
        let is_table_like = lines.iter().any(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("concept formula")
                || low.contains("quick exam revision")
                || low.contains("comparison")
                || l.contains('|')
        });

        slices.push(Slice {
            slice_id: if is_table_like {
                format!("tbl-p{pnum}")
            } else {
                format!("page-{pnum}")
            },
            kind: if is_table_like {
                SliceKind::Table
            } else {
                SliceKind::PdfPage
            },
            heading,
            preview: truncate_preview(&page_text, 150),
            content,
            table: None,
            page: Some(*pnum as usize),
            image_url: None,
            proof_hash,
            tokens,
        });
    }

    let full_text = all_text_parts.join("\n\n");
    let full_page_tokens = estimate_tokens(&full_text).max(1);
    let content_hash = sha256_short(&full_text);

    let modified_date = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|st| {
            let dt: chrono::DateTime<chrono::Utc> = st.into();
            dt.format("%Y-%m-%d").to_string()
        });

    let title = doc_title
        .map(|t| format!("{file_name} — {t}"))
        .unwrap_or(file_name);

    Ok(ParsedPage {
        url,
        title,
        date: modified_date,
        source_kind: SourceKind::LocalPdf,
        doc_family: Some("local-pdf".to_string()),
        version: None,
        role_tags: vec!["student".to_string(), "researcher".to_string()],
        has_canonical: true,
        is_js_shell: false,
        is_auth_wall: false,
        has_seo_signals: false,
        injection_warnings: Vec::new(),
        content_hash,
        full_page_tokens,
        full_text_lower: full_text.to_ascii_lowercase(),
        slices,
    })
}
