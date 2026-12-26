$ErrorActionPreference = 'SilentlyContinue'

# Read Antigravity PreInvocation JSON payload from stdin
$rawStdin = [Console]::In.ReadToEnd()
if ([string]::IsNullOrWhiteSpace($rawStdin)) {
    Write-Output '{}'
    exit 0
}

try {
    $payload = $rawStdin | ConvertFrom-Json
} catch {
    Write-Output '{}'
    exit 0
}

# Only fire on the first model invocation of a user turn
$invNum = 0
if ($null -ne $payload.invocationNum) {
    $invNum = [int]$payload.invocationNum
}
if ($invNum -ne 0) {
    Write-Output '{}'
    exit 0
}

$userInput = [string]$payload.lastUserInput
# Case-insensitive trigger check: #startup-shoelace ONLY
if (-not ($userInput -match '(?i)#startup-shoelace')) {
    Write-Output '{}'
    exit 0
}

$repoRoot = Split-Path -Parent $PSScriptRoot
$stateDir = Join-Path $repoRoot '.shoelace'
if (-not (Test-Path $stateDir)) {
    New-Item -ItemType Directory -Path $stateDir -Force | Out-Null
}

# Debounce so the exact same turn never pops up twice
$sha = [System.Security.Cryptography.SHA256]::Create()
$convId = [string]$payload.conversationId
$keyBytes = [System.Text.Encoding]::UTF8.GetBytes("$convId|$userInput")
$keyHash = ([BitConverter]::ToString($sha.ComputeHash($keyBytes))).Replace('-', '').ToLowerInvariant()
$lastHashFile = Join-Path $stateDir '.last_hook_trigger'

if (Test-Path $lastHashFile) {
    $prev = (Get-Content -Path $lastHashFile -Raw).Trim()
    if ($prev -eq $keyHash) {
        Write-Output '{}'
        exit 0
    }
}
[System.IO.File]::WriteAllText($lastHashFile, $keyHash, [System.Text.UTF8Encoding]::new($false))

# Persist exact raw user prompt for deterministic parsing (zero hallucination)
$promptFile = Join-Path $stateDir 'last_prompt.txt'
[System.IO.File]::WriteAllText($promptFile, $userInput, [System.Text.UTF8Encoding]::new($false))

$launcher = Join-Path $repoRoot 'scripts\launch_shoelace.ps1'

# Automatically open a visible PowerShell pop-up that boots Shoelace + Desktop Overlay + Live PDF Window
Start-Process -FilePath 'powershell.exe' -WorkingDirectory $repoRoot -ArgumentList @(
    '-NoExit',
    '-NoProfile',
    '-ExecutionPolicy', 'Bypass',
    '-File', "`"$launcher`"",
    '-PromptFile', "`"$promptFile`""
) | Out-Null

$result = @{
    injectSteps = @(
        @{
            systemMessage = @{
                systemMessage = "Shoelace #startup-shoelace hook fired automatically: a PowerShell pop-up has been launched to parse the user's prompt deterministically (1 document, 1 PDF lock, zero hallucination), start the Shoelace engine on http://127.0.0.1:7458, launch the floating Windows desktop overlay, and open the Live Typst PDF window."
            }
        }
    )
}
$result | ConvertTo-Json -Depth 6 -Compress
