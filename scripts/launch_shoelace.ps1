param(
    [string]$PromptFile = "",
    [string]$Prompt = "",
    [int]$Port = 7458
)

$ErrorActionPreference = 'Stop'
$Host.UI.RawUI.WindowTitle = 'Shoelace (#startup-shoelace · 1 Doc / 1 PDF)'

$repoRoot = Split-Path -Parent $PSScriptRoot
Set-Location $repoRoot

Write-Host "============================================================" -ForegroundColor DarkYellow
Write-Host "  SHOELACE AUTO-LAUNCHER  (#startup-shoelace)" -ForegroundColor Yellow
Write-Host "============================================================" -ForegroundColor DarkYellow

$exe = Join-Path $repoRoot 'target\release\shoelace.exe'
if (-not (Test-Path $exe)) {
    Write-Host "Building shoelace.exe (release)..." -ForegroundColor Cyan
    cargo build --release
    if ($LASTEXITCODE -ne 0) {
        Write-Host "Build failed. Fix errors above and retry." -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

if (-not [string]::IsNullOrWhiteSpace($PromptFile)) {
    & $exe prompt --prompt-file $PromptFile --port $Port
} elseif (-not [string]::IsNullOrWhiteSpace($Prompt)) {
    & $exe prompt --prompt $Prompt --port $Port
} else {
    Write-Host "No prompt provided. Starting Shoelace server + overlay + live window..." -ForegroundColor Cyan
    & $exe startup --port $Port
}
