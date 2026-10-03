# run_claude.ps1
#
# Run Anthropic Claude Code CLI through OpenRouter.
#
# Model is read from ~/.claude/settings.json; override with -Model.
# Change the shared CLI and extension model with:
#   python scripts/configure-claude-openrouter.py --model provider/model
#
# All Claude Code model roles are forced to use the same model:
#
#   Main model
#   Opus slot
#   Sonnet slot
#   Haiku slot
#   Fable slot
#   Subagents
#
# OpenRouter API key:
#   OPENROUTER_API_KEY
#
# Examples:
#
#   .\run_claude.ps1
#
#   .\run_claude.ps1 "Review this repository"
#
#   .\run_claude.ps1 --permission-mode plan
#
#   .\run_claude.ps1 --dangerously-skip-permissions "Fix all failing tests"
#
#   .\run_claude.ps1 --continue
#
#   .\run_claude.ps1 --resume <session-id>
#
#   .\run_claude.ps1 -ApiKey "sk-or-..." "Review this repository"


param(
    # Override the shared model for this invocation only.
    [string]$Model,
    # Optional OpenRouter key for this invocation only.
    [string]$ApiKey,

    # Preserve all remaining arguments and forward them to Claude Code.
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$ClaudeArgs
)


$ErrorActionPreference = "Stop"


# ---------------------------------------------------------------------------
# Configuration
# ---------------------------------------------------------------------------

if ([string]::IsNullOrWhiteSpace($Model)) {
    $SharedSettingsPath = Join-Path $env:USERPROFILE '.claude\settings.json'
    if (Test-Path -LiteralPath $SharedSettingsPath) {
        $SharedSettings = Get-Content -LiteralPath $SharedSettingsPath -Raw -Encoding UTF8 | ConvertFrom-Json
        $Model = $SharedSettings.model
    }
}
if ([string]::IsNullOrWhiteSpace($Model)) {
    throw 'No shared model configured. Run python scripts/configure-claude-openrouter.py --model provider/model first.'
}

# IMPORTANT:
#
# Claude Code uses OpenRouter's Anthropic-compatible endpoint.
#
# This is intentionally NOT:
#   https://openrouter.ai/api/v1
#
# Claude Code -> Anthropic Messages API -> OpenRouter Anthropic Skin
$ClaudeBaseUrl = "https://openrouter.ai/api"

# Used only for validating the OpenRouter API key.
$OpenRouterApiBaseUrl = "https://openrouter.ai/api/v1"


# ---------------------------------------------------------------------------
# API key
# ---------------------------------------------------------------------------

if (-not [string]::IsNullOrWhiteSpace($ApiKey)) {

    $env:OPENROUTER_API_KEY = $ApiKey

}
else {

    # Read the persisted Windows User environment variable directly.
    #
    # This means changing OPENROUTER_API_KEY through Windows environment
    # settings does not require restarting this PowerShell terminal.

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

  .\run_claude.ps1 -ApiKey "sk-or-..." "Your prompt"
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Validate OpenRouter key
# ---------------------------------------------------------------------------

try {

    Invoke-RestMethod `
        -Method Get `
        -Uri "$OpenRouterApiBaseUrl/auth/key" `
        -Headers @{
            Authorization = "Bearer $($env:OPENROUTER_API_KEY)"
        } |
        Out-Null

}
catch {

    Write-Error @"
OPENROUTER_API_KEY was rejected by OpenRouter.

Pass a valid key:

  .\run_claude.ps1 -ApiKey "sk-or-..." "Your prompt"
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Locate Claude Code CLI
# ---------------------------------------------------------------------------

$ClaudeCommand = Get-Command claude -ErrorAction SilentlyContinue

if (-not $ClaudeCommand) {

    Write-Error @"
Claude Code CLI was not found in PATH.

Verify:

  claude --version

If Claude Code is not installed, install it first.
"@

    exit 1
}


# ---------------------------------------------------------------------------
# Save environment
#
# Claude Code uses environment variables rather than Codex config.toml.
# Preserve existing values so this script only changes the current
# Claude process.
# ---------------------------------------------------------------------------

$EnvironmentVariables = @(

    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_MODEL",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_API_KEY",

    "ANTHROPIC_DEFAULT_OPUS_MODEL",
    "ANTHROPIC_DEFAULT_SONNET_MODEL",
    "ANTHROPIC_DEFAULT_HAIKU_MODEL",

    # Newer Claude Code versions may have a Fable-class slot.
    "ANTHROPIC_DEFAULT_FABLE_MODEL",

    # Model used when Claude Code spawns subagents.
    "CLAUDE_CODE_SUBAGENT_MODEL",

    # Allow model discovery through a third-party gateway.
    "CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY"

)


$PreviousEnvironment = @{}


foreach ($Variable in $EnvironmentVariables) {

    $PreviousEnvironment[$Variable] = [Environment]::GetEnvironmentVariable(
        $Variable,
        [EnvironmentVariableTarget]::Process
    )

}


try {

    # -----------------------------------------------------------------------
    # OpenRouter / Claude Code authentication
    # -----------------------------------------------------------------------

    $env:ANTHROPIC_BASE_URL = $ClaudeBaseUrl
    $env:ANTHROPIC_MODEL = $Model

    $env:ANTHROPIC_AUTH_TOKEN = $env:OPENROUTER_API_KEY


    # IMPORTANT:
    #
    # OpenRouter recommends explicitly blanking ANTHROPIC_API_KEY.
    #
    # Otherwise Claude Code may attempt to use Anthropic authentication
    # instead of ANTHROPIC_AUTH_TOKEN.

    [Environment]::SetEnvironmentVariable(
        "ANTHROPIC_API_KEY",
        "",
        [EnvironmentVariableTarget]::Process
    )


    # -----------------------------------------------------------------------
    # Force EVERY Claude Code model role to the same model
    # -----------------------------------------------------------------------

    $env:ANTHROPIC_DEFAULT_OPUS_MODEL = $Model

    $env:ANTHROPIC_DEFAULT_SONNET_MODEL = $Model

    $env:ANTHROPIC_DEFAULT_HAIKU_MODEL = $Model

    $env:ANTHROPIC_DEFAULT_FABLE_MODEL = $Model

    $env:CLAUDE_CODE_SUBAGENT_MODEL = $Model


    # -----------------------------------------------------------------------
    # Gateway model discovery
    # -----------------------------------------------------------------------

    # Allows Claude Code to discover models exposed by the gateway rather
    # than assuming only Anthropic-native model names are available.

    $env:CLAUDE_CODE_ENABLE_GATEWAY_MODEL_DISCOVERY = "1"


    # -----------------------------------------------------------------------
    # Build effective arguments
    # -----------------------------------------------------------------------

    $FilteredClaudeArgs = @()


    # Remove any user-supplied --model argument.
    #
    # The purpose of this launcher is to guarantee that the entire Claude
    # Code session starts with exactly one configured model.
    #
    # These are removed:
    #
    #   --model foo
    #   --model=foo

    if ($null -ne $ClaudeArgs) {

        for ($i = 0; $i -lt $ClaudeArgs.Count; $i++) {

            $Argument = $ClaudeArgs[$i]


            if ($Argument -eq "--model") {

                # Skip the value following --model as well.

                if (($i + 1) -lt $ClaudeArgs.Count) {

                    $i++

                }

                continue

            }


            if ($Argument -like "--model=*") {

                continue

            }


            $FilteredClaudeArgs += $Argument

        }

    }


    # Use the model selected from shared settings or the invocation override.
    #
    # Environment variables above handle internal model roles and subagents.

    $EffectiveClaudeArgs = @(

        "--model",
        $Model

    )


    if ($FilteredClaudeArgs.Count -gt 0) {

        $EffectiveClaudeArgs += $FilteredClaudeArgs

    }


    # -----------------------------------------------------------------------
    # Startup information
    # -----------------------------------------------------------------------

    Write-Host ""

    Write-Host "Claude Code -> OpenRouter"

    Write-Host "------------------------------------------------"

    Write-Host "Model        : $Model"

    Write-Host "Base URL     : $ClaudeBaseUrl"

    Write-Host "Main model   : $Model"

    Write-Host "Opus slot    : $Model"

    Write-Host "Sonnet slot  : $Model"

    Write-Host "Haiku slot   : $Model"

    Write-Host "Fable slot   : $Model"

    Write-Host "Subagents    : $Model"

    Write-Host "------------------------------------------------"

    Write-Host ""


    # -----------------------------------------------------------------------
    # Start Claude Code
    # -----------------------------------------------------------------------

    & $ClaudeCommand.Source @EffectiveClaudeArgs

    $ExitCode = $LASTEXITCODE

}
finally {

    # -----------------------------------------------------------------------
    # Restore previous environment
    # -----------------------------------------------------------------------

    foreach ($Variable in $EnvironmentVariables) {

        $PreviousValue = $PreviousEnvironment[$Variable]


        if ($null -eq $PreviousValue) {

            [Environment]::SetEnvironmentVariable(
                $Variable,
                $null,
                [EnvironmentVariableTarget]::Process
            )

        }
        else {

            [Environment]::SetEnvironmentVariable(
                $Variable,
                $PreviousValue,
                [EnvironmentVariableTarget]::Process
            )

        }

    }

}


exit $ExitCode
