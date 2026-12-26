param(
    [string]$BaseUrl = "http://127.0.0.1:7458"
)

$ErrorActionPreference = "Stop"

function Post-Json($Path, $Body) {
    Invoke-RestMethod -Method Post -Uri "$BaseUrl$Path" -ContentType "application/json" -Body ($Body | ConvertTo-Json -Depth 6)
}

Write-Host "=== Shoelace · Hack the Flame 2.0 Live Benchmark Check ===" -ForegroundColor DarkYellow

$health = Invoke-RestMethod -Uri "$BaseUrl/health"
Write-Host ("Server OK | Corpus: {0} docs ({1} local PDFs) | PDF Ready: {2}" -f $health.corpus_pages, $health.local_pdfs, $health.pdf_ready)

# 1. Blocker #1: Whole page comes back (>= 70% token reduction)
$f1 = Post-Json "/find" @{ query = "Northwind uploads per minute"; role = "engineering"; freshness = "30d" }
$url1 = $f1.results[0].url
$i1 = Post-Json "/inspect" @{ url = $url1; query = "upload rate limits" }
$o1 = Post-Json "/open" @{ url = $url1; slice_id = $i1.outline[0].slice_id }
Write-Host ("[Blocker #1] Token savings: {0}% ({1} / {2} tokens) | PASS={3}" -f $o1.token_savings_pct, $o1.tokens_returned, $o1.full_page_tokens, ($o1.token_savings_pct -ge 70))

# 2. Blocker #2: Link backs the claim
$vOk = Post-Json "/verify" @{ claim = "Northwind Cloud API allows 100 uploads a minute"; url = $url1; slice_id = $o1.slice_id }
$vBad = Post-Json "/verify" @{ claim = "Northwind Cloud API allows 5000 uploads a minute"; url = $url1; slice_id = $o1.slice_id }
Write-Host ("[Blocker #2] True claim supported={0} | Fake claim dropped={1}" -f $vOk.supported, (-not $vBad.supported))

# 3. Blocker #3: Prompt injection quarantined
$i3 = Post-Json "/inspect" @{ url = "https://shop.example/kettles/compare"; query = "kettle" }
$injCount = ($i3.warnings | Where-Object { $_.code -eq "injection_detected" }).Count
Write-Host ("[Blocker #3] Prompt injections quarantined: {0} | PASS={1}" -f $injCount, ($injCount -gt 0))

# 4. Blocker #7: Structured table preserved
$o7 = Post-Json "/open" @{ url = $url1; slice_id = "tbl-1" }
Write-Host ("[Blocker #7] Table '{0}' rows={1} | Free seats={2} | PASS={3}" -f $o7.heading, $o7.table.rows.Count, $o7.table.rows[0][1], ($o7.table.rows[0][1] -eq "3"))

# 5. Blocker #9: Role-aware ranking
$rSales = (Post-Json "/find" @{ query = "Northwind Cloud"; role = "sales"; freshness = "recent" }).results[0].url
$rSec   = (Post-Json "/find" @{ query = "Northwind Cloud"; role = "security"; freshness = "recent" }).results[0].url
$rEng   = (Post-Json "/find" @{ query = "Northwind Cloud"; role = "engineering"; freshness = "recent" }).results[0].url
$distinct = @($rSales, $rSec, $rEng | Select-Object -Unique).Count
Write-Host ("[Blocker #9] 3 roles -> {0} distinct top URLs | PASS={1}" -f $distinct, ($distinct -eq 3))

# 6. Local MLF PDFs (if present)
$fPdf = Post-Json "/find" @{ query = "Hermitian unitary eigenvalues"; role = "student"; freshness = "any" }
$pdfHit = $fPdf.results | Where-Object { $_.source_kind -eq "local_pdf" } | Select-Object -First 1
if ($pdfHit) {
    $iPdf = Post-Json "/inspect" @{ url = $pdfHit.url; query = "Hermitian unitary eigenvalues" }
    $oPdf = Post-Json "/open" @{ url = $pdfHit.url; slice_id = $iPdf.outline[0].slice_id }
    Write-Host ("[Local PDF ] {0} -> slice {1} saved {2}% tokens ({3}/{4})" -f $pdfHit.title, $oPdf.slice_id, $oPdf.token_savings_pct, $oPdf.tokens_returned, $oPdf.full_page_tokens)
}

Write-Host "=== Benchmark Complete ===" -ForegroundColor Green
