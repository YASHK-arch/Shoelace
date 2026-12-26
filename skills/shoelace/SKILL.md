---
name: shoelace
description: Launch and control Shoelace (#startup-shoelace) — the desktop visual clipper, agenda-ordered live Typst PDF composer, and agent search engine (find / inspect / open).
---

# Shoelace Agent Workflow (`#startup-shoelace`)

Use this skill whenever the user invokes `#startup-shoelace` (along with an agenda and document goal) or asks to clip, repair, verify, and compile study guides or reports from PDFs/web pages.

## 1. Boot Shoelace on `#startup-shoelace`
1. Parse the user's **title**, **goal**, and ordered **agenda** list (e.g. `Matrix Properties`, `Eigenvalues`, `Hermitian Matrix`, `Positive Nullspace`, `SVD`, `Least Squares`, `PCA`).
2. Start the Shoelace Rust server if it is not already listening on `http://127.0.0.1:7458`:
   ```powershell
   .\target\release\shoelace.exe startup --title "<Title>" --agenda "<Comma,Separated,Agenda>"
   ```
   This automatically:
   - Starts the local Rust server (`POST /find`, `POST /inspect`, `POST /open`, `POST /verify`, `GET /live`).
   - Launches the **floating top-right Windows desktop overlay** (`Lasso`, `Box`, `Text`, `Live`, hotkeys `Ctrl+Shift+L` and `Ctrl+Shift+B`).
   - Opens the **Live Typst PDF Preview Window** at `http://127.0.0.1:7458/live`.

## 2. Human-in-the-Loop Clipping & Auto-Repair Loop
- As the user selects regions with **Lasso**, **Box**, or **Text** on any desktop window, clips POST directly to `POST http://127.0.0.1:7458/api/clips`.
- Never hallucinate missing content when a clip is cropped. Always ground repairs using:
  1. `POST /find` (`{ query, role, freshness }`) — find the highest-trust source.
  2. `POST /inspect` (`{ url, query }`) — inspect outline & warnings without reading the whole document.
  3. `POST /open` (`{ url, slice_id }`) — fetch only the exact missing slice + SHA-256 `proof_hash`.
  4. `POST /verify` (`{ claim, url, slice_id }`) — confirm every claim has a backing sentence before including it.

## 3. Agenda Security Feature
- Clips are placed strictly in agenda order.
- If the user skips ahead (e.g. clips `PCA` first and `Hermitian Matrix` later), Shoelace automatically inserts `Hermitian Matrix` **above** `PCA`, preserves locked source blocks verbatim, refreshes only the thin connective bridge intros, and recompiles `.shoelace/output/study_guide.pdf` live via Typst.
- Ambiguous clips go to `unsorted_inbox` and can be reassigned via `POST /api/clips/move`.
