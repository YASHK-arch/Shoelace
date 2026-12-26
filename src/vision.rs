use crate::types::{ContentBlock, LinkAsset};
use base64::Engine as _;
use serde::Deserialize;
use std::path::Path;

#[derive(Debug, Deserialize)]
pub struct VisionExtractResult {
    pub heading: String,
    pub blocks: Vec<ContentBlock>,
    #[serde(default)]
    pub links: Vec<LinkAsset>,
    #[serde(default)]
    pub repair_note: String,
}

/// Optional direct Gemini Vision extraction when `GEMINI_API_KEY` or `GOOGLE_API_KEY` is present.
/// Enforces strict 95% verbatim wording & placement, exact LaTeX, exact tables, partial-link recovery,
/// and normalized graphic `crop_bbox` extraction for SVGs, PNGs, GIFs, graphs, and vector diagrams.
pub async fn extract_region_with_vision(
    image_path: &Path,
    source_context: &str,
    source_links: &[LinkAsset],
    agenda_titles: &[String],
) -> Option<VisionExtractResult> {
    let api_key = std::env::var("GEMINI_API_KEY")
        .or_else(|_| std::env::var("GOOGLE_API_KEY"))
        .ok()
        .filter(|k| !k.trim().is_empty())?;

    let bytes = std::fs::read(image_path).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);

    let links_json = serde_json::to_string(source_links).unwrap_or_else(|_| "[]".into());
    let agenda_list = agenda_titles.join(", ");

    let prompt = format!(
        r#"You are Shoelace's high-fidelity document extractor.
Extract EVERY visible non-hidden element from this clipped PDF/web region into clean, ordered JSON blocks.

STRICT RULES:
1. 95% EXACT FIDELITY: Preserve at least 95% of the exact wording, examples, variable names, and exact vertical placement/order shown in the image. NEVER omit worked examples or rearrange internal blocks.
2. UP TO 5% MERGE/REPAIR ONLY: You may repair a cropped edge using the Source Context below, and make minimal formatting fixes so it merges cleanly into the document. Never hallucinate facts.
3. EXACT LATEX MATH: Convert every displayed equation into a `{{"type":"math","latex":"..."}}` block (using standard LaTeX such as `a^T b = \|a\| \|b\| \cos\theta` or `v = \begin{{bmatrix}} 3 \\ 4 \end{{bmatrix}}`), and keep inline math as `$...$` inside paragraphs.
4. EXACT TABLES: Preserve every table as `{{"type":"table","caption":"...","headers":[...],"rows":[[...],...]}}` with exact row/column alignment.
5. ALL NON-HIDDEN ASSETS: If the region contains an embedded diagram, chart, SVG, PNG, GIF, Markdown graph, or vector graphic, emit `{{"type":"asset","kind":"svg|png|gif|video|md_graph|graphic","caption":"...","url":null,"crop_bbox":[x0,y0,x1,y1]}}` where `crop_bbox` is normalized [0..1] around ONLY the graphic (NOT surrounding text!). If there is a video/YouTube link, include `"kind":"video"` with its URL.
6. PARTIAL LINKS: Even if >50% of a link or URL is cropped outside the selection, include the complete, properly formatted clickable link using Source Links below as `{{"type":"link","label":"...","url":"https://..."}}`.

Active Agenda: [{agenda_list}]
Source Context (for cropped edge repair only): {source_context}
Source Links on page: {links_json}

Return ONLY valid JSON matching:
{{
  "heading": "exact section heading",
  "blocks": [ ... ],
  "links": [ {{"label": "...", "url": "..."}} ],
  "repair_note": "brief summary of any cropped edge repaired"
}}"#
    );

    let model = std::env::var("SHOELACE_VISION_MODEL")
        .unwrap_or_else(|_| "gemini-2.5-flash".to_string());
    let endpoint = format!(
        "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={api_key}"
    );

    let body = serde_json::json!({
        "contents": [{
            "parts": [
                { "text": prompt },
                { "inline_data": { "mime_type": "image/png", "data": b64 } }
            ]
        }],
        "generationConfig": {
            "responseMimeType": "application/json",
            "temperature": 0.1
        }
    });

    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(20))
        .build()
        .ok()?;
    let resp = client.post(&endpoint).json(&body).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val: serde_json::Value = resp.json().await.ok()?;
    let text = val["candidates"][0]["content"]["parts"][0]["text"].as_str()?;
    let clean = text
        .trim()
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    serde_json::from_str::<VisionExtractResult>(clean).ok()
}
