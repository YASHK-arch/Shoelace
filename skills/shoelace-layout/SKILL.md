---
name: shoelace-layout
description: Configure and automate the Typst PDF layout style for Shoelace documents (arXiv research paper, study notes, technical report, or compact formula sheet) from the user's prompt while keeping tables, SVGs, PNGs, GIFs, and embedded graphs structurally untouched.
---

# Shoelace Document Layout Skill (`shoelace-layout`)

See `.agents/skills/shoelace-layout/SKILL.md` for full profile specifications.
Switch the active live document layout at any time via:
```powershell
Invoke-RestMethod -Method Put -Uri http://127.0.0.1:7458/api/session/style `
  -ContentType 'application/json' -Body '{"style":"arxiv"}'
```
Valid values: `arxiv`, `study_notes`, `report`, `compact_sheet`. Only text layout and table/caption border colors adapt—embedded SVGs, PNGs, GIFs, graphs, and table structure remain strictly untouched.
