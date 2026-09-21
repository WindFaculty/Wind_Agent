<#
.SYNOPSIS
    Background suite runner for WindAgent acceptance evidence (P00 Â§2.4).

.DESCRIPTION
    Runs a command detached from the calling shell, records PID, stage,
    heartbeat, stdout/stderr and the exit code under a run directory, and can be
    polled without killing the suite when one tool call times out. When the
    per-category deadline is reached, the runner collects diagnostics (process
    tree, log tails) and then terminates the whole process tree; the verdict is
    TIMEOUT, never PASS.

    Deadlines come from config/test-deadlines.json unless -TimeoutSeconds is
    given. Compile time is tracked separately from test execution by the caller
    through -Stage (the stage label is stored in state.json and refreshed by
    wait/status).

.PARAMETER Action
    start   - launch the command in the background
    status  - print one JSON status snapshot (does not kill anything)
    wait    - poll until terminal or until this invocation's -WaitSeconds ends;
              enforces the deadline and terminates the process tree on timeout
    stop    - terminate the process tree now (verdict STOPPED)
    ignored - list ignored tests for the workspace

.EXAMPLE
    scripts/runner.ps1 -Action start -Name full-suite -Command "cargo test --workspace --locked --all-features" -Category unit
    scripts/runner.ps1 -Action wait -Name full-suite -WaitSeconds 100
    scripts/runner.ps1 -Action status -Name full-suite
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory = $true)]
    [ValidateSet('start', 'status', 'wait', 'stop', 'ignored')]
    [string]$Action,

    [string]$Name = 'suite',
    [string]$Command,
    [string]$WorkDir = (Get-Location).Path,
    [string]$RunRoot = 'artifacts/product-completion/P00/runner',
    [ValidateSet('build', 'unit', 'contract', 'e2e', 'process', 'native', 'live', 'editor', 'soak', 'default')]
    [string]$Category = 'default',
    [int]$TimeoutSeconds = 0,
    [int]$PollSeconds = 5,
    [int]$WaitSeconds = 110,
    [string]$Stage = 'running',
    [switch]$Force
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

$Root = Split-Path -Parent $PSScriptRoot
if (-not [System.IO.Path]::IsPathRooted($RunRoot)) {
    $RunRoot = Join-Path $Root $RunRoot
}

function Get-DeadlineSeconds([string]$category, [int]$explicit) {
    if ($explicit -gt 0) { return $explicit }
    $configPath = Join-Path $Root 'config/test-deadlines.json'
    if (Test-Path -LiteralPath $configPath) {
        $config = Get-Content -LiteralPath $configPath -Raw | ConvertFrom-Json
        $value = $config.categories.$category
        if ($null -ne $value) { return [int]$value }
        if ($null -ne $config.categories.default) { return [int]$config.categories.default }
    }
    return 1800
}

function Get-RunDir([string]$name) {
    return (Join-Path $RunRoot $name)
}

function Read-State([string]$runDir) {
    $statePath = Join-Path $runDir 'state.json'
    if (-not (Test-Path -LiteralPath $statePath)) { return $null }
    return (Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json)
}

function Write-State([string]$runDir, $state) {
    $statePath = Join-Path $runDir 'state.json'
    $json = $state | ConvertTo-Json -Depth 8
    [System.IO.File]::WriteAllText($statePath, $json, [System.Text.UTF8Encoding]::new($false))
}

function Get-ProcessTree([int]$processId) {
    $all = @(Get-CimInstance Win32_Process -ErrorAction SilentlyContinue |
        Select-Object ProcessId, ParentProcessId, Name, CommandLine)
    $tree = New-Object System.Collections.Generic.List[object]
    $queue = New-Object System.Collections.Generic.Queue[int]
    $queue.Enqueue($processId)
    $seen = @{}
    while ($queue.Count -gt 0) {
        $current = $queue.Dequeue()
        if ($seen.ContainsKey($current)) { continue }
        $seen[$current] = $true
        $node = $all | Where-Object { $_.ProcessId -eq $current } | Select-Object -First 1
        if ($null -ne $node) {
            $tree.Add([ordered]@{
                    pid         = [int]$node.ProcessId
                    parent_pid  = [int]$node.ParentProcessId
                    name        = $node.Name
                    command_line = $node.CommandLine
                }) | Out-Null
        }
        foreach ($child in $all | Where-Object { $_.ParentProcessId -eq $current }) {
            $queue.Enqueue([int]$child.ProcessId)
        }
    }
    return $tree
}

function Get-ProcessAlive([int]$processId) {
    $process = Get-Process -Id $processId -ErrorAction SilentlyContinue
    return ($null -ne $process)
}

function Get-Status([string]$runDir, [switch]$RefreshHeartbeat) {
    $state = Read-State $runDir
    if ($null -eq $state) { throw "no runner state at $runDir" }

    $exitCodePath = Join-Path $runDir 'exitcode.txt'
    $now = (Get-Date).ToUniversalTime().ToString('o')
    $exitRaw = if (Test-Path -LiteralPath $exitCodePath) { Get-Content -LiteralPath $exitCodePath -Raw } else { $null }
    if ($null -ne $exitRaw -and -not [string]::IsNullOrWhiteSpace($exitRaw)) {
        if ($state.status -eq 'RUNNING') {
            $raw = $exitRaw.Trim()
            $code = 0
            if ([int]::TryParse($raw, [ref]$code)) {
                $state.exit_code = $code
                $state.status = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
            } else {
                $state.status = 'FAIL'
            }
            $state.finished_utc = $now
            Write-State $runDir $state
        }
    } elseif (-not (Get-ProcessAlive ([int]$state.pid))) {
        if ($state.status -eq 'RUNNING') {
            $state.status = 'FAIL'
            $state | Add-Member -NotePropertyName failure_reason -NotePropertyValue 'process exited without writing an exit code' -Force
            $state.finished_utc = $now
            Write-State $runDir $state
        }
    } elseif ($RefreshHeartbeat) {
        $state.heartbeat_utc = $now
        $state.stage = $Stage
        Write-State $runDir $state
    }

    $stdoutPath = Join-Path $runDir 'stdout.log'
    $stderrPath = Join-Path $runDir 'stderr.log'
    $state | Add-Member -NotePropertyName stdout_bytes -NotePropertyValue $(if (Test-Path -LiteralPath $stdoutPath) { (Get-Item -LiteralPath $stdoutPath).Length } else { 0 }) -Force
    $state | Add-Member -NotePropertyName stderr_bytes -NotePropertyValue $(if (Test-Path -LiteralPath $stderrPath) { (Get-Item -LiteralPath $stderrPath).Length } else { 0 }) -Force
    $deadline = ([datetimeoffset]::Parse($state.deadline_utc)).UtcDateTime
    $state | Add-Member -NotePropertyName deadline_passed -NotePropertyValue ([bool]((Get-Date).ToUniversalTime() -gt $deadline)) -Force
    return $state
}

function Stop-Tree([string]$runDir, [string]$verdict) {
    $state = Read-State $runDir
    $treePath = Join-Path $runDir 'process-tree.txt'
    $tree = Get-ProcessTree ([int]$state.pid)
    $lines = @("captured_utc=$((Get-Date).ToUniversalTime().ToString('o'))", "root_pid=$($state.pid)")
    foreach ($node in $tree) {
        $lines += ("pid={0} parent={1} name={2} cmd={3}" -f $node.pid, $node.parent_pid, $node.name, $node.command_line)
    }
    $lines | Out-File -Encoding utf8 $treePath

    # Log tails for diagnostics before termination.
    foreach ($logName in @('stdout.log', 'stderr.log')) {
        $logPath = Join-Path $runDir $logName
        if (Test-Path -LiteralPath $logPath) {
            $tail = Get-Content -LiteralPath $logPath -Tail 40 -ErrorAction SilentlyContinue
            $tail | Out-File -Encoding utf8 (Join-Path $runDir "$logName.tail.txt")
        }
    }

    if (Get-ProcessAlive ([int]$state.pid)) {
        & taskkill /PID $state.pid /T /F 2>&1 | Out-Null
        Start-Sleep -Milliseconds 500
    }
    $state.status = $verdict
    $state.finished_utc = (Get-Date).ToUniversalTime().ToString('o')
    $reason = if ($verdict -eq 'TIMEOUT') { 'deadline reached; process tree terminated' } else { 'stopped by request' }
    $state | Add-Member -NotePropertyName failure_reason -NotePropertyValue $reason -Force
    $state | Add-Member -NotePropertyName process_tree -NotePropertyValue $treePath -Force
    Write-State $runDir $state
    return $state
}

switch ($Action) {
    'start' {
        if ([string]::IsNullOrWhiteSpace($Command)) { throw "-Command is required for start" }
        $runDir = Get-RunDir $Name
        if (Test-Path -LiteralPath (Join-Path $runDir 'state.json')) {
            $existing = Read-State $runDir
            if ($existing.status -eq 'RUNNING' -and (Get-ProcessAlive ([int]$existing.pid)) -and -not $Force) {
                throw "runner '$Name' is already running (pid $($existing.pid)); use -Force to replace"
            }
        }
        New-Item -ItemType Directory -Force -Path $runDir | Out-Null
        Remove-Item -LiteralPath (Join-Path $runDir 'exitcode.txt') -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath (Join-Path $runDir 'stdout.log') -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath (Join-Path $runDir 'stderr.log') -ErrorAction SilentlyContinue

        $invokePath = Join-Path $runDir 'invoke.cmd'
        $invoke = @(
            '@echo off',
            "cd /d `"$WorkDir`"",
            "cmd /c $Command > `"$runDir\stdout.log`" 2> `"$runDir\stderr.log`"",
            'set RC=%ERRORLEVEL%',
            "echo %RC% > `"$runDir\exitcode.txt`"",
            'exit /b %RC%'
        ) -join "`r`n"
        [System.IO.File]::WriteAllText($invokePath, $invoke, [System.Text.ASCIIEncoding]::new())

        $timeout = Get-DeadlineSeconds $Category $TimeoutSeconds
        $started = (Get-Date).ToUniversalTime()
        # Win32_Process.Create detaches the suite from this shell: the caller's
        # handles are not inherited, so a tool-call timeout cannot kill it and a
        # poll is always a separate invocation.
        $created = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
            CommandLine = "cmd.exe /c `"$invokePath`""
        }
        if ($created.ReturnValue -ne 0) {
            throw "failed to start runner process (Win32_Process.Create returned $($created.ReturnValue))"
        }
        $childPid = [int]$created.ProcessId

        $state = [ordered]@{
            name          = $Name
            command       = $Command
            work_dir      = $WorkDir
            category      = $Category
            stage         = $Stage
            pid           = $childPid
            started_utc   = $started.ToString('o')
            deadline_utc  = $started.AddSeconds($timeout).ToString('o')
            timeout_seconds = $timeout
            heartbeat_utc = $started.ToString('o')
            status        = 'RUNNING'
            exit_code     = $null
            finished_utc  = $null
        }
        Write-State $runDir $state
        $state | ConvertTo-Json -Depth 6
    }
    'status' {
        $runDir = Get-RunDir $Name
        (Get-Status $runDir) | ConvertTo-Json -Depth 6
    }
    'wait' {
        $runDir = Get-RunDir $Name
        $state = Get-Status $runDir -RefreshHeartbeat
        $outerDeadline = (Get-Date).AddSeconds($WaitSeconds)
        while ($state.status -eq 'RUNNING') {
            if ($state.deadline_passed) {
                $state = Stop-Tree $runDir 'TIMEOUT'
                break
            }
            if ((Get-Date) -ge $outerDeadline) {
                # One tool call must not kill the suite: return and let the
                # caller poll again.
                $state | Add-Member -NotePropertyName wait_note -NotePropertyValue 'still running; poll again' -Force
                break
            }
            Start-Sleep -Seconds $PollSeconds
            $state = Get-Status $runDir -RefreshHeartbeat
        }
        $state | ConvertTo-Json -Depth 6
    }
    'stop' {
        $runDir = Get-RunDir $Name
        (Stop-Tree $runDir 'STOPPED') | ConvertTo-Json -Depth 6
    }
    'ignored' {
        $runDir = Get-RunDir $Name
        New-Item -ItemType Directory -Force -Path $runDir | Out-Null
        $previousEap = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        Push-Location $WorkDir
        try {
            $output = & cargo test --workspace --locked --all-features -- --ignored --list 2>&1
            $code = $LASTEXITCODE
        }
        finally {
            Pop-Location
            $ErrorActionPreference = $previousEap
        }
        $path = Join-Path $runDir 'ignored-tests.txt'
        $output | Out-File -Encoding utf8 $path
        $tests = @($output | Where-Object { $_ -match ': test$' })
        [ordered]@{
            path       = $path
            exit_code  = $code
            count      = $tests.Count
            tests      = $tests
        } | ConvertTo-Json -Depth 4
    }
}

