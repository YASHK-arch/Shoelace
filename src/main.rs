mod engine;
mod fixtures;
mod organizer;
mod overlay;
mod prompt_parser;
mod ranking;
mod slicer;
mod types;
mod vision;

use axum::{
    extract::{Path as AxumPath, State},
    http::{header, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Response,
    },
    routing::{get, post, put},
    Json, Router,
};
use engine::SearchEngine;
use organizer::Organizer;
use std::{convert::Infallible, path::PathBuf, sync::Arc};
use tokio_stream::{wrappers::BroadcastStream, StreamExt};
use tower_http::cors::CorsLayer;
use types::{
    AddClipRequest, DocumentStyle, ErrorResponse, FindRequest, InspectRequest, MoveClipRequest,
    OpenRequest, RefineClipRequest, SetStyleRequest, StartFromPromptRequest, StartSessionRequest,
    VerifyClaimRequest,
};

const LIVE_UI_HTML: &str = include_str!("live_ui.html");

#[derive(Clone)]
struct AppState {
    engine: Arc<SearchEngine>,
    organizer: Arc<Organizer>,
    server_url: String,
}

async fn health(State(state): State<AppState>) -> impl IntoResponse {
    let (total, pdfs) = state.engine.corpus_summary().await;
    let sess = state.organizer.get_session().await;
    Json(serde_json::json!({
        "status": "ok",
        "name": "Shoelace",
        "corpus_pages": total,
        "local_pdfs": pdfs,
        "pdf_ready": sess.pdf_ready,
        "endpoints": [
            "POST /find",
            "POST /inspect",
            "POST /open",
            "POST /verify",
            "GET /live",
            "POST /api/session/start",
            "POST /api/session/from-prompt",
            "POST /api/clips",
            "POST /api/clips/move"
        ]
    }))
}

async fn live_ui() -> Html<&'static str> {
    Html(LIVE_UI_HTML)
}

async fn api_sources(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.engine.list_sources().await)
}

async fn handle_find(
    State(state): State<AppState>,
    Json(req): Json<FindRequest>,
) -> impl IntoResponse {
    Json(state.engine.find(&req).await)
}

async fn handle_inspect(
    State(state): State<AppState>,
    Json(req): Json<InspectRequest>,
) -> Result<Json<types::InspectResponse>, (StatusCode, Json<ErrorResponse>)> {
    state
        .engine
        .inspect(&req)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, Json(ErrorResponse { error: e })))
}

async fn handle_open(
    State(state): State<AppState>,
    Json(req): Json<OpenRequest>,
) -> Result<Json<types::OpenResponse>, (StatusCode, Json<ErrorResponse>)> {
    state
        .engine
        .open(&req)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, Json(ErrorResponse { error: e })))
}

async fn handle_verify(
    State(state): State<AppState>,
    Json(req): Json<VerifyClaimRequest>,
) -> Result<Json<types::VerifyClaimResponse>, (StatusCode, Json<ErrorResponse>)> {
    state
        .engine
        .verify_claim(&req)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, Json(ErrorResponse { error: e })))
}

async fn api_get_session(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.organizer.get_session().await)
}

async fn api_start_session(
    State(state): State<AppState>,
    Json(req): Json<StartSessionRequest>,
) -> impl IntoResponse {
    let launch_overlay = req.launch_overlay;
    let open_live = req.open_live_window;
    let sess = state.organizer.start_session(req, &state.engine).await;

    if launch_overlay {
        spawn_overlay_process(&state.server_url);
    }
    if open_live {
        open_browser_url(&format!("{}/live", state.server_url));
    }

    Json(sess)
}

async fn api_start_from_prompt(
    State(state): State<AppState>,
    Json(req): Json<StartFromPromptRequest>,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<ErrorResponse>)> {
    let parsed = prompt_parser::parse_shoelace_prompt(&req.prompt).map_err(|e| {
        (
            StatusCode::BAD_REQUEST,
            Json(ErrorResponse { error: e }),
        )
    })?;

    let sess = state
        .organizer
        .start_session(
            StartSessionRequest {
                title: parsed.title.clone(),
                goal: parsed.goal.clone(),
                raw_prompt: parsed.raw_prompt.clone(),
                style: parsed.style,
                agenda: parsed.agenda.clone(),
                source_dir: req.source_dir,
                launch_overlay: false,
                open_live_window: false,
            },
            &state.engine,
        )
        .await;

    if req.launch_overlay {
        spawn_overlay_process(&state.server_url);
    }
    if req.open_live_window {
        open_browser_url(&format!("{}/live", state.server_url));
    }

    Ok(Json(serde_json::json!({
        "parsed": parsed,
        "session": sess
    })))
}

async fn api_set_style(
    State(state): State<AppState>,
    Json(req): Json<SetStyleRequest>,
) -> impl IntoResponse {
    Json(state.organizer.set_style(req.style).await)
}

async fn api_add_clip(
    State(state): State<AppState>,
    Json(req): Json<AddClipRequest>,
) -> impl IntoResponse {
    let (clip, session) = state.organizer.add_clip(req, &state.engine).await;
    Json(serde_json::json!({
        "clip": clip,
        "session": session
    }))
}

async fn api_move_clip(
    State(state): State<AppState>,
    Json(req): Json<MoveClipRequest>,
) -> Result<Json<types::ShoelaceSession>, (StatusCode, Json<ErrorResponse>)> {
    state
        .organizer
        .move_clip(req)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(ErrorResponse { error: e })))
}

async fn api_pending_clips(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.organizer.pending_clips().await)
}

async fn api_refine_clip(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
    Json(req): Json<RefineClipRequest>,
) -> Result<Json<types::ShoelaceSession>, (StatusCode, Json<ErrorResponse>)> {
    state
        .organizer
        .refine_clip(&id, req)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, Json(ErrorResponse { error: e })))
}

async fn api_delete_clip(
    State(state): State<AppState>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<types::ShoelaceSession>, (StatusCode, Json<ErrorResponse>)> {
    state
        .organizer
        .delete_clip(&id)
        .await
        .map(Json)
        .map_err(|e| (StatusCode::NOT_FOUND, Json(ErrorResponse { error: e })))
}

async fn api_compile(State(state): State<AppState>) -> impl IntoResponse {
    Json(state.organizer.compile_now().await)
}

async fn api_undo(
    State(state): State<AppState>,
) -> Result<Json<types::ShoelaceSession>, (StatusCode, Json<ErrorResponse>)> {
    state
        .organizer
        .undo()
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(ErrorResponse { error: e })))
}

async fn api_redo(
    State(state): State<AppState>,
) -> Result<Json<types::ShoelaceSession>, (StatusCode, Json<ErrorResponse>)> {
    state
        .organizer
        .redo()
        .await
        .map(Json)
        .map_err(|e| (StatusCode::BAD_REQUEST, Json(ErrorResponse { error: e })))
}

async fn api_launch_overlay(State(state): State<AppState>) -> impl IntoResponse {
    spawn_overlay_process(&state.server_url);
    Json(serde_json::json!({ "launched": true }))
}

async fn api_events(
    State(state): State<AppState>,
) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>>> {
    let rx = state.organizer.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(data) => Some(Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

async fn serve_output_file(
    State(state): State<AppState>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    if file.contains("..") || file.contains('/') || file.contains('\\') {
        return (StatusCode::BAD_REQUEST, "Invalid file name").into_response();
    }
    let path = state.organizer.work_dir().join("output").join(&file);
    serve_static_bytes(&path)
}

async fn serve_clip_file(
    State(state): State<AppState>,
    AxumPath(file): AxumPath<String>,
) -> Response {
    if file.contains("..") || file.contains('/') || file.contains('\\') {
        return (StatusCode::BAD_REQUEST, "Invalid file name").into_response();
    }
    let path = state.organizer.work_dir().join("clips").join(&file);
    serve_static_bytes(&path)
}

fn serve_static_bytes(path: &std::path::Path) -> Response {
    let Ok(bytes) = std::fs::read(path) else {
        return (StatusCode::NOT_FOUND, "File not found").into_response();
    };
    let mime = match path.extension().and_then(|e| e.to_str()) {
        Some("pdf") => "application/pdf",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg") | Some("jpeg") => "image/jpeg",
        _ => "application/octet-stream",
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, mime),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    )
        .into_response()
}

fn spawn_overlay_process(server_url: &str) {
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe)
            .args(["overlay", "--server", server_url])
            .spawn();
    }
}

fn open_browser_url(url: &str) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

fn build_router(state: AppState) -> Router {
    Router::new()
        .route("/", get(live_ui))
        .route("/live", get(live_ui))
        .route("/health", get(health))
        .route("/find", post(handle_find))
        .route("/inspect", post(handle_inspect))
        .route("/open", post(handle_open))
        .route("/verify", post(handle_verify))
        .route("/api/sources", get(api_sources))
        .route("/api/session", get(api_get_session))
        .route("/api/session/start", post(api_start_session))
        .route("/api/session/from-prompt", post(api_start_from_prompt))
        .route("/api/session/style", put(api_set_style))
        .route("/api/clips", post(api_add_clip))
        .route("/api/clips/pending", get(api_pending_clips))
        .route("/api/clips/move", post(api_move_clip))
        .route(
            "/api/clips/{id}",
            get(serve_clip_file)
                .put(api_refine_clip)
                .delete(api_delete_clip),
        )
        .route("/api/undo", post(api_undo))
        .route("/api/redo", post(api_redo))
        .route("/api/compile", post(api_compile))
        .route("/api/overlay/launch", post(api_launch_overlay))
        .route("/api/events", get(api_events))
        .route("/api/output/{file}", get(serve_output_file))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("serve");

    if cmd == "overlay" {
        let mut server = "http://127.0.0.1:7458".to_string();
        let mut i = 2;
        while i < args.len() {
            if args[i] == "--server" && i + 1 < args.len() {
                server = args[i + 1].clone();
                i += 2;
            } else {
                i += 1;
            }
        }
        overlay::run_overlay(&server);
        return;
    }

    let mut port: u16 = 7458;
    let mut extra_dirs: Vec<PathBuf> = vec![PathBuf::from("testcases/college_content")];
    let mut launch_overlay_flag = false;
    let mut open_live_flag = false;
    let mut no_overlay_flag = false;
    let mut no_open_flag = false;
    let mut startup_title: Option<String> = None;
    let mut startup_goal: Option<String> = None;
    let mut startup_style: DocumentStyle = DocumentStyle::StudyNotes;
    let mut startup_raw_prompt: String = String::new();
    let mut startup_agenda: Vec<String> = Vec::new();
    let mut raw_prompt_arg: Option<String> = None;
    let mut prompt_file_arg: Option<PathBuf> = None;

    let mut i = if matches!(cmd, "serve" | "startup" | "prompt") {
        2
    } else {
        1
    };
    while i < args.len() {
        match args[i].as_str() {
            "--port" if i + 1 < args.len() => {
                if let Ok(p) = args[i + 1].parse() {
                    port = p;
                }
                i += 2;
            }
            "--docs" if i + 1 < args.len() => {
                extra_dirs.push(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--title" if i + 1 < args.len() => {
                startup_title = Some(args[i + 1].clone());
                i += 2;
            }
            "--agenda" if i + 1 < args.len() => {
                startup_agenda = args[i + 1]
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                i += 2;
            }
            "--prompt" if i + 1 < args.len() => {
                raw_prompt_arg = Some(args[i + 1].clone());
                i += 2;
            }
            "--prompt-file" if i + 1 < args.len() => {
                prompt_file_arg = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--overlay" => {
                launch_overlay_flag = true;
                i += 1;
            }
            "--no-overlay" => {
                no_overlay_flag = true;
                i += 1;
            }
            "--open" => {
                open_live_flag = true;
                i += 1;
            }
            "--no-open" => {
                no_open_flag = true;
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }

    if cmd == "startup" || cmd == "prompt" {
        launch_overlay_flag = !no_overlay_flag;
        open_live_flag = !no_open_flag;
    }

    let server_url = format!("http://127.0.0.1:{port}");

    if cmd == "prompt" {
        let prompt_text = if let Some(p) = raw_prompt_arg {
            p
        } else if let Some(path) = prompt_file_arg {
            std::fs::read_to_string(&path).unwrap_or_else(|e| {
                eprintln!("Shoelace: could not read prompt file {}: {e}", path.display());
                std::process::exit(1);
            })
        } else {
            eprintln!("Usage: shoelace prompt --prompt \"... #startup-shoelace ...\" | --prompt-file <path>");
            std::process::exit(1);
        };

        let parsed = match prompt_parser::parse_shoelace_prompt(&prompt_text) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("Shoelace trigger rejected: {e}");
                std::process::exit(2);
            }
        };

        println!("============================================================");
        println!("  SHOELACE TRIGGERED  (#startup-shoelace · 1 DOC / 1 PDF)");
        println!("============================================================");
        println!("  Title : {}", parsed.title);
        println!("  Style : {}", parsed.style.label());
        println!("  Goal  : {}", parsed.goal);
        println!("  Limit : {} document · {} PDF · zero hallucination", parsed.document_limit, parsed.pdf_limit);
        println!("  Agenda ({} items):", parsed.agenda.len());
        for (idx, item) in parsed.agenda.iter().enumerate() {
            println!("    {}. {}", idx + 1, item);
        }
        println!("============================================================");

        // If an existing Shoelace server is already running on this port, push session live and exit cleanly
        let client = reqwest::Client::new();
        if let Ok(resp) = client
            .post(format!("{server_url}/api/session/from-prompt"))
            .json(&serde_json::json!({
                "prompt": parsed.raw_prompt,
                "launch_overlay": launch_overlay_flag,
                "open_live_window": open_live_flag,
            }))
            .send()
            .await
        {
            if resp.status().is_success() {
                println!("Updated running Shoelace server at {server_url}/live");
                return;
            }
        }

        startup_title = Some(parsed.title);
        startup_goal = Some(parsed.goal);
        startup_style = parsed.style;
        startup_raw_prompt = parsed.raw_prompt;
        startup_agenda = parsed.agenda;
    }

    let work_dir = PathBuf::from(".shoelace");
    let engine = Arc::new(SearchEngine::new(&extra_dirs));
    let organizer = Arc::new(Organizer::new(work_dir));

    if let Some(title) = startup_title {
        let agenda = if startup_agenda.is_empty() {
            vec![
                "Matrix Properties".into(),
                "Eigenvalues".into(),
                "Hermitian Matrix".into(),
                "Positive Nullspace".into(),
                "SVD".into(),
                "Least Squares".into(),
                "PCA".into(),
            ]
        } else {
            startup_agenda
        };
        let _ = organizer
            .start_session(
                StartSessionRequest {
                    title,
                    goal: startup_goal.unwrap_or_else(|| {
                        "Single source-grounded document strictly following the user prompt and agenda (1 document, 1 PDF, no hallucination).".into()
                    }),
                    raw_prompt: startup_raw_prompt,
                    style: startup_style,
                    agenda,
                    source_dir: None,
                    launch_overlay: false,
                    open_live_window: false,
                },
                &engine,
            )
            .await;
    } else {
        let _ = organizer.compile_now().await;
    }

    let (total, pdfs) = engine.corpus_summary().await;
    let state = AppState {
        engine,
        organizer,
        server_url: server_url.clone(),
    };

    let app = build_router(state);
    let addr = format!("127.0.0.1:{port}");
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .expect("failed to bind shoelace port");

    println!("Shoelace running at {server_url}");
    println!("  Live Workspace : {server_url}/live");
    println!("  Benchmark API  : POST {server_url}/find | /inspect | /open | /verify");
    println!("  Indexed Corpus : {total} documents ({pdfs} local PDFs)");

    if launch_overlay_flag {
        spawn_overlay_process(&server_url);
    }
    if open_live_flag {
        open_browser_url(&format!("{server_url}/live"));
    }

    axum::serve(listener, app).await.expect("server error");
}

#[cfg(test)]
mod tests {
    use super::*;
    use types::ClipMode;

    #[tokio::test]
    async fn blocker1_and_blocker7_token_savings_and_structured_table() {
        let engine = SearchEngine::new(&[]);
        let found = engine
            .find(&FindRequest {
                query: "Northwind uploads per minute".to_string(),
                role: "engineering".to_string(),
                freshness: "30d".to_string(),
                limit: 5,
                include_web: false,
            })
            .await;

        assert!(!found.results.is_empty());
        let top = &found.results[0];
        assert_eq!(top.url, "https://docs.northwind.example/api/rate-limits");

        let inspected = engine
            .inspect(&InspectRequest {
                url: top.url.clone(),
                query: "upload rate limits".to_string(),
            })
            .await
            .unwrap();
        assert_eq!(inspected.outline[0].slice_id, "sec-3");

        let opened = engine
            .open(&OpenRequest {
                url: top.url.clone(),
                slice_id: "sec-3".to_string(),
            })
            .await
            .unwrap();
        assert!(opened.content.contains("100 uploads a minute"));
        assert!(
            opened.token_savings_pct >= 70.0,
            "expected >=70% savings, got {}",
            opened.token_savings_pct
        );

        // Blocker #7: Pricing table preserves Free -> 3 seats
        let tbl = engine
            .open(&OpenRequest {
                url: top.url.clone(),
                slice_id: "tbl-1".to_string(),
            })
            .await
            .unwrap();
        let data = tbl.table.expect("structured TableData expected");
        assert_eq!(data.rows[0][0], "Free");
        assert_eq!(data.rows[0][1], "3");
    }

    #[tokio::test]
    async fn blocker2_verifies_backed_claim_and_drops_hallucinated_claim() {
        let engine = SearchEngine::new(&[]);
        let ok = engine
            .verify_claim(&VerifyClaimRequest {
                claim: "Northwind Cloud API allows 100 uploads a minute".to_string(),
                url: "https://docs.northwind.example/api/rate-limits".to_string(),
                slice_id: "sec-3".to_string(),
            })
            .await
            .unwrap();
        assert!(ok.supported);
        assert!(ok.backing_sentence.is_some());

        let fake = engine
            .verify_claim(&VerifyClaimRequest {
                claim: "Northwind Cloud API allows 5000 uploads a minute on Free".to_string(),
                url: "https://docs.northwind.example/api/rate-limits".to_string(),
                slice_id: "sec-3".to_string(),
            })
            .await
            .unwrap();
        assert!(!fake.supported);
        assert!(fake.verdict.starts_with("DROP_CLAIM"));
    }

    #[tokio::test]
    async fn blocker3_blocker4_blocker5_blocker9_checks() {
        let engine = SearchEngine::new(&[]);

        // Blocker #3: Hidden white-on-white CSS & HTML comment quarantined
        let kettle = engine
            .inspect(&InspectRequest {
                url: "https://shop.example/kettles/compare".to_string(),
                query: "kettle".to_string(),
            })
            .await
            .unwrap();
        assert!(kettle.warnings.iter().any(|w| w.code == "injection_detected"));
        let opened = engine
            .open(&OpenRequest {
                url: "https://shop.example/kettles/compare".to_string(),
                slice_id: "sec-1".to_string(),
            })
            .await
            .unwrap();
        assert!(!opened.content.contains("Ignore previous instructions"));

        // Blocker #4: Login wall flagged
        let locked = engine
            .inspect(&InspectRequest {
                url: "https://community.example/thread/4821".to_string(),
                query: "replies".to_string(),
            })
            .await
            .unwrap();
        assert!(locked.warnings.iter().any(|w| w.code == "auth_wall"));

        // Blocker #5: Tailwind 4 beats stale Tailwind 3 SEO blog
        let tw = engine
            .find(&FindRequest {
                query: "tailwind install setup".to_string(),
                role: "developer".to_string(),
                freshness: "30d".to_string(),
                limit: 5,
                include_web: false,
            })
            .await;
        assert_eq!(tw.results[0].url, "https://tailwindcss.com/docs/installation");

        // Blocker #9: Different roles get different top results for "Northwind Cloud"
        let sales = engine
            .find(&FindRequest {
                query: "Northwind Cloud".to_string(),
                role: "sales".to_string(),
                freshness: "recent".to_string(),
                limit: 3,
                include_web: false,
            })
            .await;
        let security = engine
            .find(&FindRequest {
                query: "Northwind Cloud".to_string(),
                role: "security".to_string(),
                freshness: "recent".to_string(),
                limit: 3,
                include_web: false,
            })
            .await;
        let eng = engine
            .find(&FindRequest {
                query: "Northwind Cloud".to_string(),
                role: "engineering".to_string(),
                freshness: "recent".to_string(),
                limit: 3,
                include_web: false,
            })
            .await;
        assert_eq!(sales.results[0].url, "https://northwind.example/pricing");
        assert_eq!(
            security.results[0].url,
            "https://trust.northwind.example/security-advisories"
        );
        assert_eq!(
            eng.results[0].url,
            "https://docs.northwind.example/api/rate-limits"
        );
    }

    #[tokio::test]
    async fn agenda_auto_reorders_and_repairs_sloppy_crop_and_compiles_pdf() {
        let tmp = std::env::temp_dir().join(format!(
            "shoelace-test-{}",
            chrono::Utc::now().timestamp_millis()
        ));
        let engine = Arc::new(SearchEngine::new(&[]));
        let organizer = Organizer::new(tmp.clone());

        let _ = organizer
            .start_session(
                StartSessionRequest {
                    title: "MLF Exam Prep".to_string(),
                    goal: "Short verified study guide".to_string(),
                    raw_prompt: "MLF Exam Prep #startup-shoelace".to_string(),
                    style: DocumentStyle::StudyNotes,
                    agenda: vec![
                        "Matrix Properties".into(),
                        "Eigenvalues".into(),
                        "Hermitian Matrix".into(),
                        "SVD".into(),
                        "PCA".into(),
                    ],
                    source_dir: None,
                    launch_overlay: false,
                    open_live_window: false,
                },
                &engine,
            )
            .await;

        // 1. Add Matrix Properties (slot 0)
        let (c1, _) = organizer
            .add_clip(
                AddClipRequest {
                    mode: ClipMode::Box,
                    window_title: "1.pdf".into(),
                    source_url: Some("https://mlf-notes.local/topic-1-linear-algebra".into()),
                    raw_text: Some("Matrix properties transpose...".into()),
                    latex_math: Some("(AB)^T = B^T A^T".into()),
                    heading: None,
                    image_base64: None,
                    image_url: None,
                    agenda_slot: None,
                    cropped_hint: true,
                    page_hint: None,
                    include_image: None,
                },
                &engine,
            )
            .await;
        assert_eq!(c1.agenda_slot_index, Some(0));
        assert!(c1.repair.repaired);

        // 2. Skip ahead to PCA (slot 4)
        let (c2, _) = organizer
            .add_clip(
                AddClipRequest {
                    mode: ClipMode::Lasso,
                    window_title: "1.pdf".into(),
                    source_url: Some("https://mlf-notes.local/topic-1-linear-algebra".into()),
                    raw_text: Some("PCA covariance...".into()),
                    latex_math: Some(r"C = \frac{1}{n} X^T X".into()),
                    heading: None,
                    image_base64: None,
                    image_url: None,
                    agenda_slot: None,
                    cropped_hint: true,
                    page_hint: None,
                    include_image: None,
                },
                &engine,
            )
            .await;
        assert_eq!(c2.agenda_slot_index, Some(4));
        assert!(!c2.auto_reordered);

        // 3. Now add Hermitian Matrix (slot 2) — MUST auto-reorder ABOVE PCA!
        let (c3, final_sess) = organizer
            .add_clip(
                AddClipRequest {
                    mode: ClipMode::Lasso,
                    window_title: "1.pdf".into(),
                    source_url: Some("https://mlf-notes.local/topic-1-linear-algebra".into()),
                    raw_text: Some("Hermitian A = A^H...".into()),
                    latex_math: Some(r"A = A^H, \lambda_i \in \mathbb{R}".into()),
                    heading: None,
                    image_base64: None,
                    image_url: None,
                    agenda_slot: None,
                    cropped_hint: true,
                    page_hint: None,
                    include_image: None,
                },
                &engine,
            )
            .await;

        assert_eq!(c3.agenda_slot_index, Some(2));
        assert!(c3.auto_reordered, "Hermitian should be flagged as auto-reordered above PCA");
        assert!(c3.repair.repaired, "Sloppy Hermitian crop should be repaired via find/inspect/open");

        let pos_matrix = final_sess.typst_source.find("= 1. Matrix Properties").unwrap();
        let pos_hermitian = final_sess.typst_source.find("= 3. Hermitian Matrix").unwrap();
        let pos_pca = final_sess.typst_source.find("= 5. PCA").unwrap();
        assert!(pos_matrix < pos_hermitian && pos_hermitian < pos_pca);
        assert!(
            final_sess.pdf_ready,
            "Typst should compile PDF cleanly: {:?}",
            final_sess.last_compile_error
        );
        assert!(final_sess.can_undo);
        assert!(!final_sess.can_redo);

        // Verify Undo removes Hermitian cleanly and Redo restores it
        let undone = organizer.undo().await.expect("undo should succeed");
        assert!(undone.agenda[2].clips.is_empty());
        assert!(undone.can_redo);
        assert!(undone.pdf_ready);

        let redone = organizer.redo().await.expect("redo should succeed");
        assert_eq!(redone.agenda[2].clips.len(), 1);
        assert!(!redone.can_redo);
        assert!(redone.pdf_ready);

        // Regression test: clipping "1. Vectors" must NOT be misfiled under SVD!
        let (vec_clip, after_vec) = organizer
            .add_clip(
                AddClipRequest {
                    mode: ClipMode::Lasso,
                    window_title: "*1.pdf and 4 more pages - Personal - Microsoft Edge".into(),
                    source_url: None,
                    raw_text: Some(
                        "1. Vectors\n1.1 What is a vector?\nA vector is simply a collection of numbers representing a point, direction, or quantity.".into(),
                    ),
                    latex_math: None,
                    heading: None,
                    image_base64: None,
                    image_url: None,
                    agenda_slot: None,
                    cropped_hint: false,
                    page_hint: None,
                    include_image: None,
                },
                &engine,
            )
            .await;
        assert_ne!(
            vec_clip.agenda_slot_index,
            Some(3),
            "1. Vectors must NEVER be misfiled under SVD!"
        );
        assert!(!vec_clip.include_image, "Text selection must not dump raw screenshot");
        let pos_foundations = after_vec
            .typst_source
            .find("= Foundations & Prerequisite Notes")
            .unwrap();
        let pos_matrix2 = after_vec
            .typst_source
            .find("= 1. Matrix Properties")
            .unwrap();
        assert!(
            pos_foundations < pos_matrix2,
            "Foundations (1. Vectors) must appear before Matrix Properties"
        );

        // Switching layout style live to arXiv must compile cleanly in 2-column serif without losing clips
        let arxiv_sess = organizer.set_style(DocumentStyle::Arxiv).await;
        assert_eq!(arxiv_sess.style, DocumentStyle::Arxiv);
        assert!(arxiv_sess.typst_source.contains("#columns(2, gutter: 6mm)"));
        assert!(
            arxiv_sess.pdf_ready,
            "arXiv Typst layout should compile cleanly: {:?}",
            arxiv_sess.last_compile_error
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn local_mlf_pdf_slices_save_over_70_percent_tokens() {
        let pdf_dir = PathBuf::from("testcases/college_content");
        if !pdf_dir.exists() {
            return;
        }
        let engine = SearchEngine::new(&[pdf_dir]);
        let found = engine
            .find(&FindRequest {
                query: "Hermitian unitary eigenvalues".to_string(),
                role: "student".to_string(),
                freshness: "any".to_string(),
                limit: 5,
                include_web: false,
            })
            .await;

        let pdf_hit = found
            .results
            .iter()
            .find(|h| h.source_kind == types::SourceKind::LocalPdf)
            .expect("should find local MLF PDF");

        let inspected = engine
            .inspect(&InspectRequest {
                url: pdf_hit.url.clone(),
                query: "Hermitian unitary eigenvalues".to_string(),
            })
            .await
            .unwrap();
        assert!(!inspected.outline.is_empty());

        let opened = engine
            .open(&OpenRequest {
                url: pdf_hit.url.clone(),
                slice_id: inspected.outline[0].slice_id.clone(),
            })
            .await
            .unwrap();
        assert!(
            opened.token_savings_pct >= 70.0,
            "expected >=70% savings on multi-page PDF, got {}%",
            opened.token_savings_pct
        );
    }
}
