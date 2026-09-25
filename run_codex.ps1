# run_codex.ps1
#
# Run OpenAI Codex CLI through OpenRouter.
#
# Model:
#   stealth/space-bunny-alpha
#
# Context:
#   model context window : 1,000,000 tokens
#   automatic compaction : 500,000 tokens
#
# Windows:
#   Codex is forced to use --no-daemon because some Windows hosts put the
#   CLI inside a Job Object that prevents daemon detachment.
#
# API key:
#   OPENROUTER_API_KEY
#
# Examples:
#
#   .\run_codex.ps1
#
#   .\run_codex.ps1 "Review this repository"
#
#   .\run_codex.ps1 --full-auto "Fix all failing tests"
#
#   .\run_codex.ps1 resume
#
#   .\run_codex.ps1 -ApiKey "sk-or-..." "Review this repository"


param(
    # Optional key for this invocation only.
    [string]$ApiKey,

    # Preserve all remaining arguments and forward them to Codex.
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CodexArgs
)


$ErrorActionPreference = "Stop"


# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------

$Model = "stealth/space-bunny-alpha"

$OpenRouterBaseUrl = "https://openrouter.ai/api/v1"

$ModelContextWindow = 1000000

$AutoCompactTokenLimit = 500000


# ---------------------------------------------------------------------------
# API key
# ---------------------------------------------------------------------------

if (-not [string]::IsNullOrWhiteSpace($ApiKey)) {

    $env:OPENROUTER_API_KEY = $ApiKey

}
else {

    # Read the persisted Windows User environment variable directly.
    #
    # This allows a newly updated key to be used without restarting
    # the currently open PowerShell terminal.

    $PersistedUserApiKey = [Environment]::GetEnvironmentVariable(
        "OPENROUTER_API_KEY",
        [EnvironmentVariableTarget]::User
    )

    if (-not [string]::IsNullOrWhiteSpace($PersistedUserApiKey)) {

        $env:OPENROUTER_API_KEY = $PersistedUserApiKey

    }
}


# ---------------------------------------------------------------------------
# Validate API key presence
# ---------------------------------------------------------------------------

if ([string]::IsNullOrWhiteSpace($env:OPENROUTER_API_KEY)) {

    Write-Error @"
OPENROUTER_API_KEY is not set.

Current PowerShell session:

  `$env:OPENROUTER_API_KEY = "sk-or-..."

Persist for Windows user:

  [Environment]::SetEnvironmentVariable(
      "OPENROUTER_API_KEY",
      "sk-or-...",
      "User"
  )

Or pass directly:

  .\run_codex.ps1 -ApiKey "sk-or-..." "Your prompt"
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Validate OpenRouter key
# ---------------------------------------------------------------------------

try {

    Invoke-RestMethod `
        -Method Get `
        -Uri "$OpenRouterBaseUrl/auth/key" `
        -Headers @{
            Authorization = "Bearer $($env:OPENROUTER_API_KEY)"
        } |
        Out-Null

}
catch {

    Write-Error @"
OPENROUTER_API_KEY was rejected by OpenRouter.

Pass a valid key:

  .\run_codex.ps1 -ApiKey "sk-or-..." "Your prompt"

The key is never written to config.toml.
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Locate Codex CLI
# ---------------------------------------------------------------------------

$CodexCommand = Get-Command codex -ErrorAction SilentlyContinue

if (-not $CodexCommand) {

    Write-Error @"
Codex CLI was not found in PATH.

Verify:

  codex --version
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Dedicated CODEX_HOME
# ---------------------------------------------------------------------------

$UserHome = [Environment]::GetFolderPath("UserProfile")

$OpenRouterCodexHome = Join-Path `
    $UserHome `
    ".codex-openrouter-space-bunny"

$ConfigPath = Join-Path `
    $OpenRouterCodexHome `
    "config.toml"


New-Item `
    -ItemType Directory `
    -Force `
    -Path $OpenRouterCodexHome |
    Out-Null


# ---------------------------------------------------------------------------
# Generate Codex configuration
# ---------------------------------------------------------------------------

$ConfigToml = @'
model = "stealth/space-bunny-alpha"
model_provider = "openrouter"

# Physical/logical model context exposed to Codex.
model_context_window = 1000000

# Compact the active conversation once it reaches approximately 500k tokens.
model_auto_compact_token_limit = 500000

# Count the complete active context when evaluating the threshold.
model_auto_compact_token_limit_scope = "total"


[model_providers.openrouter]

name = "OpenRouter"

base_url = "https://openrouter.ai/api/v1"

wire_api = "responses"


[model_providers.openrouter.auth]

command = "powershell"

args = [
    "-NoProfile",
    "-Command",
    "Write-Output $env:OPENROUTER_API_KEY"
]
'@


Set-Content `
    -Path $ConfigPath `
    -Value $ConfigToml `
    -Encoding UTF8


# ---------------------------------------------------------------------------
# Save old CODEX_HOME
# ---------------------------------------------------------------------------

$PreviousCodexHome = $env:CODEX_HOME


try {

    $env:CODEX_HOME = $OpenRouterCodexHome


    # -----------------------------------------------------------------------
    # Build effective arguments
    # -----------------------------------------------------------------------

    $EffectiveCodexArgs = @()


    # Codex 0.157.x on some Windows systems cannot detach its background
    # app-server daemon because the host process belongs to a Windows
    # Job Object.
    #
    # Avoid the daemon entirely.
    #
    # If the caller already supplied --no-daemon, don't duplicate it.

    if ($CodexArgs -notcontains "--no-daemon") {

        $EffectiveCodexArgs += "--no-daemon"

    }


    # Append all original user arguments unchanged.

    if ($null -ne $CodexArgs) {

        $EffectiveCodexArgs += $CodexArgs

    }


    # -----------------------------------------------------------------------
    # Startup information
    # -----------------------------------------------------------------------

    Write-Host ""

    Write-Host "Codex CLI -> OpenRouter"

    Write-Host "------------------------------------------------"

    Write-Host "Model        : $Model"

    Write-Host "Base URL     : $OpenRouterBaseUrl"

    Write-Host "Context      : $ModelContextWindow tokens"

    Write-Host "Auto compact : $AutoCompactTokenLimit tokens"

    Write-Host "Daemon       : DISABLED (--no-daemon)"

    Write-Host "CODEX_HOME   : $OpenRouterCodexHome"

    Write-Host "Config       : $ConfigPath"

    Write-Host "------------------------------------------------"

    Write-Host ""


    # -----------------------------------------------------------------------
    # Start Codex
    # -----------------------------------------------------------------------

    & $CodexCommand.Source @EffectiveCodexArgs

    $ExitCode = $LASTEXITCODE

}
finally {

    # Restore original CODEX_HOME

    if ($null -eq $PreviousCodexHome) {

        Remove-Item `
            Env:CODEX_HOME `
            -ErrorAction SilentlyContinue

    }
    else {

        $env:CODEX_HOME = $PreviousCodexHome

    }

}


exit $ExitCode