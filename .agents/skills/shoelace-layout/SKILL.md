---
name: shoelace-layout
description: Configure and automate the Typst PDF layout style for Shoelace documents (arXiv research paper, study notes, technical report, or compact formula sheet) from the user's prompt while keeping tables, SVGs, PNGs, GIFs, and embedded graphs structurally untouched.
---

# Shoelace Document Layout Skill (`shoelace-layout`)

Use this skill whenever the user specifies a document layout or publication style in their prompt (for example: *"make an arXiv research paper"*, *"format as a technical report"*, *"build a compact formula sheet"*, or *"study notes"*), or asks to switch the active PDF's layout without altering clipped content.

## Supported Layout Profiles

| Style ID (`style`) | Trigger phrases in prompt | Text Layout | Tables & Embedded Assets (SVG / PNG / GIF / Graphs) |
|---|---|---|---|
| `arxiv` | `arXiv`, `research paper`, `IEEE`, `academic paper`, `two-column paper` | Two-column `New Computer Modern` serif body, centered academic title + abstract block, justified prose, Roman/numbered paper sections. | **Structure untouched.** Tables use classic LaTeX booktabs horizontal rules (`1pt` top/bottom, `0.5pt` header rule, subtle `#fafafa` tint). Embedded SVGs/PNGs/graphics stay verbatim with clean `Figure N:` academic captions. |
| `study_notes` | `exam notes`, `study guide`, `notes`, `revision` (default) | Clean single-column `Segoe UI` body + `New Computer Modern Math`, bold headings, bulleted contents list, subtle `#e5e5e5` dividers. | **Structure untouched.** Crisp `#f3f4f6` header fill with `#d1d5db` grid borders. |
| `report` | `report`, `technical report`, `project report`, `whitepaper`, `executive report` | Single-column executive/technical report (`Calibri`/`Segoe UI`), structured title header rule, clear section spacing. | **Structure untouched.** Slate `#1e293b` accent header with clean `#cbd5e1` rules. |
| `compact_sheet` | `cheat sheet`, `formula sheet`, `one-pager`, `compact sheet` | Tight-margin (`12mm`) 2-column `9pt` condensed reference layout for dense exam/formula lookup. | **Structure untouched.** Compact `5pt`-padded grid matching the monochrome palette. |

## Strict Invariance Guarantee
- **ONLY text layout changes** (font family, page columns, margins, title/abstract arrangement, heading style, paragraph justification).
- **Tables, SVGs, PNGs, GIFs, Mermaid graphs, and vector graphics NEVER change their structure, data, or wording**—tables and figure captions only adapt their border/accent color to harmonize with the chosen paper style.

## Live API Commands
- **Automatic on prompt start:** `POST http://127.0.0.1:7458/api/session/from-prompt` detects the style automatically from the user's `#startup-shoelace` prompt.
- **Switch layout live (with Undo/Redo support):**
  ```powershell
  Invoke-RestMethod -Method Put -Uri http://127.0.0.1:7458/api/session/style `
    -ContentType 'application/json' -Body '{"style":"arxiv"}'
  ```
  Typst recompiles `.shoelace/output/study_guide.pdf` in milliseconds and updates `/live` over SSE automatically.
