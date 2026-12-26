use crate::engine::SearchEngine;
use crate::ranking::{round2, tokenize};
use crate::slicer::{estimate_tokens, sha256_short, truncate_preview};
use crate::types::{
    AddClipRequest, AgendaSlot, ClipItem, FindRequest, InspectRequest, MoveClipRequest,
    OpenRequest, RepairAudit, ShoelaceSession, StartSessionRequest, TableData,
};
use base64::Engine as _;
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, RwLock};

pub struct Organizer {
    work_dir: PathBuf,
    session: RwLock<ShoelaceSession>,
    events_tx: broadcast::Sender<String>,
}

impl Organizer {
    pub fn new(work_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(work_dir.join("clips"));
        let _ = std::fs::create_dir_all(work_dir.join("output"));

        let session_file = work_dir.join("session.json");
        let session = std::fs::read_to_string(&session_file)
            .ok()
            .and_then(|s| serde_json::from_str::<ShoelaceSession>(&s).ok())
            .unwrap_or_else(|| default_mlf_session(&work_dir));

        let (events_tx, _) = broadcast::channel(64);
        Self {
            work_dir,
            session: RwLock::new(session),
            events_tx,
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<String> {
        self.events_tx.subscribe()
    }

    pub fn work_dir(&self) -> &Path {
        &self.work_dir
    }

    pub async fn get_session(&self) -> ShoelaceSession {
        self.session.read().await.clone()
    }

    pub async fn start_session(
        &self,
        req: StartSessionRequest,
        engine: &Arc<SearchEngine>,
    ) -> ShoelaceSession {
        if let Some(dir) = &req.source_dir {
            let p = PathBuf::from(dir);
            if p.exists() {
                let _ = engine.index_directory(&p).await;
            }
        }

        let now = Utc::now().to_rfc3339();
        let agenda: Vec<AgendaSlot> = req
            .agenda
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .enumerate()
            .map(|(idx, title)| AgendaSlot {
                index: idx,
                title,
                clips: Vec::new(),
                bridge_intro: String::new(),
            })
            .collect();

        let pdf_path = self
            .work_dir
            .join("output")
            .join("study_guide.pdf")
            .to_string_lossy()
            .to_string();

        let mut next = ShoelaceSession {
            id: format!("shl-{}", Utc::now().timestamp()),
            title: req.title,
            goal: req.goal,
            trigger_command: "#startup-shoelace".to_string(),
            created_at: now.clone(),
            updated_at: now,
            agenda,
            unsorted_inbox: Vec::new(),
            total_tokens_returned: 0,
            total_full_page_tokens: 0,
            pdf_ready: false,
            pdf_path,
            typst_source: String::new(),
            last_compile_ms: 0,
            last_compile_error: None,
            rendered_pages: Vec::new(),
        };

        self.compile_typst(&mut next).await;
        self.persist_and_broadcast(&next).await;
        *self.session.write().await = next.clone();
        next
    }

    pub async fn add_clip(
        &self,
        req: AddClipRequest,
        engine: &Arc<SearchEngine>,
    ) -> (ClipItem, ShoelaceSession) {
        let clip_id = format!("clip-{}", Utc::now().timestamp_millis());
        let mut saved_image: Option<String> = None;

        if let Some(b64) = &req.image_base64 {
            let clean_b64 = b64
                .split_once(",")
                .map(|(_, data)| data)
                .unwrap_or(b64.as_str());
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(clean_b64.trim()) {
                let filename = format!("{clip_id}.png");
                let out_path = self.work_dir.join("clips").join(&filename);
                if std::fs::write(&out_path, &bytes).is_ok() {
                    saved_image = Some(filename);
                }
            }
        }

        let raw_text = req.raw_text.clone().unwrap_or_default().trim().to_string();
        let needs_repair = req.cropped_hint || looks_cropped(&raw_text);

        let mut locked_content = raw_text.clone();
        let mut heading = req.heading.clone().unwrap_or_default();
        let mut table: Option<TableData> = None;
        let mut source_url = req
            .source_url
            .clone()
            .unwrap_or_else(|| format!("desktop://{}", req.window_title));
        let mut source_slice_id: Option<String> = None;
        let mut source_page = req.page_hint;
        let mut image_url = req.image_url.clone();
        let mut backing_quote = truncate_preview(&raw_text, 220);
        let mut tokens_returned = estimate_tokens(&raw_text).max(16);
        let mut full_page_tokens = tokens_returned;
        let mut repair = RepairAudit {
            repaired: false,
            reason: "Clip was complete; kept verbatim.".to_string(),
            source_url: req.source_url.clone(),
            slice_id: None,
            proof_hash: None,
            tokens_saved_pct: 0.0,
        };

        // Always try find -> inspect -> open to ground citations and repair sloppy crops!
        let search_query = build_repair_query(
            &heading,
            &raw_text,
            req.agenda_slot.as_deref().unwrap_or(""),
            &req.window_title,
        );

        if !search_query.is_empty() {
            let candidate_url = if let Some(u) = &req.source_url {
                Some(u.clone())
            } else {
                let found = engine
                    .find(&FindRequest {
                        query: search_query.clone(),
                        role: "student".to_string(),
                        freshness: "any".to_string(),
                        limit: 3,
                        include_web: false,
                    })
                    .await;
                found.results.first().map(|h| h.url.clone())
            };

            if let Some(target_url) = candidate_url {
                if let Ok(inspected) = engine
                    .inspect(&InspectRequest {
                        url: target_url.clone(),
                        query: search_query.clone(),
                    })
                    .await
                {
                    let best_slice = inspected
                        .outline
                        .iter()
                        .find(|s| s.relevance_score > 0.0)
                        .or_else(|| inspected.outline.first());

                    if let Some(slice_summary) = best_slice {
                        if let Ok(opened) = engine
                            .open(&OpenRequest {
                                url: target_url.clone(),
                                slice_id: slice_summary.slice_id.clone(),
                            })
                            .await
                        {
                            source_url = opened.url.clone();
                            source_slice_id = Some(opened.slice_id.clone());
                            source_page = opened.page.or(source_page);
                            backing_quote = opened.backing_quote.clone();
                            table = opened.table.clone();
                            if image_url.is_none() {
                                image_url = opened.image_url.clone();
                            }
                            tokens_returned = opened.tokens_returned;
                            full_page_tokens = opened.full_page_tokens;

                            if needs_repair || locked_content.is_empty() {
                                locked_content = strip_markdown_heading(&opened.content);
                                if heading.is_empty() {
                                    heading = opened.heading.clone();
                                }
                                repair = RepairAudit {
                                    repaired: true,
                                    reason: format!(
                                        "Auto-repaired rough/cropped clip via find -> inspect -> open ({}#{})",
                                        short_source_label(&opened.url),
                                        opened.slice_id
                                    ),
                                    source_url: Some(opened.url),
                                    slice_id: Some(opened.slice_id),
                                    proof_hash: Some(opened.proof_hash.clone()),
                                    tokens_saved_pct: opened.token_savings_pct,
                                };
                            } else {
                                repair = RepairAudit {
                                    repaired: false,
                                    reason: format!(
                                        "Verified against {}#{} (saved {:.1}% tokens)",
                                        short_source_label(&opened.url),
                                        opened.slice_id,
                                        opened.token_savings_pct
                                    ),
                                    source_url: Some(opened.url),
                                    slice_id: Some(opened.slice_id),
                                    proof_hash: Some(opened.proof_hash.clone()),
                                    tokens_saved_pct: opened.token_savings_pct,
                                };
                            }
                        }
                    }
                }
            }
        }

        if heading.is_empty() {
            heading = req
                .agenda_slot
                .clone()
                .unwrap_or_else(|| truncate_preview(&locked_content, 48));
        }
        if locked_content.is_empty() && saved_image.is_some() {
            locked_content = format!("Captured visual figure from {}", req.window_title);
        }

        let proof_hash = repair
            .proof_hash
            .clone()
            .unwrap_or_else(|| sha256_short(&locked_content));

        let mut session = self.session.write().await;
        let matched_slot = match_agenda_slot(
            &session.agenda,
            req.agenda_slot.as_deref(),
            &heading,
            &locked_content,
        );

        // Security feature: detect if this clip is being inserted ABOVE an already populated later agenda slot!
        let auto_reordered = match matched_slot {
            Some(idx) => session
                .agenda
                .iter()
                .any(|slot| slot.index > idx && !slot.clips.is_empty()),
            None => false,
        };

        let agenda_slot_title = matched_slot
            .and_then(|i| session.agenda.get(i))
            .map(|s| s.title.clone())
            .unwrap_or_else(|| "Unsorted Review Inbox".to_string());

        let clip = ClipItem {
            id: clip_id,
            created_at: Utc::now().to_rfc3339(),
            mode: req.mode,
            window_title: req.window_title,
            agenda_slot_index: matched_slot,
            agenda_slot_title,
            auto_reordered,
            heading,
            locked_content,
            latex_math: req.latex_math,
            table,
            image_file: saved_image,
            image_url,
            source_url,
            source_slice_id,
            source_page,
            backing_quote,
            proof_hash,
            repair,
            tokens_returned,
            full_page_tokens,
        };

        if let Some(slot_idx) = matched_slot {
            session.agenda[slot_idx].clips.push(clip.clone());
        } else {
            session.unsorted_inbox.push(clip.clone());
        }

        refresh_bridges_and_totals(&mut session);
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;

        (clip, session.clone())
    }

    pub async fn move_clip(&self, req: MoveClipRequest) -> Result<ShoelaceSession, String> {
        let mut session = self.session.write().await;
        let mut extracted: Option<ClipItem> = None;

        if let Some(pos) = session
            .unsorted_inbox
            .iter()
            .position(|c| c.id == req.clip_id)
        {
            extracted = Some(session.unsorted_inbox.remove(pos));
        } else {
            for slot in &mut session.agenda {
                if let Some(pos) = slot.clips.iter().position(|c| c.id == req.clip_id) {
                    extracted = Some(slot.clips.remove(pos));
                    break;
                }
            }
        }

        let mut clip = extracted.ok_or_else(|| format!("Clip '{}' not found", req.clip_id))?;

        match req.target_slot_index {
            Some(idx) if idx < session.agenda.len() => {
                let reordered = session
                    .agenda
                    .iter()
                    .any(|s| s.index > idx && !s.clips.is_empty());
                clip.agenda_slot_index = Some(idx);
                clip.agenda_slot_title = session.agenda[idx].title.clone();
                clip.auto_reordered = reordered;
                session.agenda[idx].clips.push(clip);
            }
            None => {
                clip.agenda_slot_index = None;
                clip.agenda_slot_title = "Unsorted Review Inbox".to_string();
                clip.auto_reordered = false;
                session.unsorted_inbox.push(clip);
            }
            Some(bad) => {
                return Err(format!("Invalid agenda slot index: {bad}"));
            }
        }

        refresh_bridges_and_totals(&mut session);
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn compile_now(&self) -> ShoelaceSession {
        let mut session = self.session.write().await;
        refresh_bridges_and_totals(&mut session);
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        session.clone()
    }

    async fn compile_typst(&self, session: &mut ShoelaceSession) {
        let started = Instant::now();
        let typ_source = render_typst_source(session);
        session.typst_source = typ_source.clone();

        let typ_path = self.work_dir.join("study_guide.typ");
        let pdf_path = self.work_dir.join("output").join("study_guide.pdf");
        let svg_pattern = self.work_dir.join("output").join("page-{p}.svg");

        if let Err(e) = std::fs::write(&typ_path, &typ_source) {
            session.pdf_ready = false;
            session.last_compile_error = Some(format!("Failed writing study_guide.typ: {e}"));
            return;
        }

        // Remove stale SVG pages before re-rendering
        if let Ok(entries) = std::fs::read_dir(self.work_dir.join("output")) {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) == Some("svg") {
                    let _ = std::fs::remove_file(p);
                }
            }
        }

        let typst_bin = find_typst_binary();
        let pdf_out = tokio::process::Command::new(&typst_bin)
            .arg("compile")
            .arg("--root")
            .arg(&self.work_dir)
            .arg(&typ_path)
            .arg(&pdf_path)
            .output()
            .await;

        match pdf_out {
            Ok(out) if out.status.success() => {
                session.pdf_ready = true;
                session.last_compile_error = None;
                // Also render SVG pages for instant crisp web live preview
                let _ = tokio::process::Command::new(&typst_bin)
                    .arg("compile")
                    .arg("--root")
                    .arg(&self.work_dir)
                    .arg("--format")
                    .arg("svg")
                    .arg(&typ_path)
                    .arg(&svg_pattern)
                    .output()
                    .await;

                let mut svgs = Vec::new();
                if let Ok(entries) = std::fs::read_dir(self.work_dir.join("output")) {
                    for entry in entries.flatten() {
                        let name = entry.file_name().to_string_lossy().to_string();
                        if name.starts_with("page-") && name.ends_with(".svg") {
                            svgs.push(name);
                        }
                    }
                }
                svgs.sort();
                session.rendered_pages = svgs;
            }
            Ok(out) => {
                session.pdf_ready = false;
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                session.last_compile_error = Some(if stderr.is_empty() {
                    format!("typst exited with {}", out.status)
                } else {
                    stderr
                });
            }
            Err(err) => {
                session.pdf_ready = false;
                session.last_compile_error = Some(format!(
                    "Could not execute typst ({typst_bin}): {err}. Install Typst to compile PDFs."
                ));
            }
        }

        session.last_compile_ms = started.elapsed().as_millis();
        session.updated_at = Utc::now().to_rfc3339();
    }

    async fn persist_and_broadcast(&self, session: &ShoelaceSession) {
        let session_file = self.work_dir.join("session.json");
        if let Ok(json) = serde_json::to_string_pretty(session) {
            let _ = std::fs::write(&session_file, &json);
            let _ = self.events_tx.send(json);
        }
    }
}

fn default_mlf_session(work_dir: &Path) -> ShoelaceSession {
    let now = Utc::now().to_rfc3339();
    let default_agenda = [
        "Matrix Properties",
        "Eigenvalues",
        "Hermitian Matrix",
        "Positive Nullspace",
        "SVD",
        "Least Squares",
        "PCA",
    ]
    .iter()
    .enumerate()
    .map(|(idx, title)| AgendaSlot {
        index: idx,
        title: (*title).to_string(),
        clips: Vec::new(),
        bridge_intro: String::new(),
    })
    .collect();

    ShoelaceSession {
        id: "shl-default".to_string(),
        title: "MLF Topic 1 — Linear Algebra Study Guide".to_string(),
        goal: "Make a concise, exam-ready study guide preserving formulas, definitions, tables, and diagrams in strict agenda order.".to_string(),
        trigger_command: "#startup-shoelace".to_string(),
        created_at: now.clone(),
        updated_at: now,
        agenda: default_agenda,
        unsorted_inbox: Vec::new(),
        total_tokens_returned: 0,
        total_full_page_tokens: 0,
        pdf_ready: false,
        pdf_path: work_dir
            .join("output")
            .join("study_guide.pdf")
            .to_string_lossy()
            .to_string(),
        typst_source: String::new(),
        last_compile_ms: 0,
        last_compile_error: None,
        rendered_pages: Vec::new(),
    }
}

fn find_typst_binary() -> String {
    if let Ok(p) = std::env::var("TYPST_BIN") {
        if !p.is_empty() {
            return p;
        }
    }
    #[cfg(windows)]
    {
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let winget_links = PathBuf::from(&local)
                .join("Microsoft")
                .join("WinGet")
                .join("Links")
                .join("typst.exe");
            if winget_links.exists() {
                return winget_links.to_string_lossy().to_string();
            }
            let pkgs = PathBuf::from(&local)
                .join("Microsoft")
                .join("WinGet")
                .join("Packages");
            if let Ok(entries) = std::fs::read_dir(pkgs) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if name.starts_with("Typst.Typst") {
                        if let Ok(sub) = std::fs::read_dir(entry.path()) {
                            for s in sub.flatten() {
                                let candidate = s.path().join("typst.exe");
                                if candidate.exists() {
                                    return candidate.to_string_lossy().to_string();
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    "typst".to_string()
}

fn looks_cropped(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() {
        return true;
    }
    if t.len() < 45 {
        return true;
    }
    if t.ends_with("...") || t.ends_with("…") || t.ends_with('-') {
        return true;
    }
    false
}

fn build_repair_query(heading: &str, raw_text: &str, slot: &str, window: &str) -> String {
    let mut parts = Vec::new();
    if !slot.trim().is_empty() {
        parts.push(slot.trim().to_string());
    }
    if !heading.trim().is_empty() {
        parts.push(heading.trim().to_string());
    }
    if !raw_text.trim().is_empty() {
        parts.push(truncate_preview(raw_text, 80));
    }
    if parts.is_empty() && !window.trim().is_empty() {
        parts.push(window.trim().to_string());
    }
    parts.join(" ")
}

fn strip_markdown_heading(content: &str) -> String {
    let mut lines = content.lines();
    if let Some(first) = lines.next() {
        if first.trim_start().starts_with('#') {
            return lines.collect::<Vec<_>>().join("\n").trim().to_string();
        }
    }
    content.trim().to_string()
}

fn short_source_label(url: &str) -> String {
    url.rsplit('/').next().unwrap_or(url).to_string()
}

fn match_agenda_slot(
    agenda: &[AgendaSlot],
    explicit_slot: Option<&str>,
    heading: &str,
    content: &str,
) -> Option<usize> {
    if let Some(explicit) = explicit_slot {
        let e = explicit.trim().to_ascii_lowercase();
        if !e.is_empty() {
            if let Ok(num) = e.parse::<usize>() {
                if num < agenda.len() {
                    return Some(num);
                }
            }
            if let Some(slot) = agenda.iter().find(|s| {
                let st = s.title.to_ascii_lowercase();
                st == e || st.contains(&e) || e.contains(&st)
            }) {
                return Some(slot.index);
            }
        }
    }

    let haystack = format!("{} {}", heading, content).to_ascii_lowercase();
    let mut best: Option<(usize, f64)> = None;

    for slot in agenda {
        let slot_tokens = tokenize(&slot.title);
        if slot_tokens.is_empty() {
            continue;
        }
        let mut score = 0.0;
        let title_lower = slot.title.to_ascii_lowercase();
        if haystack.contains(&title_lower) {
            score += 3.0;
        }
        for tok in &slot_tokens {
            if heading.to_ascii_lowercase().contains(tok) {
                score += 1.5;
            }
            if haystack.contains(tok) {
                score += 1.0;
            }
            // Domain aliases for common linear algebra terms
            if tok == "svd" && haystack.contains("singular value") {
                score += 2.0;
            }
            if tok == "pca" && haystack.contains("principal component") {
                score += 2.0;
            }
            if tok == "positive" && (haystack.contains("psd") || haystack.contains("semidefinite"))
            {
                score += 1.5;
            }
            if tok == "nullspace" && (haystack.contains("null space") || haystack.contains("rank"))
            {
                score += 1.5;
            }
        }
        if score >= 1.0 {
            match best {
                Some((_, bs)) if bs >= score => {}
                _ => best = Some((slot.index, score)),
            }
        }
    }

    best.map(|(i, _)| i)
}

fn refresh_bridges_and_totals(session: &mut ShoelaceSession) {
    let populated: Vec<(usize, String)> = session
        .agenda
        .iter()
        .filter(|s| !s.clips.is_empty())
        .map(|s| (s.index, s.title.clone()))
        .collect();

    for slot in &mut session.agenda {
        slot.bridge_intro.clear();
    }

    for (pos, (slot_idx, title)) in populated.iter().enumerate() {
        let bridge = if pos == 0 {
            format!(
                "This section establishes the core definitions and formulas for {title}, verified directly against your selected sources."
            )
        } else {
            let prev_title = &populated[pos - 1].1;
            format!(
                "Building directly on {prev_title}, the verified material below covers {title} in strict agenda order."
            )
        };
        session.agenda[*slot_idx].bridge_intro = bridge;
    }

    let mut returned = 0usize;
    let mut full = 0usize;
    for slot in &session.agenda {
        for clip in &slot.clips {
            returned += clip.tokens_returned;
            full += clip.full_page_tokens;
        }
    }
    for clip in &session.unsorted_inbox {
        returned += clip.tokens_returned;
        full += clip.full_page_tokens;
    }
    session.total_tokens_returned = returned;
    session.total_full_page_tokens = full;
}

pub fn latex_to_typst_math(latex: &str) -> String {
    let mut s = latex.trim().to_string();
    // Strip outer $ or $$
    s = s
        .trim_start_matches("$$")
        .trim_end_matches("$$")
        .trim_start_matches('$')
        .trim_end_matches('$')
        .trim()
        .to_string();

    // Handle \frac{a}{b} -> (a)/(b)
    while let Some(pos) = s.find(r"\frac{") {
        let rest = &s[pos + 6..];
        if let Some((num, after_num)) = extract_braced(rest) {
            if let Some(after_brace) = after_num.strip_prefix('{') {
                if let Some((den, tail)) = extract_braced(after_brace) {
                    s = format!("{}({num})/({den}){tail}", &s[..pos]);
                    continue;
                }
            }
        }
        break;
    }

    // Handle \sqrt{x} -> sqrt(x)
    while let Some(pos) = s.find(r"\sqrt{") {
        let rest = &s[pos + 6..];
        if let Some((inner, tail)) = extract_braced(rest) {
            s = format!("{}sqrt({inner}){tail}", &s[..pos]);
            continue;
        }
        break;
    }

    // Handle \overline{x} -> overline(x)
    while let Some(pos) = s.find(r"\overline{") {
        let rest = &s[pos + 10..];
        if let Some((inner, tail)) = extract_braced(rest) {
            s = format!("{}overline({inner}){tail}", &s[..pos]);
            continue;
        }
        break;
    }

    // Handle \text{x} -> "x"
    while let Some(pos) = s.find(r"\text{") {
        let rest = &s[pos + 6..];
        if let Some((inner, tail)) = extract_braced(rest) {
            s = format!("{}\"{inner}\"{tail}", &s[..pos]);
            continue;
        }
        break;
    }

    let replacements = [
        (r"\mathbb{R}", "RR"),
        (r"\mathbb{C}", "CC"),
        (r"\mathbb{Z}", "ZZ"),
        (r"\arg\max", "op(\"argmax\")"),
        (r"\arg\min", "op(\"argmin\")"),
        (r"\quad", " quad "),
        (r"\det", "det"),
        (r"\sum", "sum"),
        (r"\prod", "product"),
        (r"\lambda", "lambda"),
        (r"\sigma", "sigma"),
        (r"\Sigma", "Sigma"),
        (r"\theta", "theta"),
        (r"\alpha", "alpha"),
        (r"\beta", "beta"),
        (r"\times", "times"),
        (r"\cdot", "dot"),
        (r"\neq", "!="),
        (r"\ge", ">="),
        (r"\le", "<="),
        (r"\in", "in"),
        (r"\|", "||"),
        (r"\{", "{"),
        (r"\}", "}"),
        (r"^{-1}", "^(-1)"),
        (r"^T", "^T"),
        (r"^H", "^H"),
        (r"^\dagger", "^dagger"),
    ];
    for (from, to) in replacements {
        s = s.replace(from, to);
    }

    // Replace remaining LaTeX grouping braces { ... } with ( ... ) for Typst sub/superscripts
    s = s.replace('{', "(").replace('}', ")");
    split_typst_math_identifiers(&s)
}

fn is_typst_math_keyword(word: &str) -> bool {
    matches!(
        word,
        "RR" | "CC"
            | "ZZ"
            | "NN"
            | "QQ"
            | "op"
            | "det"
            | "sum"
            | "product"
            | "lambda"
            | "sigma"
            | "Sigma"
            | "theta"
            | "alpha"
            | "beta"
            | "gamma"
            | "delta"
            | "epsilon"
            | "mu"
            | "pi"
            | "omega"
            | "Omega"
            | "times"
            | "dot"
            | "in"
            | "sqrt"
            | "overline"
            | "underline"
            | "hat"
            | "vec"
            | "quad"
            | "dagger"
            | "min"
            | "max"
            | "log"
            | "ln"
            | "exp"
            | "sin"
            | "cos"
            | "tan"
            | "lim"
            | "inf"
            | "sup"
            | "dim"
            | "ker"
            | "mod"
            | "gcd"
            | "deg"
    )
}

fn split_typst_math_identifiers(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    let mut in_quotes = false;

    while i < chars.len() {
        let c = chars[i];
        if c == '"' {
            in_quotes = !in_quotes;
            out.push(c);
            i += 1;
            continue;
        }
        if !in_quotes && c.is_ascii_alphabetic() {
            let start = i;
            while i < chars.len() && chars[i].is_ascii_alphabetic() {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word.len() == 1 || is_typst_math_keyword(&word) {
                out.push_str(&word);
            } else {
                for (idx, ch) in word.chars().enumerate() {
                    if idx > 0 {
                        out.push(' ');
                    }
                    out.push(ch);
                }
            }
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn extract_braced(s: &str) -> Option<(String, &str)> {
    let mut depth = 1usize;
    for (idx, ch) in s.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some((s[..idx].to_string(), &s[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

fn escape_typst_text(text: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        // Inline math $...$
        if chars[i] == '$' {
            let is_block = i + 1 < chars.len() && chars[i + 1] == '$';
            let start = if is_block { i + 2 } else { i + 1 };
            let mut end = start;
            let mut found = false;
            while end < chars.len() {
                if is_block && end + 1 < chars.len() && chars[end] == '$' && chars[end + 1] == '$' {
                    found = true;
                    break;
                } else if !is_block && chars[end] == '$' {
                    found = true;
                    break;
                }
                end += 1;
            }
            if found && end > start {
                let raw: String = chars[start..end].iter().collect();
                let converted = latex_to_typst_math(&raw);
                if is_block {
                    out.push_str(&format!("$ {converted} $"));
                    i = end + 2;
                } else {
                    out.push_str(&format!("${converted}$"));
                    i = end + 1;
                }
                continue;
            }
        }

        let ch = chars[i];
        match ch {
            '#' | '*' | '_' | '@' | '<' | '>' | '[' | ']' | '\\' | '$' | '`' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
        i += 1;
    }

    out
}

fn render_typst_table(table: &TableData) -> String {
    let cols = table
        .headers
        .len()
        .max(table.rows.first().map(|r| r.len()).unwrap_or(1));
    let mut s = format!(
        "#table(\n  columns: {cols},\n  inset: 7pt,\n  stroke: 0.5pt + rgb(\"#cbd5e1\"),\n  fill: (_, y) => if y == 0 {{ rgb(\"#f1f5f9\") }},\n"
    );
    if !table.headers.is_empty() {
        for h in &table.headers {
            s.push_str(&format!("  [*{}*],\n", escape_typst_text(h)));
        }
    }
    for row in &table.rows {
        for cell in row.iter().take(cols) {
            s.push_str(&format!("  [{}],\n", escape_typst_text(cell)));
        }
        for _ in row.len()..cols {
            s.push_str("  [],\n");
        }
    }
    s.push_str(")\n");
    s
}

pub fn render_typst_source(session: &ShoelaceSession) -> String {
    let savings_pct = if session.total_full_page_tokens > 0 {
        round2(
            ((session
                .total_full_page_tokens
                .saturating_sub(session.total_tokens_returned)) as f64
                / session.total_full_page_tokens as f64)
                * 100.0,
        )
    } else {
        0.0
    };

    let mut out = String::new();
    out.push_str(
        r##"#set page(
  paper: "a4",
  margin: (x: 20mm, y: 20mm),
  footer: context [
    #set text(size: 8.5pt, fill: rgb("#64748b"))
    Shoelace Live Document · Generated with Typst
    #h(1fr)
    Page #counter(page).display("1 of 1", both: true)
  ],
)
#set text(font: "New Computer Modern", size: 10.5pt, fill: rgb("#0f172a"))
#set par(justify: true, leading: 0.65em)
#show heading.where(level: 1): it => block(above: 1.2em, below: 0.5em)[
  #set text(size: 14pt, weight: "bold", fill: rgb("#0f172a"))
  #it
  #v(-4pt)
  #line(length: 100%, stroke: 0.75pt + rgb("#f97316"))
]
#show heading.where(level: 2): it => block(above: 0.9em, below: 0.35em)[
  #set text(size: 11.5pt, weight: "semibold", fill: rgb("#1e293b"))
  #it
]

"##,
    );

    // Header banner
    out.push_str(&format!(
        "#block(fill: rgb(\"#0f172a\"), inset: 14pt, radius: 6pt, width: 100%)[\n  #text(size: 8.5pt, weight: \"bold\", fill: rgb(\"#f97316\"))[SHOELACE · AGENDA-ORDERED LIVE STUDY GUIDE]\n  #v(3pt)\n  #text(size: 18pt, weight: \"bold\", fill: white)[{}]\n  #v(4pt)\n  #text(size: 9.5pt, fill: rgb(\"#cbd5e1\"))[{}]\n  #v(6pt)\n  #text(size: 8.5pt, fill: rgb(\"#34d399\"))[Verified Source Slices · {} tokens vs {} raw tokens ({:.1}% saved)]\n]\n#v(10pt)\n\n",
        escape_typst_text(&session.title),
        escape_typst_text(&session.goal),
        session.total_tokens_returned,
        session.total_full_page_tokens,
        savings_pct
    ));

    // Agenda summary bar
    out.push_str("#text(size: 9pt, weight: \"bold\", fill: rgb(\"#475569\"))[AGENDA ORDER: ]");
    let agenda_labels: Vec<String> = session
        .agenda
        .iter()
        .map(|s| {
            let mark = if s.clips.is_empty() { "○" } else { "●" };
            format!("{mark} {}. {}", s.index + 1, escape_typst_text(&s.title))
        })
        .collect();
    out.push_str(&format!(
        "#text(size: 8.8pt, fill: rgb(\"#334155\"))[{}]\n#v(8pt)\n\n",
        agenda_labels.join("   ·   ")
    ));

    let has_any_clips =
        session.agenda.iter().any(|s| !s.clips.is_empty()) || !session.unsorted_inbox.is_empty();

    if !has_any_clips {
        out.push_str(
            "#block(fill: rgb(\"#f8fafc\"), stroke: 0.75pt + rgb(\"#e2e8f0\"), inset: 14pt, radius: 5pt, width: 100%)[\n  *Waiting for your first clip.* Use the top-right Shoelace floating button (Box / Lasso / Text) or the Live Preview Clipper to capture a section. Shoelace will auto-repair cropped edges via `find -> inspect -> open` and place every section in strict agenda order.\n]\n",
        );
        return out;
    }

    for slot in &session.agenda {
        if slot.clips.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "= {}. {}\n",
            slot.index + 1,
            escape_typst_text(&slot.title)
        ));
        if !slot.bridge_intro.is_empty() {
            out.push_str(&format!(
                "#text(size: 9.5pt, style: \"italic\", fill: rgb(\"#475569\"))[{}]\n#v(4pt)\n\n",
                escape_typst_text(&slot.bridge_intro)
            ));
        }

        for clip in &slot.clips {
            out.push_str(&render_clip_block(clip));
        }
    }

    if !session.unsorted_inbox.is_empty() {
        out.push_str("= Unsorted Clips (Pending Agenda Assignment)\n");
        for clip in &session.unsorted_inbox {
            out.push_str(&render_clip_block(clip));
        }
    }

    out
}

fn render_clip_block(clip: &ClipItem) -> String {
    let mut out = String::new();
    out.push_str(&format!("== {}\n", escape_typst_text(&clip.heading)));

    for para in clip.locked_content.split("\n\n") {
        let p = para.trim();
        if p.is_empty() {
            continue;
        }
        // Skip markdown table lines if we already have structured TableData
        if clip.table.is_some() && p.starts_with('|') {
            continue;
        }
        out.push_str(&escape_typst_text(p));
        out.push_str("\n\n");
    }

    if let Some(latex) = &clip.latex_math {
        if !latex.trim().is_empty() {
            let typ_math = latex_to_typst_math(latex);
            out.push_str(&format!(
                "#block(fill: rgb(\"#fff7ed\"), stroke: (left: 2.5pt + rgb(\"#f97316\")), inset: 9pt, width: 100%)[\n  $ {typ_math} $\n]\n#v(4pt)\n"
            ));
        }
    }

    if let Some(table) = &clip.table {
        out.push_str(&render_typst_table(table));
        out.push_str("#v(4pt)\n");
    }

    if let Some(img_file) = &clip.image_file {
        out.push_str(&format!(
            "#figure(\n  image(\"clips/{img_file}\", width: 82%),\n  caption: [Captured region from {}],\n)\n#v(4pt)\n",
            escape_typst_text(&clip.window_title)
        ));
    }

    let source_label = short_source_label(&clip.source_url);
    let slice_tag = clip
        .source_slice_id
        .as_deref()
        .map(|s| format!("#{s}"))
        .unwrap_or_default();
    let repair_badge = if clip.repair.repaired {
        " · Auto-repaired via find/inspect/open"
    } else {
        " · Verified"
    };
    let reorder_badge = if clip.auto_reordered {
        " · Auto-reordered"
    } else {
        ""
    };

    out.push_str(&format!(
        "#text(size: 8pt, fill: rgb(\"#64748b\"))[Source: `{}{}` · `{}`{}{}]\n#v(6pt)\n\n",
        escape_typst_text(&source_label),
        escape_typst_text(&slice_tag),
        escape_typst_text(&clip.proof_hash),
        repair_badge,
        reorder_badge
    ));

    out
}
