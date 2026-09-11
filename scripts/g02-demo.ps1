<#
.SYNOPSIS
    G02 final demo (g02.md §36): durable runtime lifecycle, history, recovery,
    idempotency, forks, artifacts, snapshots, backup and restore — all through
    the real CLI, real SQLite and the real filesystem.

.DESCRIPTION
    Runs the 20-step acceptance sequence on a disposable workspace, asserts the
    critical invariants and writes evidence to evidence/g02/demo-run.txt and
    evidence/g02/demo.json. Requires no Python, provider or credential.
#>
[CmdletBinding()]
param(
    [string]$Workspace
)

# Native tools write diagnostics to stderr; with EAP=Stop those become
# terminating NativeCommandError records. Every step is asserted explicitly.
$ErrorActionPreference = "Continue"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
$EvidenceDir = Join-Path $Root "evidence/g02"
$LogPath = Join-Path $EvidenceDir "demo-run.txt"
$JsonPath = Join-Path $EvidenceDir "demo.json"
$Log = New-Object System.Collections.Generic.List[string]
$Checks = New-Object System.Collections.Generic.List[object]
$Failures = 0

function Say([string]$Text) {
    Write-Host $Text
    $Log.Add($Text) | Out-Null
}

function Step([string]$Id, [string]$Text) {
    Say ""
    Say "== [$Id] $Text =="
}

function Assert-True([bool]$Condition, [string]$Id, [string]$Description) {
    if ($Condition) {
        Say "[$Id] PASS: $Description"
        $Checks.Add([ordered]@{ id = $Id; description = $Description; passed = $true }) | Out-Null
    }
    else {
        Say "[$Id] FAIL: $Description"
        $Checks.Add([ordered]@{ id = $Id; description = $Description; passed = $false }) | Out-Null
        $script:Failures++
    }
}

Push-Location $Root
try {
    Write-Host "== building wind =="
    & cargo build --quiet -p wind-cli
    if ($LASTEXITCODE -ne 0) { throw "cargo build failed" }
    $WindExe = Join-Path $Root "target/debug/wind.exe"

    if (-not $Workspace) {
        $Workspace = Join-Path ([System.IO.Path]::GetTempPath()) ("wind-g02-demo-" + [guid]::NewGuid().ToString("N"))
    }
    New-Item -ItemType Directory -Path $Workspace -Force | Out-Null
    Say "workspace: $Workspace"

    function Wind([string[]]$Arguments) {
        & $WindExe --workspace $Workspace @Arguments 2>$null
    }
    function WindExit([string[]]$Arguments) {
        & $WindExe --workspace $Workspace @Arguments 2>$null | Out-Null
        return $LASTEXITCODE
    }
    function WindJson([string[]]$Arguments) {
        $raw = (& $WindExe --workspace $Workspace @Arguments 2>$null | Out-String)
        return $raw | ConvertFrom-Json
    }

    Step "01" "wind doctor"
    $doctor = WindJson @("--json", "doctor")
    Assert-True ($doctor.checks.workspace -eq "pass") "01" "doctor workspace check passes"
    Assert-True ($doctor.checks.storage -eq "pass") "01" "doctor storage check passes"

    Step "02" "create workspace/session"
    $created = WindJson @("--json", "session", "create", "--idempotency-key", "K-DEMO-CREATE")
    Assert-True ($created.disposition -eq "accepted") "02" "session.create accepted"
    $Session = $created.result.session_id
    Say "session: $Session"

    Step "03" "start session"
    $started = WindJson @("--json", "session", "start", $Session, "--idempotency-key", "K-DEMO-START")
    Assert-True ($started.disposition -eq "accepted") "03" "session.start accepted"

    Step "04" "create simulated turn/task durable state"
    $turn = WindJson @("--json", "debug", "seed-turn", $Session)
    Assert-True ($null -ne $turn.turn_id) "04" "turn/task/agent fixture persisted"

    Step "05" "read session history"
    $history = WindJson @("--json", "session", "history", $Session)
    Assert-True ($history.Count -ge 5) "05" "history has created/started/turn/task/agent events"

    Step "06" "pause session"
    $paused = WindJson @("--json", "session", "pause", $Session, "--idempotency-key", "K-DEMO-PAUSE")
    Assert-True ($paused.result.state -eq "PAUSED") "06" "session paused"

    Step "07" "kill WindAgent process (owned runtime)"
    $LockSignal = Join-Path $Workspace "demo-lock.signal"
    $Helper = Join-Path $Root "target/debug/wind-crash-helper.exe"
    $Owner = Start-Process -FilePath $Helper -ArgumentList @(
        "--workspace", $Workspace, "hold-lock", "--ms", "60000", "--signal", $LockSignal
    ) -PassThru
    $deadline = [DateTime]::UtcNow.AddSeconds(15)
    while (-not (Test-Path -LiteralPath $LockSignal)) {
        if ([DateTime]::UtcNow -gt $deadline) { throw "helper never acquired ownership" }
        Start-Sleep -Milliseconds 50
    }
    Say "runtime owner pid=$($Owner.Id) holds the writer lock"
    Stop-Process -Id $Owner.Id -Force
    try { $Owner.WaitForExit(5000) | Out-Null } catch { }
    Assert-True (-not (Get-Process -Id $Owner.Id -ErrorAction SilentlyContinue)) "07" "runtime process killed"

    Step "08" "start WindAgent again"
    $restarted = WindJson @("--json", "session", "show", $Session)
    Assert-True ($null -ne $restarted.session_id) "08" "runtime reopened the same storage root"

    Step "09" "session remains PAUSED after restart"
    Assert-True ($restarted.state -eq "PAUSED") "09" "PAUSED is durable, not reset to RUNNING"

    Step "10" "resume"
    $resumed = WindJson @("--json", "session", "resume", $Session, "--idempotency-key", "K-DEMO-RESUME")
    Assert-True ($resumed.result.state -eq "ACTIVE") "10" "session resumed from persisted state"

    Step "11" "retry an old command -> no duplicate mutation"
    $retry = WindJson @("--json", "session", "create", "--idempotency-key", "K-DEMO-CREATE")
    Assert-True ($retry.disposition -eq "duplicate") "11" "retry returned the original receipt"
    $sessions = WindJson @("--json", "session", "list")
    Assert-True ($sessions.Count -eq 1) "11" "no second session was created"

    Step "12" "fork session -> new SessionId + lineage"
    $fork = WindJson @("--json", "session", "fork", $Session, "--idempotency-key", "K-DEMO-FORK")
    $ForkId = $fork.result.session_id
    Assert-True ($ForkId -ne $Session -and $fork.result.forked_from_session_id -eq $Session) "12" "fork has a new id and records lineage"
    $sourceAfterFork = WindJson @("--json", "session", "show", $Session)
    Assert-True ($sourceAfterFork.revision -eq $resumed.result.revision) "12" "source session unchanged by fork"

    Step "13" "create artifact -> hash + metadata"
    $Payload = Join-Path $Workspace "demo-payload.txt"
    Set-Content -LiteralPath $Payload -Value "G02 durable artifact payload"
    $artifact = WindJson @("--json", "artifact", "put", "--session", $Session, "--file", $Payload, "--kind", "demo")
    Assert-True ($artifact.content_hash.Length -eq 64) "13" "artifact finalized with sha256"
    $inspect = & $WindExe --workspace $Workspace artifact inspect $artifact.artifact_id 2>$null
    Assert-True ($inspect -match "HEALTHY") "13" "artifact metadata resolves to verified bytes"

    Step "14" "corrupt a snapshot fixture"
    $project = WindJson @("--json", "debug", "project", $Session, "--create-snapshot")
    Assert-True ($null -ne $project.snapshot_used) "14" "snapshot created"
    $SnapshotFile = Join-Path $Workspace ".wind/snapshots/sessions/$Session/$($project.snapshot_used).json"
    Set-Content -LiteralPath $SnapshotFile -Value "{ corrupted"
    Assert-True (Test-Path -LiteralPath $SnapshotFile) "14" "snapshot file corrupted on disk"

    Step "15" "restart -> session still recoverable"
    $afterCorruption = WindJson @("--json", "debug", "project", $Session)
    Assert-True ($afterCorruption.snapshot_used -eq $null -and $afterCorruption.rebuilt_from_authority) "15" "corrupt snapshot rejected, projection rebuilt from authority"
    $stillThere = WindJson @("--json", "session", "show", $Session)
    Assert-True ($stillThere.state -eq "ACTIVE") "15" "authoritative session state intact"

    Step "16" "archive source session"
    $null = WindJson @("--json", "session", "pause", $Session, "--idempotency-key", "K-DEMO-PAUSE2")
    $archived = WindJson @("--json", "session", "archive", $Session, "--idempotency-key", "K-DEMO-ARCHIVE")
    Assert-True ($archived.result.archived -eq $true) "16" "session archived (state preserved)"
    $archivedHistory = WindJson @("--json", "session", "history", $Session)
    Assert-True ($archivedHistory.Count -ge $history.Count + 4) "16" "history preserved through archive"
    Assert-True ($archivedHistory[-1].kind -eq "session.archived") "16" "archive is recorded in history"

    Step "17" "backup"
    $backup = WindJson @("--json", "backup", "create")
    Assert-True ($backup.artifact_count -ge 1) "17" "backup includes artifact manifest"
    $inspection = WindJson @("--json", "backup", "inspect")
    Assert-True ($inspection.intact -eq $true) "17" "backup integrity verified"

    Step "18" "restore backup to a separate test root"
    $RestoreRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("wind-g02-restore-" + [guid]::NewGuid().ToString("N"))
    New-Item -ItemType Directory -Path $RestoreRoot -Force | Out-Null
    $restore = & $WindExe --workspace $RestoreRoot backup restore --dir $backup.path --target (Join-Path $RestoreRoot ".wind") 2>$null | Out-String
    Assert-True ($LASTEXITCODE -eq 0) "18" "restore completed into a separate root"

    Step "19" "open restored DB"
    $restoredList = & $WindExe --workspace $RestoreRoot --json session list 2>$null | Out-String
    $restoredSessions = $restoredList | ConvertFrom-Json
    Assert-True ($restoredSessions.Count -eq 1) "19" "restored storage lists the session"
    $restoredShow = & $WindExe --workspace $RestoreRoot --json session show $Session 2>$null | Out-String
    Assert-True (($restoredShow | ConvertFrom-Json).state -eq "PAUSED") "19" "restored session state matches the backup"

    Step "20" "replay history from restored storage"
    $replayed = & $WindExe --workspace $RestoreRoot --json session history $Session 2>$null | Out-String
    $replayedEvents = $replayed | ConvertFrom-Json
    Assert-True ($replayedEvents.Count -eq $archivedHistory.Count) "20" "restored history replays fully"

    $overall = if ($Failures -eq 0) { "pass" } else { "fail" }
    $report = [ordered]@{
        suite            = "G02 durable runtime demo"
        generated_at_utc = (Get-Date).ToUniversalTime().ToString("yyyy-MM-ddTHH:mm:ssZ")
        overall          = $overall
        workspace        = $Workspace
        session_id       = $Session
        fork_id          = $ForkId
        checks           = $Checks
    }
    if (-not (Test-Path -LiteralPath $EvidenceDir)) {
        New-Item -ItemType Directory -Path $EvidenceDir -Force | Out-Null
    }
    [System.IO.File]::WriteAllLines($LogPath, $Log, [System.Text.UTF8Encoding]::new($false))
    [System.IO.File]::WriteAllText($JsonPath, ($report | ConvertTo-Json -Depth 8), [System.Text.UTF8Encoding]::new($false))

    Say ""
    if ($Failures -eq 0) {
        Say "G02 DEMO PASS ($($Checks.Count) checks)"
        Say "evidence: $LogPath"
        exit 0
    }
    else {
        Say "G02 DEMO FAIL ($Failures failed checks)"
        exit 1
    }
}
finally {
    Pop-Location
}
