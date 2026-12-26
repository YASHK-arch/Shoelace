use crate::fixtures::load_builtin_fixtures;
use crate::ranking::{
    age_days, build_why, compute_trust_score, evaluate_warnings, is_superseded, latest_versions,
    relevance_score, role_multiplier, round2, slice_relevance, tokenize,
};
use crate::slicer::{best_backing_sentence, parse_html_page, parse_pdf_file, ParsedPage};
use crate::types::{
    FindHit, FindRequest, FindResponse, InspectRequest, InspectResponse, OpenRequest, OpenResponse,
    SliceSummary, SourceKind, VerifyClaimRequest, VerifyClaimResponse,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::RwLock;

pub struct SearchEngine {
    pages: RwLock<Vec<ParsedPage>>,
    by_url: RwLock<HashMap<String, usize>>,
    seen_hashes: RwLock<HashMap<String, String>>,
    http: reqwest::Client,
}

impl SearchEngine {
    pub fn new(pdf_dirs: &[PathBuf]) -> Self {
        let mut pages = load_builtin_fixtures();
        for dir in pdf_dirs {
            if dir.exists() {
                Self::collect_pdfs_into(dir, &mut pages);
            }
        }
        let mut by_url = HashMap::new();
        for (idx, p) in pages.iter().enumerate() {
            by_url.insert(p.url.clone(), idx);
        }
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(8))
            .user_agent("ShoelaceAgentSearch/0.1 (+https://github.com/YASHK-arch/Shoelace)")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            pages: RwLock::new(pages),
            by_url: RwLock::new(by_url),
            seen_hashes: RwLock::new(HashMap::new()),
            http,
        }
    }

    fn collect_pdfs_into(dir: &Path, out: &mut Vec<ParsedPage>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .map(|e| e.eq_ignore_ascii_case("pdf"))
                        .unwrap_or(false)
            })
            .collect();
        paths.sort();

        for path in paths {
            match parse_pdf_file(&path) {
                Ok(parsed) => out.push(parsed),
                Err(err) => eprintln!("shoelace: skipped {}: {err}", path.display()),
            }
        }
    }

    pub async fn index_directory(&self, dir: &Path) -> usize {
        let mut added_pages = Vec::new();
        Self::collect_pdfs_into(dir, &mut added_pages);
        let mut pages = self.pages.write().await;
        let mut by_url = self.by_url.write().await;
        let mut count = 0usize;
        for page in added_pages {
            if let Some(&idx) = by_url.get(&page.url) {
                pages[idx] = page;
            } else {
                let idx = pages.len();
                by_url.insert(page.url.clone(), idx);
                pages.push(page);
                count += 1;
            }
        }
        count
    }

    pub async fn corpus_summary(&self) -> (usize, usize) {
        let pages = self.pages.read().await;
        let pdfs = pages
            .iter()
            .filter(|p| p.source_kind == SourceKind::LocalPdf)
            .count();
        (pages.len(), pdfs)
    }

    pub async fn list_sources(&self) -> Vec<serde_json::Value> {
        let pages = self.pages.read().await;
        pages
            .iter()
            .map(|p| {
                serde_json::json!({
                    "url": p.url,
                    "title": p.title,
                    "source_kind": p.source_kind,
                    "slices": p.slices.len(),
                    "full_page_tokens": p.full_page_tokens,
                    "date": p.date,
                })
            })
            .collect()
    }

    pub async fn ensure_loaded(&self, url: &str) -> Result<ParsedPage, String> {
        // 1. Check in-memory cache first
        {
            let by_url = self.by_url.read().await;
            if let Some(&idx) = by_url.get(url) {
                let pages = self.pages.read().await;
                return Ok(pages[idx].clone());
            }
        }

        // 2. Local file path or file:/// URL
        let local_candidate = if let Some(stripped) = url.strip_prefix("file:///") {
            Some(PathBuf::from(stripped))
        } else if Path::new(url).exists() {
            Some(PathBuf::from(url))
        } else {
            None
        };

        if let Some(path) = local_candidate {
            let parsed = if path
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("pdf"))
                .unwrap_or(false)
            {
                parse_pdf_file(&path)?
            } else {
                let html = std::fs::read_to_string(&path)
                    .map_err(|e| format!("Could not read local file {}: {e}", path.display()))?;
                parse_html_page(url, &html, SourceKind::WebPage)
            };
            self.upsert_page(parsed.clone()).await;
            return Ok(parsed);
        }

        // 3. Live HTTP(S) fetch
        if url.starts_with("http://") || url.starts_with("https://") {
            let resp = self
                .http
                .get(url)
                .send()
                .await
                .map_err(|e| format!("HTTP fetch failed for {url}: {e}"))?;
            let status = resp.status();
            if !status.is_success() {
                return Err(format!("HTTP {status} fetching {url}"));
            }
            let body = resp
                .text()
                .await
                .map_err(|e| format!("Failed reading body for {url}: {e}"))?;
            let kind = infer_web_source_kind(url);
            let parsed = parse_html_page(url, &body, kind);
            self.upsert_page(parsed.clone()).await;
            return Ok(parsed);
        }

        Err(format!("Unknown or unreachable URL: {url}"))
    }

    async fn upsert_page(&self, page: ParsedPage) {
        let mut pages = self.pages.write().await;
        let mut by_url = self.by_url.write().await;
        if let Some(&idx) = by_url.get(&page.url) {
            pages[idx] = page;
        } else {
            let idx = pages.len();
            by_url.insert(page.url.clone(), idx);
            pages.push(page);
        }
    }

    async fn fetch_ddg_candidates(&self, query: &str) -> Vec<ParsedPage> {
        let url = format!(
            "https://html.duckduckgo.com/html/?q={}",
            urlencoding::encode(query)
        );
        let Ok(resp) = self.http.get(&url).send().await else {
            return Vec::new();
        };
        let Ok(html) = resp.text().await else {
            return Vec::new();
        };

        let links = {
            let doc = scraper::Html::parse_document(&html);
            let Ok(sel) = scraper::Selector::parse("a.result__a") else {
                return Vec::new();
            };
            let mut found = Vec::new();
            for a in doc.select(&sel).take(3) {
                if let Some(href) = a.value().attr("href") {
                    if href.starts_with("http://") || href.starts_with("https://") {
                        found.push(href.to_string());
                    }
                }
            }
            found
        };

        let mut fetched = Vec::new();
        for link in links {
            if let Ok(page) = self.ensure_loaded(&link).await {
                fetched.push(page);
            }
        }
        fetched
    }

    pub async fn find(&self, req: &FindRequest) -> FindResponse {
        let started = Instant::now();
        if req.include_web {
            let _ = self.fetch_ddg_candidates(&req.query).await;
        }

        let pages = self.pages.read().await;
        let latest_map = latest_versions(&pages);
        let query_tokens = tokenize(&req.query);
        let mut hits: Vec<FindHit> = Vec::new();

        for page in pages.iter() {
            let (rel, matched) = relevance_score(&query_tokens, &page.title, &page.full_text_lower);
            if !query_tokens.is_empty() && rel == 0.0 {
                continue;
            }
            let trust = compute_trust_score(page, &req.freshness, &latest_map);
            let role_mult = role_multiplier(&req.role, page);
            let final_score = round2((rel * 0.48 + trust * 0.52) * role_mult);
            let warnings = evaluate_warnings(page, &req.freshness, &latest_map);
            let age = age_days(page.date.as_deref());
            let superseded_by = is_superseded(page, &latest_map);
            let why = build_why(
                page,
                &matched,
                age,
                &req.freshness,
                superseded_by.as_deref(),
                trust,
                &req.role,
            );

            hits.push(FindHit {
                url: page.url.clone(),
                title: page.title.clone(),
                date: page.date.clone(),
                age_days: age,
                source_kind: page.source_kind,
                version: page.version.clone(),
                trust_score: trust,
                relevance_score: rel,
                final_score,
                warnings,
                why,
            });
        }

        hits.sort_by(|a, b| {
            b.final_score
                .partial_cmp(&a.final_score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| {
                    b.trust_score
                        .partial_cmp(&a.trust_score)
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
        });

        let total_candidates = hits.len();
        let limit = req.limit.clamp(1, 25);
        hits.truncate(limit);

        FindResponse {
            query: req.query.clone(),
            role: req.role.clone(),
            freshness: req.freshness.clone(),
            total_candidates,
            results: hits,
            latency_ms: started.elapsed().as_millis(),
        }
    }

    pub async fn inspect(&self, req: &InspectRequest) -> Result<InspectResponse, String> {
        let started = Instant::now();
        let page = self.ensure_loaded(&req.url).await?;
        let pages = self.pages.read().await;
        let latest_map = latest_versions(&pages);
        let query_tokens = tokenize(&req.query);
        let warnings = evaluate_warnings(&page, "recent", &latest_map);
        let trust = compute_trust_score(&page, "recent", &latest_map);

        let changed = {
            let mut seen = self.seen_hashes.write().await;
            let prev = seen.insert(page.url.clone(), page.content_hash.clone());
            matches!(prev, Some(old) if old != page.content_hash)
        };

        let mut outline: Vec<SliceSummary> = page
            .slices
            .iter()
            .map(|s| SliceSummary {
                slice_id: s.slice_id.clone(),
                kind: s.kind,
                heading: s.heading.clone(),
                preview: s.preview.clone(),
                page: s.page,
                tokens: s.tokens,
                relevance_score: slice_relevance(&query_tokens, &s.heading, &s.content),
                proof_hash: s.proof_hash.clone(),
            })
            .collect();

        if !query_tokens.is_empty() {
            outline.sort_by(|a, b| {
                b.relevance_score
                    .partial_cmp(&a.relevance_score)
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        }

        Ok(InspectResponse {
            url: page.url.clone(),
            title: page.title.clone(),
            date: page.date.clone(),
            age_days: age_days(page.date.as_deref()),
            source_kind: page.source_kind,
            version: page.version.clone(),
            trust_score: trust,
            content_hash: page.content_hash.clone(),
            changed_since_last_inspect: changed,
            warnings,
            full_page_tokens: page.full_page_tokens,
            outline,
            latency_ms: started.elapsed().as_millis(),
        })
    }

    pub async fn open(&self, req: &OpenRequest) -> Result<OpenResponse, String> {
        let started = Instant::now();
        let page = self.ensure_loaded(&req.url).await?;
        let pages = self.pages.read().await;
        let latest_map = latest_versions(&pages);

        let slice = page
            .slices
            .iter()
            .find(|s| s.slice_id == req.slice_id)
            .ok_or_else(|| {
                format!(
                    "Slice '{}' not found on '{}'. Call /inspect first to list valid slice IDs.",
                    req.slice_id, req.url
                )
            })?;

        let savings = if page.full_page_tokens > 0 {
            round2(
                ((page.full_page_tokens.saturating_sub(slice.tokens)) as f64
                    / page.full_page_tokens as f64)
                    * 100.0,
            )
        } else {
            0.0
        };

        let warnings = evaluate_warnings(&page, "recent", &latest_map);
        let (quote, _) = best_backing_sentence(&slice.content, &slice.heading);

        Ok(OpenResponse {
            url: page.url.clone(),
            slice_id: slice.slice_id.clone(),
            kind: slice.kind,
            heading: slice.heading.clone(),
            content: slice.content.clone(),
            table: slice.table.clone(),
            page: slice.page,
            image_url: slice.image_url.clone(),
            links: slice.links.clone(),
            assets: slice.assets.clone(),
            backing_quote: quote.unwrap_or_else(|| slice.preview.clone()),
            proof_hash: slice.proof_hash.clone(),
            tokens_returned: slice.tokens,
            full_page_tokens: page.full_page_tokens,
            token_savings_pct: savings,
            warnings,
            latency_ms: started.elapsed().as_millis(),
        })
    }

    pub async fn verify_claim(
        &self,
        req: &VerifyClaimRequest,
    ) -> Result<VerifyClaimResponse, String> {
        let opened = self
            .open(&OpenRequest {
                url: req.url.clone(),
                slice_id: req.slice_id.clone(),
            })
            .await?;

        let (best_sentence, score) = best_backing_sentence(&opened.content, &req.claim);
        // Check numeric consistency too: any numbers mentioned in claim should appear in slice
        let claim_nums: Vec<String> = req
            .claim
            .split(|c: char| !c.is_ascii_digit())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect();
        let nums_match = claim_nums.iter().all(|n| opened.content.contains(n));

        let supported = score >= 0.45 && nums_match && best_sentence.is_some();
        let verdict = if supported {
            "VERIFIED — backed by exact sentence in opened slice".to_string()
        } else if !nums_match {
            "DROP_CLAIM — numerical claim contradicts or is absent from the source slice"
                .to_string()
        } else {
            "DROP_CLAIM — source slice does not contain backing evidence for this claim".to_string()
        };

        Ok(VerifyClaimResponse {
            supported,
            confidence: if supported { score } else { round2(score * 0.4) },
            verdict,
            backing_sentence: if supported { best_sentence } else { None },
            proof_hash: opened.proof_hash,
            url: opened.url,
            slice_id: opened.slice_id,
        })
    }
}

fn infer_web_source_kind(url: &str) -> SourceKind {
    let lower = url.to_ascii_lowercase();
    if lower.contains("docs.") || lower.contains("/docs/") || lower.contains("readthedocs") {
        SourceKind::OfficialDocs
    } else if lower.contains("/releases") || lower.contains("changelog") {
        SourceKind::ReleaseNotes
    } else if lower.contains("arxiv.org") || lower.contains("rfc-editor") || lower.contains("w3.org")
    {
        SourceKind::PrimarySpec
    } else if lower.contains("reddit.com")
        || lower.contains("stackoverflow.com")
        || lower.contains("forum")
    {
        SourceKind::Forum
    } else {
        SourceKind::WebPage
    }
}
