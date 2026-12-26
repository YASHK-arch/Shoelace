use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    LocalPdf,
    OfficialDocs,
    ReleaseNotes,
    PrimarySpec,
    MaintainerBlog,
    Forum,
    SeoBlog,
    WebPage,
    Unknown,
}

impl SourceKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            SourceKind::LocalPdf => "local_pdf",
            SourceKind::OfficialDocs => "official_docs",
            SourceKind::ReleaseNotes => "release_notes",
            SourceKind::PrimarySpec => "primary_spec",
            SourceKind::MaintainerBlog => "maintainer_blog",
            SourceKind::Forum => "forum",
            SourceKind::SeoBlog => "seo_blog",
            SourceKind::WebPage => "web_page",
            SourceKind::Unknown => "unknown",
        }
    }

    pub fn base_trust(&self) -> f64 {
        match self {
            SourceKind::LocalPdf => 0.96,
            SourceKind::OfficialDocs => 0.95,
            SourceKind::PrimarySpec => 0.92,
            SourceKind::ReleaseNotes => 0.90,
            SourceKind::MaintainerBlog => 0.78,
            SourceKind::WebPage => 0.65,
            SourceKind::Forum => 0.50,
            SourceKind::SeoBlog => 0.25,
            SourceKind::Unknown => 0.42,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceKind {
    Section,
    Table,
    Chart,
    Equation,
    PdfPage,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableData {
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinkAsset {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetKind {
    Svg,
    Png,
    Gif,
    Video,
    MdGraph,
    Graphic,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmbeddedAsset {
    pub kind: AssetKind,
    pub caption: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_file: Option<String>,
    /// Optional normalized [x0, y0, x1, y1] (0.0..1.0) sub-crop inside the clip PNG
    #[serde(skip_serializing_if = "Option::is_none")]
    pub crop_bbox: Option<[f32; 4]>,
}

/// Ordered, uniform document blocks preserving 95% exact wording & exact placement.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    Math {
        latex: String,
    },
    Table {
        #[serde(default)]
        caption: String,
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Bullets {
        items: Vec<String>,
    },
    Asset {
        kind: AssetKind,
        caption: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        local_file: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        crop_bbox: Option<[f32; 4]>,
    },
    Link {
        label: String,
        url: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Slice {
    pub slice_id: String,
    pub kind: SliceKind,
    pub heading: String,
    pub preview: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<TableData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default)]
    pub links: Vec<LinkAsset>,
    #[serde(default)]
    pub assets: Vec<EmbeddedAsset>,
    pub proof_hash: String,
    pub tokens: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Warning {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<String>,
}

// ---------- Hack the Flame 2.0 Live Benchmark API ----------

#[derive(Debug, Deserialize)]
pub struct FindRequest {
    pub query: String,
    #[serde(default = "default_role")]
    pub role: String,
    #[serde(default = "default_freshness")]
    pub freshness: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub include_web: bool,
}

fn default_role() -> String {
    "student".to_string()
}

fn default_freshness() -> String {
    "recent".to_string()
}

fn default_limit() -> usize {
    6
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FindHit {
    pub url: String,
    pub title: String,
    pub date: Option<String>,
    pub age_days: Option<i64>,
    pub source_kind: SourceKind,
    pub version: Option<String>,
    pub trust_score: f64,
    pub relevance_score: f64,
    pub final_score: f64,
    pub warnings: Vec<Warning>,
    pub why: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct FindResponse {
    pub query: String,
    pub role: String,
    pub freshness: String,
    pub total_candidates: usize,
    pub results: Vec<FindHit>,
    pub latency_ms: u128,
}

#[derive(Debug, Deserialize)]
pub struct InspectRequest {
    pub url: String,
    #[serde(default)]
    pub query: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceSummary {
    pub slice_id: String,
    pub kind: SliceKind,
    pub heading: String,
    pub preview: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
    pub tokens: usize,
    pub relevance_score: f64,
    pub proof_hash: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct InspectResponse {
    pub url: String,
    pub title: String,
    pub date: Option<String>,
    pub age_days: Option<i64>,
    pub source_kind: SourceKind,
    pub version: Option<String>,
    pub trust_score: f64,
    pub content_hash: String,
    pub changed_since_last_inspect: bool,
    pub warnings: Vec<Warning>,
    pub full_page_tokens: usize,
    pub outline: Vec<SliceSummary>,
    pub latency_ms: u128,
}

#[derive(Debug, Deserialize)]
pub struct OpenRequest {
    pub url: String,
    pub slice_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct OpenResponse {
    pub url: String,
    pub slice_id: String,
    pub kind: SliceKind,
    pub heading: String,
    pub content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<TableData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub page: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    #[serde(default)]
    pub links: Vec<LinkAsset>,
    #[serde(default)]
    pub assets: Vec<EmbeddedAsset>,
    pub backing_quote: String,
    pub proof_hash: String,
    pub tokens_returned: usize,
    pub full_page_tokens: usize,
    pub token_savings_pct: f64,
    pub warnings: Vec<Warning>,
    pub latency_ms: u128,
}

#[derive(Debug, Deserialize)]
pub struct VerifyClaimRequest {
    pub claim: String,
    pub url: String,
    pub slice_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct VerifyClaimResponse {
    pub supported: bool,
    pub confidence: f64,
    pub verdict: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backing_sentence: Option<String>,
    pub proof_hash: String,
    pub url: String,
    pub slice_id: String,
}

// ---------- Shoelace Session, Agenda & Clipper API ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipMode {
    Lasso,
    Box,
    Text,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepairAudit {
    pub repaired: bool,
    pub reason: String,
    pub source_url: Option<String>,
    pub slice_id: Option<String>,
    pub proof_hash: Option<String>,
    pub tokens_saved_pct: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipItem {
    pub id: String,
    pub created_at: String,
    pub mode: ClipMode,
    pub window_title: String,
    pub agenda_slot_index: Option<usize>,
    pub agenda_slot_title: String,
    pub auto_reordered: bool,
    pub heading: String,
    pub locked_content: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latex_math: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table: Option<TableData>,
    #[serde(default)]
    pub blocks: Vec<ContentBlock>,
    #[serde(default)]
    pub links: Vec<LinkAsset>,
    #[serde(default)]
    pub assets: Vec<EmbeddedAsset>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_path: Option<String>,
    #[serde(default)]
    pub include_image: bool,
    #[serde(default)]
    pub needs_refinement: bool,
    #[serde(default)]
    pub ocr_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_url: Option<String>,
    pub source_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_slice_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_page: Option<usize>,
    pub backing_quote: String,
    pub proof_hash: String,
    pub repair: RepairAudit,
    pub tokens_returned: usize,
    pub full_page_tokens: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgendaSlot {
    pub index: usize,
    pub title: String,
    pub clips: Vec<ClipItem>,
    pub bridge_intro: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DocumentStyle {
    #[default]
    StudyNotes,
    Arxiv,
    Report,
    CompactSheet,
}

impl DocumentStyle {
    pub fn label(&self) -> &'static str {
        match self {
            DocumentStyle::StudyNotes => "Study Notes",
            DocumentStyle::Arxiv => "arXiv Research Paper",
            DocumentStyle::Report => "Technical Report",
            DocumentStyle::CompactSheet => "Compact Formula Sheet",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ShoelaceSession {
    pub id: String,
    pub title: String,
    pub goal: String,
    #[serde(default)]
    pub raw_prompt: String,
    #[serde(default)]
    pub style: DocumentStyle,
    pub trigger_command: String,
    #[serde(default = "default_one")]
    pub document_limit: usize,
    #[serde(default = "default_one")]
    pub pdf_limit: usize,
    #[serde(default = "default_true")]
    pub strict_grounded_only: bool,
    pub created_at: String,
    pub updated_at: String,
    pub agenda: Vec<AgendaSlot>,
    pub unsorted_inbox: Vec<ClipItem>,
    pub total_tokens_returned: usize,
    pub total_full_page_tokens: usize,
    pub pdf_ready: bool,
    pub pdf_path: String,
    pub typst_source: String,
    pub last_compile_ms: u128,
    pub last_compile_error: Option<String>,
    pub rendered_pages: Vec<String>,
    #[serde(default)]
    pub can_undo: bool,
    #[serde(default)]
    pub can_redo: bool,
}

fn default_one() -> usize {
    1
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct StartFromPromptRequest {
    pub prompt: String,
    #[serde(default)]
    pub source_dir: Option<String>,
    #[serde(default)]
    pub launch_overlay: bool,
    #[serde(default)]
    pub open_live_window: bool,
}

#[derive(Debug, Deserialize)]
pub struct StartSessionRequest {
    pub title: String,
    #[serde(default = "default_goal")]
    pub goal: String,
    #[serde(default)]
    pub raw_prompt: String,
    #[serde(default)]
    pub style: DocumentStyle,
    pub agenda: Vec<String>,
    #[serde(default)]
    pub source_dir: Option<String>,
    #[serde(default)]
    pub launch_overlay: bool,
    #[serde(default)]
    pub open_live_window: bool,
}

#[derive(Debug, Deserialize)]
pub struct SetStyleRequest {
    pub style: DocumentStyle,
}

fn default_goal() -> String {
    "Build a concise, exam-ready study guide preserving all formulas, definitions, tables, and figures without over-summarizing.".to_string()
}

#[derive(Debug, Deserialize)]
pub struct AddClipRequest {
    #[serde(default = "default_clip_mode")]
    pub mode: ClipMode,
    #[serde(default = "default_window_title")]
    pub window_title: String,
    #[serde(default)]
    pub source_url: Option<String>,
    #[serde(default)]
    pub raw_text: Option<String>,
    #[serde(default)]
    pub latex_math: Option<String>,
    #[serde(default)]
    pub heading: Option<String>,
    #[serde(default)]
    pub image_base64: Option<String>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub agenda_slot: Option<String>,
    #[serde(default)]
    pub cropped_hint: bool,
    #[serde(default)]
    pub page_hint: Option<usize>,
    #[serde(default)]
    pub include_image: Option<bool>,
}

#[derive(Debug, Deserialize)]
pub struct RefineClipRequest {
    #[serde(default)]
    pub heading: Option<String>,
    #[serde(default)]
    pub locked_content: Option<String>,
    #[serde(default)]
    pub latex_math: Option<String>,
    #[serde(default)]
    pub table: Option<TableData>,
    #[serde(default)]
    pub blocks: Option<Vec<ContentBlock>>,
    #[serde(default)]
    pub links: Option<Vec<LinkAsset>>,
    #[serde(default)]
    pub assets: Option<Vec<EmbeddedAsset>>,
    #[serde(default)]
    pub include_image: Option<bool>,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub agenda_slot_index: Option<Option<usize>>,
    #[serde(default)]
    pub repair_note: Option<String>,
}

fn default_clip_mode() -> ClipMode {
    ClipMode::Lasso
}

fn default_window_title() -> String {
    "Desktop Window".to_string()
}

#[derive(Debug, Deserialize)]
pub struct MoveClipRequest {
    pub clip_id: String,
    pub target_slot_index: Option<usize>,
}

#[derive(Debug, Serialize)]
pub struct ErrorResponse {
    pub error: String,
}
