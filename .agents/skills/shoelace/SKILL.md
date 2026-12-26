---
name: shoelace
description: Triggered by #startup-shoelace (case-insensitive) — deterministically parses title, goal, and agenda, locks strictly 1 document / 1 PDF, pops up PowerShell, launches the Windows overlay + Live Typst PDF window, and runs a continuous Antigravity refinement sub-agent preserving 95% exact wording, exact placement, exact LaTeX, tables, non-hidden assets (SVG/PNG/GIF/video/MD graph/vector shapes), and partial links.
---

# Shoelace Workflow & Continuous 95%-Fidelity Refinement Sub-Agent (`#startup-shoelace`)

## 1. Strict Extraction & Fidelity Contract
- **Trigger:** `#startup-shoelace` (case-insensitive, anywhere in the user's prompt).
- **Document limit:** Strictly **1 document** and **1 compiled PDF** per prompt.
- **95% Exact Fidelity / 5% Merge Budget:**
  - Preserve **95% of the exact wording, worked examples, symbols, and vertical placement** from the selected region.
  - NEVER omit examples (e.g. `v = [3; 4]`, `a = [2; 3], b = [4; 5]`) or rearrange internal blocks.
  - Only use the remaining **5%** to repair a cropped edge (grounded via `POST /find` → `POST /inspect` → `POST /open`) and cleanly merge with the previous section using one uniform document layout.
- **All Non-Hidden Assets Supported:** Extract every non-hidden element in exact order as `blocks: Vec<ContentBlock>`:
  - `heading`, `paragraph` (with inline `$...$`), `math` (exact display LaTeX), `table` (`headers` + `rows`), `bullets`
  - `asset` (`svg`, `png`, `gif`, `video`/YouTube, `md_graph`, `graphic`) — for embedded diagrams/shapes/graphs, pass normalized `crop_bbox: [x0, y0, x1, y1]` so Shoelace crops **only that graphic** (never the surrounding text screenshot!).
  - `link` — **Partial-link rule:** Even if >50% of a link/URL is cropped outside the selection, include the complete, properly formatted clickable link.

## 2. Continuous Antigravity Sub-Agent Refinement Loop
While a `#startup-shoelace` session is running:
1. Poll `GET http://127.0.0.1:7458/api/clips/pending`.
2. For each clip with `needs_refinement == true`:
   - Call `read_file` on `clip.image_path` (`.shoelace/clips/<id>.png`) to visually read every equation, worked example, table cell, graphic, and link.
   - If an edge or link was cropped, call `POST /find` → `POST /inspect` → `POST /open` on the source PDF/webpage to recover the exact missing words/URLs.
   - Submit `PUT http://127.0.0.1:7458/api/clips/{id}` with ordered `blocks`, `links`, `include_image: false` (use `asset` + `crop_bbox` for graphics), and verified `agenda_slot_index`.
3. Shoelace automatically crops any `crop_bbox` figures, compiles the uniform Typst PDF in milliseconds, and updates `/live` over SSE.
