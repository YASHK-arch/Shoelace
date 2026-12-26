use crate::engine::SearchEngine;
use crate::ranking::tokenize;
use crate::slicer::{estimate_tokens, sha256_short, truncate_preview};
use crate::types::{
    AddClipRequest, AgendaSlot, AssetKind, ClipItem, ContentBlock, DocumentStyle, EmbeddedAsset,
    FindRequest, InspectRequest, LinkAsset, MoveClipRequest, OpenRequest, RefineClipRequest,
    RepairAudit, ShoelaceSession, StartSessionRequest, TableData,
};
use crate::vision::extract_region_with_vision;
use base64::Engine as _;
use chrono::Utc;
use serde::Deserialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tokio::sync::{broadcast, RwLock};

pub struct Organizer {
    work_dir: PathBuf,
    session: RwLock<ShoelaceSession>,
    undo_stack: RwLock<Vec<ShoelaceSession>>,
    redo_stack: RwLock<Vec<ShoelaceSession>>,
    events_tx: broadcast::Sender<String>,
}

impl Organizer {
    pub fn new(work_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(work_dir.join("clips"));
        let _ = std::fs::create_dir_all(work_dir.join("output"));

        let session_file = work_dir.join("session.json");
        let mut session = std::fs::read_to_string(&session_file)
            .ok()
            .and_then(|s| serde_json::from_str::<ShoelaceSession>(&s).ok())
            .unwrap_or_else(|| default_mlf_session(&work_dir));
        session.can_undo = false;
        session.can_redo = false;

        let (events_tx, _) = broadcast::channel(64);
        Self {
            work_dir,
            session: RwLock::new(session),
            undo_stack: RwLock::new(Vec::new()),
            redo_stack: RwLock::new(Vec::new()),
            events_tx,
        }
    }

    async fn push_undo_snapshot(&self, current: &ShoelaceSession) {
        let mut undo = self.undo_stack.write().await;
        undo.push(current.clone());
        if undo.len() > 50 {
            undo.remove(0);
        }
        self.redo_stack.write().await.clear();
    }

    async fn sync_history_flags(&self, session: &mut ShoelaceSession) {
        session.can_undo = !self.undo_stack.read().await.is_empty();
        session.can_redo = !self.redo_stack.read().await.is_empty();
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
            raw_prompt: req.raw_prompt,
            style: req.style,
            trigger_command: "#startup-shoelace".to_string(),
            document_limit: 1,
            pdf_limit: 1,
            strict_grounded_only: true,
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
            can_undo: false,
            can_redo: false,
        };

        let prev = self.session.read().await.clone();
        self.push_undo_snapshot(&prev).await;

        // Enforce strict 1-document / 1-PDF limit per prompt: clear old session PDFs and SVGs
        // (keep clips/ intact so Undo can restore clipped figures cleanly)
        if let Ok(entries) = std::fs::read_dir(self.work_dir.join("output")) {
            for entry in entries.flatten() {
                let p = entry.path();
                if matches!(p.extension().and_then(|e| e.to_str()), Some("pdf") | Some("svg")) {
                    let _ = std::fs::remove_file(p);
                }
            }
        }

        self.sync_history_flags(&mut next).await;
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
        let mut saved_image_path: Option<String> = None;
        let mut ocr_text = String::new();
        let mut ocr_blocks: Vec<ContentBlock> = Vec::new();
        let mut ocr_table: Option<TableData> = None;

        if let Some(b64) = &req.image_base64 {
            let clean_b64 = b64
                .split_once(",")
                .map(|(_, data)| data)
                .unwrap_or(b64.as_str());
            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(clean_b64.trim()) {
                let filename = format!("{clip_id}.png");
                let out_path = self.work_dir.join("clips").join(&filename);
                if std::fs::write(&out_path, &bytes).is_ok() {
                    let abs_path = out_path
                        .canonicalize()
                        .unwrap_or_else(|_| out_path.clone())
                        .to_string_lossy()
                        .trim_start_matches(r"\\?\")
                        .to_string();
                    let spatial = run_windows_ocr(&out_path).await;
                    let (plain, blks, tbl) = reconstruct_blocks_from_spatial_ocr(&spatial);
                    ocr_text = plain;
                    ocr_blocks = blks;
                    ocr_table = tbl;
                    saved_image = Some(filename);
                    saved_image_path = Some(abs_path);
                }
            }
        }

        let explicit_raw = req.raw_text.clone().unwrap_or_default().trim().to_string();
        let captured_text = if !ocr_text.trim().is_empty() {
            ocr_text.trim().to_string()
        } else {
            explicit_raw.clone()
        };

        // Never casually dump a raw screenshot into the PDF when the lassoed region is text/math!
        // Only embed the full image automatically if OCR found almost no text (pure graphic/diagram).
        let include_image = req
            .include_image
            .unwrap_or_else(|| saved_image.is_some() && captured_text.chars().count() < 25);

        let needs_repair = req.cropped_hint || looks_cropped(&captured_text);
        let mut needs_refinement = saved_image.is_some();

        let (ocr_heading, ocr_body) = split_heading_and_body(&captured_text);
        let mut locked_content = if !ocr_body.is_empty() {
            ocr_body
        } else {
            captured_text.clone()
        };
        let mut heading = req
            .heading
            .clone()
            .filter(|h| !h.trim().is_empty())
            .unwrap_or(ocr_heading);
        let mut table: Option<TableData> = ocr_table;
        let mut blocks: Vec<ContentBlock> = ocr_blocks;
        let mut links: Vec<LinkAsset>;
        let mut assets: Vec<EmbeddedAsset> = Vec::new();
        let mut source_url = req
            .source_url
            .clone()
            .unwrap_or_else(|| format!("desktop://{}", req.window_title));
        let mut source_slice_id: Option<String> = None;
        let mut source_page = req.page_hint;
        let mut image_url = req.image_url.clone();
        let mut backing_quote = truncate_preview(&captured_text, 220);
        let mut tokens_returned = estimate_tokens(&captured_text).max(12);
        let mut full_page_tokens = tokens_returned;
        let mut matched_source_context = String::new();
        let mut source_page_links: Vec<LinkAsset> = Vec::new();
        let mut repair = RepairAudit {
            repaired: false,
            reason: if !ocr_text.is_empty() {
                "Extracted structured region via 2D spatial OCR (ready for vision/sub-agent LaTeX polish).".to_string()
            } else {
                "Clip kept verbatim.".to_string()
            },
            source_url: req.source_url.clone(),
            slice_id: None,
            proof_hash: None,
            tokens_saved_pct: 0.0,
        };

        // Ground and repair ONLY using the actual region text (NEVER browser tab noise)
        let search_query = build_repair_query(
            &heading,
            &captured_text,
            req.agenda_slot.as_deref().unwrap_or(""),
        );
        let pdf_hint = extract_pdf_filename(&req.window_title);

        if !search_query.is_empty() {
            let candidate_url = if let Some(u) = &req.source_url {
                Some(u.clone())
            } else {
                let found = engine
                    .find(&FindRequest {
                        query: search_query.clone(),
                        role: "student".to_string(),
                        freshness: "any".to_string(),
                        limit: 6,
                        include_web: false,
                    })
                    .await;
                if let Some(pdf_name) = &pdf_hint {
                    found
                        .results
                        .iter()
                        .find(|h| h.url.to_ascii_lowercase().ends_with(&pdf_name.to_ascii_lowercase()))
                        .or_else(|| found.results.first())
                        .map(|h| h.url.clone())
                } else {
                    found.results.first().map(|h| h.url.clone())
                }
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
                        .find(|s| s.relevance_score >= 0.35);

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
                            matched_source_context = opened.content.clone();
                            source_page_links = opened.links.clone();
                            if table.is_none() {
                                table = opened.table.clone();
                            }
                            if !opened.assets.is_empty() {
                                assets = opened.assets.clone();
                            }
                            if image_url.is_none() {
                                image_url = opened.image_url.clone();
                            }
                            tokens_returned = opened.tokens_returned;
                            full_page_tokens = opened.full_page_tokens;

                            // Preserve spatial-OCR table/blocks when we captured a rich region image;
                            // only replace locked_content from source slice when the clip was text-only or empty.
                            if saved_image.is_none() && (needs_repair || locked_content.is_empty()) {
                                locked_content = strip_markdown_heading(&opened.content);
                                if heading.is_empty() {
                                    heading = opened.heading.clone();
                                }
                                repair = RepairAudit {
                                    repaired: true,
                                    reason: format!(
                                        "Grounded & repaired via find -> inspect -> open ({}#{})",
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

        // Partial-link preservation: even if >50% of a link/URL was cropped outside the selection,
        // recover and include the complete clickable link!
        links = recover_partial_links(&captured_text, &source_page_links);
        for lnk in &links {
            if !blocks
                .iter()
                .any(|b| matches!(b, ContentBlock::Link { url, .. } if url == &lnk.url))
            {
                blocks.push(ContentBlock::Link {
                    label: lnk.label.clone(),
                    url: lnk.url.clone(),
                });
            }
        }

        // Direct Vision Extraction (if GEMINI_API_KEY / GOOGLE_API_KEY is configured):
        // preserves 95% exact wording, exact placement, exact LaTeX, exact tables, and graphic sub-crops!
        if let Some(img_abs) = &saved_image_path {
            let agenda_titles: Vec<String> = {
                let s = self.session.read().await;
                s.agenda.iter().map(|a| a.title.clone()).collect()
            };
            if let Some(vis) = extract_region_with_vision(
                Path::new(img_abs),
                &matched_source_context,
                &source_page_links,
                &agenda_titles,
            )
            .await
            {
                if !vis.heading.trim().is_empty() {
                    heading = vis.heading;
                }
                if !vis.blocks.is_empty() {
                    blocks = vis.blocks;
                    materialize_asset_crops(&self.work_dir, &clip_id, Path::new(img_abs), &mut blocks);
                }
                for l in vis.links {
                    if !links.iter().any(|x| x.url == l.url) {
                        links.push(l);
                    }
                }
                if !vis.repair_note.trim().is_empty() {
                    repair.repaired = true;
                    repair.reason = vis.repair_note;
                }
                needs_refinement = false;
            }
        }

        if heading.is_empty() {
            heading = req
                .agenda_slot
                .clone()
                .unwrap_or_else(|| truncate_preview(&locked_content, 48));
        }
        if locked_content.is_empty() && saved_image.is_some() {
            locked_content = "Selected visual diagram/figure.".to_string();
        }

        let proof_hash = repair
            .proof_hash
            .clone()
            .unwrap_or_else(|| sha256_short(&locked_content));

        let mut session = self.session.write().await;
        self.push_undo_snapshot(&session).await;
        let matched_slot = match_agenda_slot(
            &session.agenda,
            req.agenda_slot.as_deref(),
            &heading,
            &locked_content,
        );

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
            .unwrap_or_else(|| "Foundations & General Notes".to_string());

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
            blocks,
            links,
            assets,
            image_file: saved_image,
            image_path: saved_image_path,
            include_image,
            needs_refinement,
            ocr_text,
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
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;

        (clip, session.clone())
    }

    pub async fn move_clip(&self, req: MoveClipRequest) -> Result<ShoelaceSession, String> {
        let mut session = self.session.write().await;
        let snapshot_before = session.clone();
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

        self.push_undo_snapshot(&snapshot_before).await;
        refresh_bridges_and_totals(&mut session);
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn undo(&self) -> Result<ShoelaceSession, String> {
        let prev = {
            let mut undo = self.undo_stack.write().await;
            undo.pop().ok_or_else(|| "Nothing to undo".to_string())?
        };

        let mut session = self.session.write().await;
        self.redo_stack.write().await.push(session.clone());
        *session = prev;
        refresh_bridges_and_totals(&mut session);
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn redo(&self) -> Result<ShoelaceSession, String> {
        let next = {
            let mut redo = self.redo_stack.write().await;
            redo.pop().ok_or_else(|| "Nothing to redo".to_string())?
        };

        let mut session = self.session.write().await;
        self.undo_stack.write().await.push(session.clone());
        *session = next;
        refresh_bridges_and_totals(&mut session);
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn pending_clips(&self) -> Vec<ClipItem> {
        let session = self.session.read().await;
        let mut out = Vec::new();
        for c in &session.unsorted_inbox {
            if c.needs_refinement {
                out.push(c.clone());
            }
        }
        for slot in &session.agenda {
            for c in &slot.clips {
                if c.needs_refinement {
                    out.push(c.clone());
                }
            }
        }
        out
    }

    pub async fn refine_clip(
        &self,
        clip_id: &str,
        req: RefineClipRequest,
    ) -> Result<ShoelaceSession, String> {
        let mut session = self.session.write().await;
        let snapshot_before = session.clone();

        let mut extracted: Option<ClipItem> = None;
        if let Some(pos) = session.unsorted_inbox.iter().position(|c| c.id == clip_id) {
            extracted = Some(session.unsorted_inbox.remove(pos));
        } else {
            for slot in &mut session.agenda {
                if let Some(pos) = slot.clips.iter().position(|c| c.id == clip_id) {
                    extracted = Some(slot.clips.remove(pos));
                    break;
                }
            }
        }

        let mut clip = extracted.ok_or_else(|| format!("Clip '{clip_id}' not found"))?;
        if let Some(h) = req.heading {
            clip.heading = h;
        }
        if let Some(content) = req.locked_content {
            clip.locked_content = content;
        }
        if let Some(math) = req.latex_math {
            clip.latex_math = if math.trim().is_empty() { None } else { Some(math) };
        }
        if let Some(tbl) = req.table {
            clip.table = Some(tbl);
        }
        if let Some(mut blks) = req.blocks {
            if let Some(img_abs) = &clip.image_path {
                materialize_asset_crops(&self.work_dir, &clip.id, Path::new(img_abs), &mut blks);
            }
            clip.blocks = blks;
        }
        if let Some(lnks) = req.links {
            clip.links = lnks;
        }
        if let Some(assts) = req.assets {
            clip.assets = assts;
        }
        if let Some(inc) = req.include_image {
            clip.include_image = inc;
        }
        if let Some(img_url) = req.image_url {
            clip.image_url = Some(img_url);
        }
        if let Some(note) = req.repair_note {
            clip.repair.repaired = true;
            clip.repair.reason = note;
        }
        clip.needs_refinement = false;

        let target_slot = match req.agenda_slot_index {
            Some(explicit) => explicit,
            None => clip.agenda_slot_index,
        };

        match target_slot {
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
            _ => {
                clip.agenda_slot_index = None;
                clip.agenda_slot_title = "Foundations & General Notes".to_string();
                clip.auto_reordered = false;
                session.unsorted_inbox.push(clip);
            }
        }

        self.push_undo_snapshot(&snapshot_before).await;
        refresh_bridges_and_totals(&mut session);
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn delete_clip(&self, clip_id: &str) -> Result<ShoelaceSession, String> {
        let mut session = self.session.write().await;
        let snapshot_before = session.clone();
        let mut removed = false;

        if let Some(pos) = session.unsorted_inbox.iter().position(|c| c.id == clip_id) {
            session.unsorted_inbox.remove(pos);
            removed = true;
        } else {
            for slot in &mut session.agenda {
                if let Some(pos) = slot.clips.iter().position(|c| c.id == clip_id) {
                    slot.clips.remove(pos);
                    removed = true;
                    break;
                }
            }
        }

        if !removed {
            return Err(format!("Clip '{clip_id}' not found"));
        }

        self.push_undo_snapshot(&snapshot_before).await;
        refresh_bridges_and_totals(&mut session);
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        Ok(session.clone())
    }

    pub async fn set_style(&self, style: DocumentStyle) -> ShoelaceSession {
        let mut session = self.session.write().await;
        if session.style != style {
            let snapshot_before = session.clone();
            self.push_undo_snapshot(&snapshot_before).await;
            session.style = style;
        }
        self.sync_history_flags(&mut session).await;
        self.compile_typst(&mut session).await;
        self.persist_and_broadcast(&session).await;
        session.clone()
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
        title: "MLF Complete Preparation — Topic 1: Linear Algebra".to_string(),
        goal: "exam notes — strictly grounded in selected sources (1 document, 1 PDF, no hallucination).".to_string(),
        raw_prompt: String::new(),
        style: DocumentStyle::StudyNotes,
        trigger_command: "#startup-shoelace".to_string(),
        document_limit: 1,
        pdf_limit: 1,
        strict_grounded_only: true,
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
        can_undo: false,
        can_redo: false,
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

#[derive(Debug, Default, Deserialize)]
struct SpatialOcrLine {
    text: String,
    x: f64,
    y: f64,
    #[allow(dead_code)]
    w: f64,
    #[allow(dead_code)]
    h: f64,
}

#[derive(Debug, Default, Deserialize)]
struct SpatialOcrPayload {
    #[allow(dead_code)]
    width: f64,
    #[allow(dead_code)]
    height: f64,
    #[serde(default)]
    lines: Vec<SpatialOcrLine>,
}

async fn run_windows_ocr(image_path: &Path) -> SpatialOcrPayload {
    #[cfg(windows)]
    {
        let script = PathBuf::from("scripts/ocr_region.ps1");
        if !script.exists() {
            return SpatialOcrPayload::default();
        }
        let out = tokio::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
                &script.to_string_lossy(),
                "-ImagePath",
                &image_path.to_string_lossy(),
            ])
            .output()
            .await;
        if let Ok(o) = out {
            if o.status.success() {
                let raw = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if let Ok(parsed) = serde_json::from_str::<SpatialOcrPayload>(&raw) {
                    return parsed;
                }
            }
        }
    }
    SpatialOcrPayload::default()
}

/// Group 2D OCR bounding boxes into visual rows by Y-coordinate, sorting cells left-to-right by X.
/// Automatically reconstructs multi-column tables (e.g. `Dot product | Meaning`) instead of flattening!
fn reconstruct_blocks_from_spatial_ocr(
    ocr: &SpatialOcrPayload,
) -> (String, Vec<ContentBlock>, Option<TableData>) {
    if ocr.lines.is_empty() {
        return (String::new(), Vec::new(), None);
    }

    let mut sorted: Vec<&SpatialOcrLine> = ocr.lines.iter().collect();
    sorted.sort_by(|a, b| {
        a.y.partial_cmp(&b.y)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal))
    });

    // Cluster into visual rows where |y - row_y| <= 16px
    let mut visual_rows: Vec<(f64, Vec<&SpatialOcrLine>)> = Vec::new();
    for line in sorted {
        if let Some((row_y, cells)) = visual_rows.last_mut() {
            if (line.y - *row_y).abs() <= 16.0 {
                cells.push(line);
                continue;
            }
        }
        visual_rows.push((line.y, vec![line]));
    }
    for (_, cells) in &mut visual_rows {
        cells.sort_by(|a, b| a.x.partial_cmp(&b.x).unwrap_or(std::cmp::Ordering::Equal));
    }

    let mut plain_lines = Vec::new();
    let mut blocks: Vec<ContentBlock> = Vec::new();
    let mut first_table: Option<TableData> = None;

    let mut i = 0;
    while i < visual_rows.len() {
        let cols = visual_rows[i].1.len();
        // Detect a structured table: 2+ consecutive multi-column rows
        if cols >= 2 {
            let mut j = i;
            while j < visual_rows.len() && visual_rows[j].1.len() >= 2 {
                j += 1;
            }
            if j - i >= 2 {
                let headers: Vec<String> = visual_rows[i]
                    .1
                    .iter()
                    .map(|c| c.text.trim().to_string())
                    .collect();
                let mut rows: Vec<Vec<String>> = Vec::new();
                plain_lines.push(headers.join(" | "));
                for (_, row_cells) in &visual_rows[i + 1..j] {
                    let row: Vec<String> = row_cells
                        .iter()
                        .map(|c| c.text.trim().to_string())
                        .collect();
                    plain_lines.push(row.join(" | "));
                    rows.push(row);
                }
                if first_table.is_none() {
                    first_table = Some(TableData {
                        headers: headers.clone(),
                        rows: rows.clone(),
                    });
                }
                blocks.push(ContentBlock::Table {
                    caption: String::new(),
                    headers,
                    rows,
                });
                i = j;
                continue;
            }
        }

        let row_text = visual_rows[i]
            .1
            .iter()
            .map(|c| c.text.trim())
            .collect::<Vec<_>>()
            .join(" ");
        if !row_text.is_empty() {
            plain_lines.push(row_text.clone());
            if blocks.is_empty() && row_text.len() <= 72 && !row_text.ends_with('.') {
                blocks.push(ContentBlock::Heading {
                    level: 2,
                    text: row_text,
                });
            } else {
                blocks.push(ContentBlock::Paragraph { text: row_text });
            }
        }
        i += 1;
    }

    (plain_lines.join("\n"), blocks, first_table)
}

/// Partial-link inclusion rule: even if >50% of a link/URL is cropped outside the selection,
/// if any recognizable fragment of the URL or anchor text appears inside the selection,
/// recover and include the complete, properly formatted clickable link.
fn recover_partial_links(captured_text: &str, page_links: &[LinkAsset]) -> Vec<LinkAsset> {
    let mut found = Vec::new();
    let lower = captured_text.to_ascii_lowercase();

    // 1. Direct URLs or partial URLs inside the captured text itself
    for word in captured_text.split_whitespace() {
        let clean = word.trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '.'));
        let cl = clean.to_ascii_lowercase();
        if cl.starts_with("http://") || cl.starts_with("https://") {
            if !found.iter().any(|l: &LinkAsset| l.url == clean) {
                found.push(LinkAsset {
                    label: clean.to_string(),
                    url: clean.to_string(),
                });
            }
        } else if cl.starts_with("www.") || cl.contains("youtu.be/") || cl.contains("youtube.com/") {
            let full = format!("https://{clean}");
            if !found.iter().any(|l: &LinkAsset| l.url == full) {
                found.push(LinkAsset {
                    label: clean.to_string(),
                    url: full,
                });
            }
        }
    }

    // 2. Match against source page hyperlinks — even a small partial fragment (>=4 chars of label or URL) matches!
    for pl in page_links {
        if found.iter().any(|x| x.url == pl.url) {
            continue;
        }
        let url_no_scheme = pl
            .url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .to_ascii_lowercase();
        let host = url_no_scheme.split('/').next().unwrap_or("");
        let label_lower = pl.label.to_ascii_lowercase();

        let partial_host_match = host.len() >= 4
            && (lower.contains(host)
                || lower
                    .split_whitespace()
                    .any(|w| w.len() >= 4 && host.contains(w)));
        let partial_label_match = label_lower
            .split_whitespace()
            .filter(|w| w.len() >= 4)
            .any(|w| lower.contains(w));
        let url_prefix_match = url_no_scheme.len() >= 6
            && lower.contains(&url_no_scheme[..6.min(url_no_scheme.len())]);

        if partial_host_match || partial_label_match || url_prefix_match {
            found.push(pl.clone());
        }
    }

    found
}

/// Crop normalized [x0, y0, x1, y1] graphic sub-regions out of the clip PNG so ONLY
/// diagrams/SVGs/charts/shapes are embedded as images (never surrounding text screenshots).
fn materialize_asset_crops(
    work_dir: &Path,
    clip_id: &str,
    src_png: &Path,
    blocks: &mut [ContentBlock],
) {
    let Ok(img) = image::open(src_png) else {
        return;
    };
    let (iw, ih) = (img.width(), img.height());
    if iw < 8 || ih < 8 {
        return;
    }

    let mut fig_idx = 0usize;
    for blk in blocks.iter_mut() {
        if let ContentBlock::Asset {
            local_file,
            crop_bbox: Some([x0, y0, x1, y1]),
            ..
        } = blk
        {
            let px0 = ((*x0).clamp(0.0, 1.0) * iw as f32).floor() as u32;
            let py0 = ((*y0).clamp(0.0, 1.0) * ih as f32).floor() as u32;
            let px1 = ((*x1).clamp(0.0, 1.0) * iw as f32).ceil() as u32;
            let py1 = ((*y1).clamp(0.0, 1.0) * ih as f32).ceil() as u32;
            let cw = px1.saturating_sub(px0);
            let ch = py1.saturating_sub(py0);
            if cw >= 16 && ch >= 16 {
                fig_idx += 1;
                let fname = format!("{clip_id}-fig-{fig_idx}.png");
                let dst = work_dir.join("clips").join(&fname);
                let cropped = img.crop_imm(px0, py0, cw, ch);
                if cropped.save(&dst).is_ok() {
                    *local_file = Some(fname);
                }
            }
        }
    }
}

fn extract_pdf_filename(window_title: &str) -> Option<String> {
    let lower = window_title.to_ascii_lowercase();
    let pdf_pos = lower.find(".pdf")?;
    let before = &window_title[..pdf_pos + 4];
    let name = before
        .rsplit(|c: char| matches!(c, ' ' | '/' | '\\' | '*' | '-' | '|'))
        .next()?
        .trim();
    if name.len() >= 5 {
        Some(name.to_string())
    } else {
        None
    }
}

fn split_heading_and_body(text: &str) -> (String, String) {
    let lines: Vec<String> = text
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        return (String::new(), String::new());
    }
    if lines.len() == 1 {
        return (truncate_preview(&lines[0], 60), lines[0].clone());
    }
    let first = lines[0].clone();
    if first.len() <= 80 && !first.ends_with('.') {
        (first, lines[1..].join("\n\n"))
    } else {
        (truncate_preview(&first, 56), lines.join("\n\n"))
    }
}

fn build_repair_query(heading: &str, captured_text: &str, slot: &str) -> String {
    let mut parts = Vec::new();
    if !slot.trim().is_empty() {
        parts.push(slot.trim().to_string());
    }
    if !heading.trim().is_empty() {
        parts.push(heading.trim().to_string());
    }
    if !captured_text.trim().is_empty() {
        parts.push(truncate_preview(captured_text, 100));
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

fn is_generic_math_word(tok: &str) -> bool {
    matches!(tok, "matrix" | "matrices" | "linear" | "algebra" | "topic" | "notes")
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

    let heading_tokens: Vec<String> = tokenize(heading);
    let body_tokens: Vec<String> = tokenize(content);
    let heading_lower = heading.to_ascii_lowercase();
    let haystack = format!("{heading_lower} {}", content.to_ascii_lowercase());
    let mut best: Option<(usize, f64)> = None;

    for slot in agenda {
        let slot_tokens = tokenize(&slot.title);
        if slot_tokens.is_empty() {
            continue;
        }
        let mut score = 0.0;
        let mut specific_hits = 0usize;
        let title_lower = slot.title.to_ascii_lowercase();

        if heading_lower.contains(&title_lower) {
            score += 4.5;
            specific_hits += 1;
        } else if haystack.contains(&title_lower) {
            score += 3.0;
            specific_hits += 1;
        }

        for tok in &slot_tokens {
            let in_heading = heading_tokens.iter().any(|h| h == tok || h.starts_with(tok));
            let in_body = body_tokens.iter().any(|b| b == tok || b.starts_with(tok));
            let weight = if is_generic_math_word(tok) { 0.35 } else { 1.0 };

            if in_heading {
                score += 2.0 * weight;
                if !is_generic_math_word(tok) {
                    specific_hits += 1;
                }
            } else if in_body {
                score += 1.0 * weight;
                if !is_generic_math_word(tok) {
                    specific_hits += 1;
                }
            }

            if tok == "svd" && haystack.contains("singular value") {
                score += 2.5;
                specific_hits += 1;
            }
            if tok == "pca" && haystack.contains("principal component") {
                score += 2.5;
                specific_hits += 1;
            }
            if tok == "positive" && (haystack.contains("psd") || haystack.contains("semidefinite"))
            {
                score += 1.8;
                specific_hits += 1;
            }
            if tok == "nullspace" && (haystack.contains("null space") || haystack.contains("nullity"))
            {
                score += 1.8;
                specific_hits += 1;
            }
        }

        // Require at least one distinguishing token match so "1. Vectors" NEVER lands in "5. SVD"
        if specific_hits > 0 && score >= 1.5 {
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
                "Agenda section {} of {}: {title} (strictly grounded in verified selections).",
                slot_idx + 1,
                session.agenda.len()
            )
        } else {
            let prev_title = &populated[pos - 1].1;
            format!(
                "Continuing from {prev_title} to {title} in agenda order (verified source slices only)."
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

    // Handle \begin{bmatrix} a & b \\ c & d \end{bmatrix} -> mat(delim: "[", a, b; c, d)
    for (env, delim) in [
        ("bmatrix", "["),
        ("pmatrix", "("),
        ("vmatrix", "|"),
        ("matrix", "("),
    ] {
        let open_tag = format!("\\begin{{{env}}}");
        let close_tag = format!("\\end{{{env}}}");
        while let Some(start) = s.find(&open_tag) {
            let after = &s[start + open_tag.len()..];
            let Some(end_rel) = after.find(&close_tag) else {
                break;
            };
            let inner = after[..end_rel].trim();
            let rows: Vec<String> = inner
                .split(r"\\")
                .map(|r| {
                    r.split('&')
                        .map(|c| c.trim())
                        .collect::<Vec<_>>()
                        .join(", ")
                })
                .filter(|r| !r.is_empty())
                .collect();
            let typ_mat = format!("mat(delim: \"{delim}\", {})", rows.join("; "));
            s = format!("{}{typ_mat}{}", &s[..start], &after[end_rel + close_tag.len()..]);
        }
    }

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
        (r"\cos", " cos "),
        (r"\sin", " sin "),
        (r"\tan", " tan "),
        (r"\log", " log "),
        (r"\ln", " ln "),
        (r"\exp", " exp "),
        (r"\infty", " oo "),
        (r"\approx", " approx "),
        (r"\equiv", " equiv "),
        (r"\implies", " ==> "),
        (r"\iff", " <==> "),
        (r"\rightarrow", " -> "),
        (r"\to", " -> "),
        (r"\phi", " phi "),
        (r"\det", " det "),
        (r"\sum", " sum "),
        (r"\prod", " product "),
        (r"\lambda", " lambda "),
        (r"\sigma", " sigma "),
        (r"\Sigma", " Sigma "),
        (r"\theta", " theta "),
        (r"\alpha", " alpha "),
        (r"\beta", " beta "),
        (r"\times", " times "),
        (r"\cdot", " dot "),
        (r"\neq", " != "),
        (r"\ge", " >= "),
        (r"\le", " <= "),
        (r"\in", " in "),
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
            | "mat"
            | "delim"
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
            | "phi"
            | "oo"
            | "approx"
            | "equiv"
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

fn render_typst_table(table: &TableData, style: DocumentStyle) -> String {
    let cols = table
        .headers
        .len()
        .max(table.rows.first().map(|r| r.len()).unwrap_or(1));
    let col_spec = vec!["1fr"; cols].join(", ");

    // Table structure & data stay 100% invariant; ONLY color & border rules harmonize with document style.
    let mut s = match style {
        DocumentStyle::Arxiv => format!(
            "#table(\n  columns: ({col_spec}),\n  inset: 6pt,\n  align: left,\n  stroke: (x, y) => (\n    top: if y == 0 {{ 1pt + black }} else if y == 1 {{ 0.5pt + black }} else {{ none }},\n    bottom: 0.4pt + rgb(\"#cccccc\"),\n  ),\n  fill: (_, y) => if y == 0 {{ rgb(\"#fafafa\") }},\n"
        ),
        DocumentStyle::Report => format!(
            "#table(\n  columns: ({col_spec}),\n  inset: 7pt,\n  align: left,\n  stroke: 0.5pt + rgb(\"#cbd5e1\"),\n  fill: (_, y) => if y == 0 {{ rgb(\"#1e293b\") }} else if calc.odd(y) {{ white }} else {{ rgb(\"#f8fafc\") }},\n"
        ),
        DocumentStyle::CompactSheet => format!(
            "#table(\n  columns: ({col_spec}),\n  inset: 5pt,\n  align: left,\n  stroke: 0.45pt + rgb(\"#a3a3a3\"),\n  fill: (_, y) => if y == 0 {{ rgb(\"#ededed\") }},\n"
        ),
        DocumentStyle::StudyNotes => format!(
            "#table(\n  columns: ({col_spec}),\n  inset: 8pt,\n  align: left,\n  stroke: 0.6pt + rgb(\"#d1d5db\"),\n  fill: (_, y) => if y == 0 {{ rgb(\"#f3f4f6\") }},\n"
        ),
    };

    if !table.headers.is_empty() {
        for h in &table.headers {
            if style == DocumentStyle::Report {
                s.push_str(&format!(
                    "  [#text(fill: white, weight: \"bold\")[{}]],\n",
                    escape_typst_text(h)
                ));
            } else {
                s.push_str(&format!("  [*{}*],\n", escape_typst_text(h)));
            }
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
    let style = session.style;
    let mut out = String::new();

    match style {
        DocumentStyle::Arxiv => {
            out.push_str(
                r##"#set page(
  paper: "a4",
  margin: (x: 18mm, y: 20mm),
  numbering: "1",
)
#set text(font: "New Computer Modern", size: 9.5pt, fill: rgb("#111111"))
#show math.equation: set text(font: "New Computer Modern Math")
#set par(justify: true, leading: 0.62em, spacing: 0.78em)
#show heading.where(level: 1): it => block(above: 1.25em, below: 0.45em)[
  #set text(size: 11.5pt, weight: "bold", fill: rgb("#000000"))
  #it
]
#show heading.where(level: 2): it => block(above: 0.9em, below: 0.35em)[
  #set text(size: 10pt, weight: "bold", fill: rgb("#1a1a1a"))
  #it
]

"##,
            );
            // Centered full-width arXiv paper title + abstract header
            out.push_str(&format!(
                "#align(center)[\n  #text(size: 16pt, weight: \"bold\")[{}]\n  #v(5pt)\n  #text(size: 9pt, style: \"italic\", fill: rgb(\"#444444\"))[Preprint · Compiled with Shoelace]\n]\n#v(6pt)\n",
                escape_typst_text(&session.title)
            ));
            if !session.goal.trim().is_empty() {
                out.push_str(&format!(
                    "#pad(x: 10mm)[\n  #align(center)[#text(size: 9pt, weight: \"bold\")[Abstract]]\n  #v(2pt)\n  #text(size: 8.8pt, fill: rgb(\"#222222\"))[{}]\n]\n#v(8pt)\n#line(length: 100%, stroke: 0.5pt + rgb(\"#cccccc\"))\n#v(8pt)\n",
                    escape_typst_text(&session.goal)
                ));
            }
            out.push_str("#columns(2, gutter: 6mm)[\n");
        }
        DocumentStyle::Report => {
            out.push_str(
                r##"#set page(
  paper: "a4",
  margin: (x: 22mm, y: 22mm),
  footer: context [
    #set text(font: "Segoe UI", size: 8.5pt, fill: rgb("#64748b"))
    #h(1fr)
    Page #counter(page).display("1 of 1", both: true)
  ],
)
#set text(font: "Calibri", size: 10.5pt, fill: rgb("#0f172a"))
#show math.equation: set text(font: "New Computer Modern Math")
#set par(justify: false, leading: 0.68em, spacing: 0.85em)
#show heading.where(level: 1): it => block(above: 1.4em, below: 0.5em)[
  #set text(font: "Segoe UI", size: 14pt, weight: "bold", fill: rgb("#1e293b"))
  #it
  #v(-3pt)
  #line(length: 100%, stroke: 0.6pt + rgb("#cbd5e1"))
]
#show heading.where(level: 2): it => block(above: 1.0em, below: 0.35em)[
  #set text(font: "Segoe UI", size: 11.2pt, weight: "semibold", fill: rgb("#334155"))
  #it
]

"##,
            );
            out.push_str(&format!(
                "#line(length: 100%, stroke: 2pt + rgb(\"#1e293b\"))\n#v(6pt)\n#text(font: \"Segoe UI\", size: 19pt, weight: \"bold\", fill: rgb(\"#0f172a\"))[{}]\n#v(4pt)\n",
                escape_typst_text(&session.title)
            ));
            if !session.goal.trim().is_empty() {
                out.push_str(&format!(
                    "#text(size: 10pt, fill: rgb(\"#475569\"))[{}]\n#v(8pt)\n",
                    escape_typst_text(&session.goal)
                ));
            }
        }
        DocumentStyle::CompactSheet => {
            out.push_str(
                r##"#set page(
  paper: "a4",
  margin: (x: 12mm, y: 12mm),
)
#set text(font: "Segoe UI", size: 8.8pt, fill: rgb("#111111"))
#show math.equation: set text(font: "New Computer Modern Math")
#set par(justify: false, leading: 0.55em, spacing: 0.6em)
#show heading.where(level: 1): it => block(above: 0.9em, below: 0.3em)[
  #set text(size: 10.5pt, weight: "bold", fill: rgb("#000000"))
  #it
]
#show heading.where(level: 2): it => block(above: 0.65em, below: 0.25em)[
  #set text(size: 9.2pt, weight: "bold", fill: rgb("#262626"))
  #it
]

"##,
            );
            out.push_str(&format!(
                "#text(size: 13.5pt, weight: \"bold\")[{}]\n#v(2pt)\n#line(length: 100%, stroke: 0.75pt + rgb(\"#404040\"))\n#v(5pt)\n#columns(2, gutter: 5mm)[\n",
                escape_typst_text(&session.title)
            ));
        }
        DocumentStyle::StudyNotes => {
            out.push_str(
                r##"#set page(
  paper: "a4",
  margin: (x: 24mm, y: 22mm),
  footer: context [
    #set text(font: "Segoe UI", size: 8.5pt, fill: rgb("#737373"))
    #h(1fr)
    #counter(page).display("1 / 1", both: true)
  ],
)
#set text(font: "Segoe UI", size: 10.5pt, fill: rgb("#171717"))
#show math.equation: set text(font: "New Computer Modern Math")
#set par(justify: false, leading: 0.72em, spacing: 0.9em)
#show heading.where(level: 1): it => block(above: 1.5em, below: 0.55em)[
  #set text(size: 15pt, weight: "bold", fill: rgb("#111111"))
  #it
]
#show heading.where(level: 2): it => block(above: 1.1em, below: 0.4em)[
  #set text(size: 11.5pt, weight: "bold", fill: rgb("#1f1f1f"))
  #it
]

"##,
            );
            out.push_str(&format!(
                "#block(below: 0.5em)[\n  #text(size: 20pt, weight: \"bold\", fill: rgb(\"#111111\"))[{}]\n]\n",
                escape_typst_text(&session.title)
            ));
            if !session.goal.trim().is_empty() {
                out.push_str(&format!(
                    "#block(below: 0.8em)[\n  #text(size: 11pt, weight: \"semibold\", fill: rgb(\"#333333\"))[{}]\n]\n",
                    escape_typst_text(&session.goal)
                ));
            }
        }
    }

    // Agenda outline (shown cleanly for StudyNotes & Report; omitted inside 2-column arXiv/CompactSheet)
    if !session.agenda.is_empty()
        && matches!(style, DocumentStyle::StudyNotes | DocumentStyle::Report)
    {
        out.push_str("#text(size: 10pt, fill: rgb(\"#262626\"))[Contents:]\n");
        for slot in &session.agenda {
            out.push_str(&format!("- {}\n", escape_typst_text(&slot.title)));
        }
        out.push_str("\n#v(4pt)\n#line(length: 100%, stroke: 0.5pt + rgb(\"#e5e5e5\"))\n#v(6pt)\n\n");
    }

    let has_any_clips =
        session.agenda.iter().any(|s| !s.clips.is_empty()) || !session.unsorted_inbox.is_empty();

    if !has_any_clips {
        out.push_str(
            "#text(size: 9.5pt, fill: rgb(\"#666666\"))[No sections clipped yet. Select regions from your source document to populate each agenda topic in order.]\n",
        );
        if matches!(style, DocumentStyle::Arxiv | DocumentStyle::CompactSheet) {
            out.push_str("]\n");
        }
        return out;
    }

    // Foundational / prerequisite clips appear first in logical order
    if !session.unsorted_inbox.is_empty() {
        out.push_str("= Foundations & Prerequisite Notes\n");
        for clip in &session.unsorted_inbox {
            out.push_str(&render_clip_block(clip, style));
        }
        if !matches!(style, DocumentStyle::Arxiv | DocumentStyle::CompactSheet) {
            out.push_str("#v(4pt)\n#line(length: 100%, stroke: 0.45pt + rgb(\"#ebebeb\"))\n#v(4pt)\n\n");
        }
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
        if !slot.bridge_intro.is_empty() && style != DocumentStyle::CompactSheet {
            out.push_str(&format!(
                "#text(size: 9.2pt, fill: rgb(\"#404040\"))[{}]\n\n",
                escape_typst_text(&slot.bridge_intro)
            ));
        }

        for clip in &slot.clips {
            out.push_str(&render_clip_block(clip, style));
        }

        if !matches!(style, DocumentStyle::Arxiv | DocumentStyle::CompactSheet) {
            out.push_str("#v(4pt)\n#line(length: 100%, stroke: 0.45pt + rgb(\"#ebebeb\"))\n#v(4pt)\n\n");
        }
    }

    if matches!(style, DocumentStyle::Arxiv | DocumentStyle::CompactSheet) {
        out.push_str("]\n");
    }

    out
}

fn render_clip_block(clip: &ClipItem, style: DocumentStyle) -> String {
    let mut out = String::new();
    let link_color = match style {
        DocumentStyle::Arxiv => "#000080",
        DocumentStyle::Report => "#0f4c81",
        DocumentStyle::CompactSheet => "#1d4ed8",
        DocumentStyle::StudyNotes => "#1d4ed8",
    };
    let fig_width = match style {
        DocumentStyle::Arxiv | DocumentStyle::CompactSheet => "96%",
        _ => "76%",
    };

    if !clip.blocks.is_empty() {
        let first_is_heading = matches!(clip.blocks.first(), Some(ContentBlock::Heading { .. }));
        if !first_is_heading && !clip.heading.trim().is_empty() {
            out.push_str(&format!("== {}\n", escape_typst_text(&clip.heading)));
        }
        for blk in &clip.blocks {
            match blk {
                ContentBlock::Heading { level, text } => {
                    let prefix = if *level <= 2 { "==" } else { "===" };
                    out.push_str(&format!("{prefix} {}\n", escape_typst_text(text)));
                }
                ContentBlock::Paragraph { text } => {
                    if !text.trim().is_empty() {
                        out.push_str(&escape_typst_text(text.trim()));
                        out.push_str("\n\n");
                    }
                }
                ContentBlock::Math { latex } => {
                    if !latex.trim().is_empty() {
                        let typ_math = latex_to_typst_math(latex);
                        out.push_str(&format!("$ {typ_math} $\n\n"));
                    }
                }
                ContentBlock::Table {
                    caption,
                    headers,
                    rows,
                } => {
                    if !caption.trim().is_empty() {
                        out.push_str(&format!(
                            "#text(size: 9pt, weight: \"semibold\", fill: rgb(\"#374151\"))[{}]\n#v(2pt)\n",
                            escape_typst_text(caption)
                        ));
                    }
                    out.push_str(&render_typst_table(
                        &TableData {
                            headers: headers.clone(),
                            rows: rows.clone(),
                        },
                        style,
                    ));
                    out.push_str("#v(6pt)\n");
                }
                ContentBlock::Bullets { items } => {
                    for item in items {
                        if !item.trim().is_empty() {
                            out.push_str(&format!("- {}\n", escape_typst_text(item.trim())));
                        }
                    }
                    out.push('\n');
                }
                ContentBlock::Asset {
                    kind,
                    caption,
                    url,
                    local_file,
                    ..
                } => {
                    // Embedded graphics/SVGs/PNGs/GIFs keep their exact visual content untouched!
                    if let Some(fname) = local_file {
                        out.push_str(&format!(
                            "#figure(\n  image(\"clips/{fname}\", width: {fig_width}),\n  caption: [{}],\n)\n#v(6pt)\n",
                            escape_typst_text(caption)
                        ));
                    } else if *kind == AssetKind::Video {
                        if let Some(u) = url {
                            out.push_str(&format!(
                                "#block(stroke: 0.5pt + rgb(\"#cbd5e1\"), fill: rgb(\"#fafafa\"), inset: 6pt, radius: 2pt, width: 100%)[\n  *Video:* #link(\"{}\")[#text(fill: rgb(\"{link_color}\"))[{}]]\n]\n#v(4pt)\n",
                                u.replace('"', "%22"),
                                escape_typst_text(if caption.is_empty() { u } else { caption })
                            ));
                        }
                    } else if let Some(u) = url {
                        out.push_str(&format!(
                            "Asset ({:?}): #link(\"{}\")[#text(fill: rgb(\"{link_color}\"))[{}]]\n\n",
                            kind,
                            u.replace('"', "%22"),
                            escape_typst_text(if caption.is_empty() { u } else { caption })
                        ));
                    }
                }
                ContentBlock::Link { label, url } => {
                    out.push_str(&format!(
                        "#link(\"{}\")[#text(fill: rgb(\"{link_color}\"))[{}]]\n\n",
                        url.replace('"', "%22"),
                        escape_typst_text(if label.is_empty() { url } else { label })
                    ));
                }
            }
        }
    } else {
        out.push_str(&format!("== {}\n", escape_typst_text(&clip.heading)));

        for para in clip.locked_content.split("\n\n") {
            let p = para.trim();
            if p.is_empty() {
                continue;
            }
            if clip.table.is_some() && p.starts_with('|') {
                continue;
            }
            out.push_str(&escape_typst_text(p));
            out.push_str("\n\n");
        }

        if let Some(latex) = &clip.latex_math {
            if !latex.trim().is_empty() {
                let typ_math = latex_to_typst_math(latex);
                out.push_str(&format!("$ {typ_math} $\n\n"));
            }
        }

        if let Some(table) = &clip.table {
            out.push_str(&render_typst_table(table, style));
            out.push_str("#v(4pt)\n");
        }

        for lnk in &clip.links {
            out.push_str(&format!(
                "#link(\"{}\")[#text(fill: rgb(\"{link_color}\"))[{}]]\n\n",
                lnk.url.replace('"', "%22"),
                escape_typst_text(&lnk.label)
            ));
        }
    }

    if clip.include_image {
        if let Some(img_file) = &clip.image_file {
            out.push_str(&format!(
                "#figure(\n  image(\"clips/{img_file}\", width: {fig_width}),\n  caption: [{}],\n)\n#v(4pt)\n",
                escape_typst_text(&clip.heading)
            ));
        }
    }

    let source_label = short_source_label(&clip.source_url);
    let slice_tag = clip
        .source_slice_id
        .as_deref()
        .map(|s| format!("#{s}"))
        .unwrap_or_default();

    out.push_str(&format!(
        "#text(size: 7.5pt, fill: rgb(\"#737373\"))[Source: {}{} ({})]\n#v(5pt)\n\n",
        escape_typst_text(&source_label),
        escape_typst_text(&slice_tag),
        escape_typst_text(&clip.proof_hash)
    ));

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spatial_ocr_reconstructs_two_column_table_instead_of_flattening() {
        let ocr = SpatialOcrPayload {
            width: 800.0,
            height: 500.0,
            lines: vec![
                SpatialOcrLine { text: "Geometric meaning".into(), x: 40.0, y: 20.0, w: 200.0, h: 24.0 },
                SpatialOcrLine { text: "The dot product tells us how aligned two vectors are.".into(), x: 40.0, y: 60.0, w: 420.0, h: 18.0 },
                // Deliberately scrambled column-major order (just like Windows OCR returns!)
                SpatialOcrLine { text: "Dot product".into(), x: 40.0, y: 180.0, w: 100.0, h: 18.0 },
                SpatialOcrLine { text: "Positive".into(), x: 40.0, y: 220.0, w: 80.0, h: 18.0 },
                SpatialOcrLine { text: "Zero".into(), x: 40.0, y: 260.0, w: 60.0, h: 18.0 },
                SpatialOcrLine { text: "Negative".into(), x: 40.0, y: 300.0, w: 80.0, h: 18.0 },
                SpatialOcrLine { text: "Meaning".into(), x: 340.0, y: 181.0, w: 90.0, h: 18.0 },
                SpatialOcrLine { text: "Angle is acute".into(), x: 340.0, y: 219.0, w: 140.0, h: 18.0 },
                SpatialOcrLine { text: "Vectors are perpendicular".into(), x: 340.0, y: 261.0, w: 200.0, h: 18.0 },
                SpatialOcrLine { text: "Angle is obtuse".into(), x: 340.0, y: 299.0, w: 150.0, h: 18.0 },
            ],
        };

        let (_, blocks, tbl) = reconstruct_blocks_from_spatial_ocr(&ocr);
        let table = tbl.expect("2-column table should be reconstructed");
        assert_eq!(table.headers, vec!["Dot product", "Meaning"]);
        assert_eq!(table.rows.len(), 3);
        assert_eq!(table.rows[0], vec!["Positive", "Angle is acute"]);
        assert_eq!(table.rows[1], vec!["Zero", "Vectors are perpendicular"]);
        assert_eq!(table.rows[2], vec!["Negative", "Angle is obtuse"]);
        assert!(blocks.iter().any(|b| matches!(b, ContentBlock::Table { .. })));
    }

    #[test]
    fn partial_link_is_recovered_even_when_over_half_cropped() {
        let page_links = vec![
            LinkAsset {
                label: "3Blue1Brown Dot Products Video".into(),
                url: "https://www.youtube.com/watch?v=LyGKycYT2v0".into(),
            },
        ];
        // More than 50% of the link text/URL is cropped out — only "youtube" or "3Blue1Brown" fragment remains
        let found = recover_partial_links("Watch the lecture at yout... (3Blue1Brown)", &page_links);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://www.youtube.com/watch?v=LyGKycYT2v0");
    }

    #[test]
    fn latex_cos_theta_and_bmatrix_convert_cleanly() {
        let m1 = latex_to_typst_math(r"a^T b = \|a\| \|b\| \cos\theta");
        assert!(m1.contains("cos") && m1.contains("theta"), "got: {m1}");
        let m2 = latex_to_typst_math(r"v = \begin{bmatrix} 3 \\ 4 \end{bmatrix}");
        assert!(m2.contains("mat(delim: \"[\", 3; 4)"), "got: {m2}");
    }
}
