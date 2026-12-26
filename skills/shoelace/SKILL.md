---
name: shoelace
description: Triggered by #startup-shoelace (case-insensitive) — deterministically parses the user's title, goal, and agenda, locks strictly 1 document / 1 PDF with zero hallucination, pops up PowerShell, launches the desktop overlay + Live Typst PDF window, and runs a continuous Antigravity sub-agent to refine every incoming clip with exact LaTeX, tables, figures, and document flow.
---

# Shoelace Prompt-Driven Workflow & Continuous Refinement Sub-Agent (`#startup-shoelace`)

## 1. Trigger & Strict Grounding Rules
- **Only trigger:** `#startup-shoelace` (case-insensitive, anywhere in the user's prompt).
- **Document limit:** Strictly **1 document** and **1 compiled PDF** per `#startup-shoelace` prompt.
- **Zero hallucination:** Extract title, goal, and agenda verbatim from the user's prompt. Never invent extra sections or ungrounded facts.
- **Never dump raw screenshots for text/equations:** The user's Lasso/Box selection marks the region of interest. Extract clean text, exact LaTeX equations, and structured tables—only set `include_image: true` when the region is an actual graph, chart, or visual diagram.

## 2. Continuous Antigravity Sub-Agent Refinement Loop
1. Poll `GET http://127.0.0.1:7458/api/clips/pending`.
2. Call `read_file` on `clip.image_path` to read every equation, symbol, table, and diagram inside the lassoed region.
3. Use `POST /find` → `POST /inspect` → `POST /open` to repair any cropped edge without hallucinating.
4. Call `PUT http://127.0.0.1:7458/api/clips/{id}` with clean prose, exact `latex_math`, `include_image: false` (unless it's a diagram/chart), and the verified `agenda_slot_index`.
