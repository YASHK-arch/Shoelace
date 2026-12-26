# Shoelace

**Desktop Visual Clipper → Agent Search Repair (`find / inspect / open`) → Agenda-Ordered Live Typst PDF**


> **Demo video:** [`shoelace_demo.mp4`](./shoelace_demo.mp4)

---

## Why Shoelace Exists

When studying from massive PDFs (e.g., 9 Machine Learning Foundations PDFs totaling 300+ pages) or assembling technical reports:

- Feeding a whole 48-page PDF to an LLM burns tens of thousands of tokens (**Blocker #1#1**) and causes over-summarization or dropped equations.
- Turning PDFs/pages into plain text flattens pricing tables, matrices, and charts (**Blocker #7#7**).
- LLMs often cite or "fill in" claims the source never actually says (**Blocker #2#2**).
- Manual copy-paste/screenshots break math formatting and quickly turn into an unorganized clipboard dump.

**Shoelace** puts the human in charge of *selection* and puts a fast Rust agent engine in charge of *search-backed crop repair, verification, agenda-locked ordering, and live PDF typesetting*:

1. **Trigger `#startup-shoelace` + your Agenda** (e.g., *Matrix Properties → Eigenvalues → Hermitian Matrix → Positive Nullspace → SVD → Least Squares → PCA*).
2. **Native Windows Desktop Overlay (`shoelace.exe overlay`)** floats in the top-right corner of your desktop across **every Windows app** (PDF readers, browsers, slides, VS Code) with **Lasso**, **Box**, and **Text** modes (`Ctrl+Shift+L` / `Ctrl+Shift+B`).
3. **Zero-Hallucination Crop Repair (`find → inspect → open`):** Sloppy or cropped selections automatically query the Rust search engine against your indexed PDFs/web pages to pull only the exact missing slice + SHA-256 proof hash.
4. **Agenda-Locked Auto-Reordering (Security Feature):** Skip ahead and clip *PCA* first, then clip *Hermitian Matrix* later—Shoelace automatically slots *Hermitian Matrix* **above** *PCA*, refreshes only neighboring bridge sentences, and keeps your clipped blocks strictly locked.
5. **Millisecond Live Typst PDF Window (`/live`):** Converts LaTeX math to Typst, preserves structured tables and captured figures, and live-compiles `.shoelace/output/study_guide.pdf` with Server-Sent Events (SSE) updates.

---

## Hack the Flame 2.0 Blockers Solved

From [`brief.md`](./brief.md) and [`blockers.txt`](./blockers.txt):


| #         | Blocker                                      | How Shoelace Solves It                                                                                                                                          |
| ----------- | ---------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| **1**     | **The whole page comes back**                | `inspect()` returns only the outline (`sec-*`, `tbl-*`, `fig-*`, `page-*`); `open()` returns one slice (**70–95%+ fewer tokens**).                             |
| **2**     | **The link doesn't back the claim**          | Every `open()` returns an exact `backing_quote` + SHA-256 `proof_hash`; `POST /verify` checks claims against the slice and emits `DROP_CLAIM` when unsupported. |
| **7**     | **Charts and tables get lost**               | Tables return structured JSON (`headers` + `rows`) + Typst tables; charts/figures and cropped visual PNGs survive intact.                                       |
| **3**     | **Pages can give orders** *(bonus)*          | HTML sanitizer quarantines hidden CSS (`display:none`, `opacity:0`, white-on-white), HTML comments, and zero-width Unicode with selector locations.             |
| **4**     | **Locked pages look empty** *(bonus)*        | Emits explicit `auth_wall` / `js_shell` warnings in `inspect()`.                                                                                                |
| **5 & 6** | **Old pages win & spam** *(bonus)*           | Transparent `trust_score`, `freshness` windows, `superseded_version`, and SEO penalties with a readable `why`.                                                  |
| **8**     | **Slow road & change tracking** *(bonus)*    | Fast native Rust parser + SHA-256 `content_hash` change detection (`changed_since_last_inspect`).                                                               |
| **9**     | **Everyone gets the same results** *(bonus)* | Role-aware ranking (`student`, `developer`, `engineering`, `sales`, `security`, `researcher`).                                                                  |

---

## Architecture

```
                         #startup-shoelace + Agenda
                                     │
         ┌───────────────────────────┴───────────────────────────┐
         ▼                                                       ▼
┌─────────────────────────────────┐           ┌──────────────────────────────────┐
│  Windows Native Overlay (.exe)  │           │  Live Doc Window (/live, SSE)    │
│  Top-right floating bar:        │           │  • Agenda checklist & reorder    │
│  [Lasso] [Box] [Text] [Live]    │           │  • Real-time Typst PDF / SVG     │
│  Ctrl+Shift+L / Ctrl+Shift+B    │           │  • find/inspect/open playground  │
└───────────────┬─────────────────┘           └────────────────▲─────────────────┘
                │ POST /api/clips (PNG + text + window title)  │ SSE live updates
                ▼                                              │
┌────────────────────────────────────────────────────────────────────────────────┐
│                        shoelace.exe (Rust + axum)                              │
│  ┌────────────────────────────────────┐  ┌──────────────────────────────────┐  │
│  │ Benchmark Search Engine            │  │ Agenda Organizer + Typst Engine  │  │
│  │ • POST /find(query, role, fresh)   │◄─┤ • Auto-repair rough crops        │  │
│  │ • POST /inspect(url, query)        │  │ • Agenda-locked auto-reordering  │  │
│  │ • POST /open(url, slice_id)        │  │ • LaTeX -> Typst math + tables   │  │
│  │ • POST /verify(claim, url, slice)  │  │ • Compiles study_guide.pdf       │  │
│  │ Parsers: lopdf (PDF) + scraper     │  └──────────────────────────────────┘  │
│  └────────────────────────────────────┘                                        │
└────────────────────────────────────────────────────────────────────────────────┘
```

---

## Quick Start (Windows)

### Prerequisites

- **Rust** (`cargo`, tested on `1.99.0`)
- **Typst** CLI (`winget install Typst.Typst`)

### Build & Test

```powershell
cargo test
cargo build --release
```

### Prompt-Driven Trigger (`#startup-shoelace`, Case-Insensitive)

Send any natural prompt containing `#startup-shoelace` (any case) in Antigravity—for example:

```text
MLF Complete Preparation — Topic 1:
Linear Algebra, agenda - exam notes for Matrix properties
Eigenvalues and eigenvectors
Hermitian and unitary matrices
Positive semidefinite matrices
Rank and nullspaces
Singular Value Decomposition (SVD)
Least Squares
PCA, #startup-shoelace for this document
```

What happens automatically via [`.agents/hooks.json`](./.agents/hooks.json) + [`scripts/shoelace_hook.ps1`](./scripts/shoelace_hook.ps1):
1. **Trigger detected (`#startup-shoelace`, case-insensitive)** — prompts without the trigger are ignored.
2. **PowerShell pop-up opens automatically** ([`scripts/launch_shoelace.ps1`](./scripts/launch_shoelace.ps1)) and executes `shoelace.exe prompt`.
3. **Zero-hallucination deterministic parser** (`src/prompt_parser.rs`) extracts the exact **Title**, **Goal**, and ordered **Agenda** straight from your prompt without inventing items.
4. **Strict 1-Document / 1-PDF Lock** — clears prior session outputs so each `#startup-shoelace` prompt produces **strictly 1 document and 1 compiled PDF** (`.shoelace/output/study_guide.pdf`).
5. **Boots the Top-Right Desktop Overlay + Live Typst PDF Window** automatically.

You can also invoke it directly from PowerShell:

```powershell
.\scripts\launch_shoelace.ps1 -Prompt @"
MLF Complete Preparation — Topic 1:
Linear Algebra, agenda - exam notes for Matrix properties
Eigenvalues and eigenvectors
Hermitian and unitary matrices
Positive semidefinite matrices
Rank and nullspaces
Singular Value Decomposition (SVD)
Least Squares
PCA, #startup-shoelace for this document
"@
```

Or run just the server & open `http://127.0.0.1:7458/live`:

```powershell
.\target\release\shoelace.exe serve --open
```

### Run the Live Benchmark Verification Script

In a second terminal while Shoelace is running:

```powershell
.\scripts\benchmark.ps1
```

---

## Live Benchmark API Contract

Shoelace exposes the exact three Hack the Flame 2.0 benchmark endpoints (plus `/verify`):

### 1. `POST /find`

```json
{
  "query": "Northwind uploads per minute",
  "role": "engineering",
  "freshness": "30d",
  "limit": 5,
  "include_web": false
}
```

Returns ranked hits with `url`, `title`, `date`, `trust_score`, `warnings`, and `why`.

### 2. `POST /inspect`

```json
{
  "url": "https://docs.northwind.example/api/rate-limits",
  "query": "upload rate limits"
}
```

Returns **only** the slice outline (`slice_id`, `kind`, `heading`, `preview`, `tokens`, `relevance_score`, `proof_hash`) and `warnings` (`injection_detected`, `auth_wall`, `js_shell`, `stale`, `superseded_version`, `seo_pattern`)—never the full page body.

### 3. `POST /open`

```json
{
  "url": "https://docs.northwind.example/api/rate-limits",
  "slice_id": "sec-3"
}
```

Returns **only** the requested slice, optional structured `table`, `backing_quote`, `proof_hash`, and `token_savings_pct`.

### 4. `POST /verify`

```json
{
  "claim": "Northwind Cloud API allows 100 uploads a minute",
  "url": "https://docs.northwind.example/api/rate-limits",
  "slice_id": "sec-3"
}
```

Verifies whether the opened slice actually supports the claim, returning the exact `backing_sentence` or `DROP_CLAIM`.

---

## Project Layout

- `src/main.rs` — CLI (`serve`, `overlay`, `startup`, `prompt`), `axum` HTTP/SSE server, and integration tests.
- `src/prompt_parser.rs` — Case-insensitive `#startup-shoelace` trigger detector and zero-hallucination Title / Goal / Agenda extractor.
- `src/engine.rs` — Unified search engine indexing local PDFs, benchmark fixtures, and live web URLs (`reqwest`) with change hashing.
- `src/slicer.rs` — HTML (`scraper`) + PDF (`lopdf`) parser, prompt-injection X-ray scanner, table/chart slicer, and SHA-256 proof hashing.
- `src/ranking.rs` — Role-aware, freshness-aware, version-aware trust scoring and `why` generator.
- `src/organizer.rs` — Strict 1-document / 1-PDF agenda-locked auto-reordering organizer, crop auto-repair via `find/inspect/open`, LaTeX-to-Typst math converter, and live Typst PDF/SVG compiler.
- `src/overlay.rs` — Native Windows Win32 always-on-top corner overlay with global hotkeys (`Ctrl+Shift+L` Lasso, `Ctrl+Shift+B` Box, clipboard Text).
- `src/live_ui.html` — Embedded dark-mode Live Typst Preview + `#startup-shoelace` Prompt Box + Agenda + Search Benchmark UI.
- `.agents/hooks.json` & `scripts/shoelace_hook.ps1` — Antigravity `PreInvocation` hook that detects `#startup-shoelace` and opens the PowerShell launcher pop-up automatically.
- `.agents/skills/shoelace/SKILL.md` — Antigravity workspace skill for `#startup-shoelace`.
- `scripts/launch_shoelace.ps1` & `scripts/benchmark.ps1` — PowerShell pop-up launcher and automated end-to-end benchmark check.

---

## License

MIT — see [`LICENSE`](./LICENSE).
