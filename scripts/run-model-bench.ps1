<#
.SYNOPSIS
    Chạy benchmark với một model thật, rồi in ra xem con số có nghĩa là gì.

.DESCRIPTION
    Roadmap P1.5 đòi đo baseline agent X. Mọi artifact trong evidence/ tới giờ
    đều là `local_deterministic_pass_rate`, tức chạy `cargo test` — không phải
    model measurement. Không có artifact nào có `is_model_measurement = true`.

    Script này gói đúng một lệnh mà không có tài liệu nào ghi lại, và -- quan
    trọng hơn -- in ra chính artifact đó sau khi chạy, để không ai nhầm `1.0`
    của adapters với kết quả của model.

    Credential ĐƯỢC ĐỌC TỪ BIẾN MÔI TRƯỜNG, KHÔNG BAO GIỜ GHI RA ĐĨA:
      kira / kiraai -> $env:KIRAAI_API_KEY
      openrouter    -> $env:OPENROUTER_API_KEY

    `$env:KIRA_API_KEY` là tên ĐÃ BỊ LOẠI (đo được HTTP 401). Script sẽ báo
    nếu thấy nó được đặt, vì đặt nhầm tên là cách âm thầm tốn tiền.

.PARAMETER Provider
    kira (mặc định), kiraai, hoặc openrouter.

.PARAMETER Model
    Tên model theo catalog, ví dụ mimo-v2.6-flash.

.PARAMETER Arm
    Nhãn arm. Hai run khác arm KHÔNG được gộp — đó là lý do --arm bắt buộc.

.EXAMPLE
    $env:KIRAAI_API_KEY = "..."
    .\scripts\run-model-bench.ps1
#>
[CmdletBinding()]
param(
    [string]$Provider = "kira",
    [string]$Model    = "mimo-v2.6-flash",
    [string]$Arm      = "model-kira-mimo",
    [string]$Out      = "evidence\bench_phase1\model_run1.json"
)

$ErrorActionPreference = "Stop"

# --- 1. credential: tồn tại không, và đúng tên không -----------------------
$envVar = switch ($Provider.ToLower()) {
    "kira"      { "KIRAAI_API_KEY" }
    "kiraai"    { "KIRAAI_API_KEY" }
    "openrouter" { "OPENROUTER_API_KEY" }
    default     { $null }
}

if (-not $envVar) {
    Write-Output "Khong ro provider '$Provider'. Chay duoc: kira, kiraai, openrouter."
    exit 2
}

if ($env:KIRA_API_KEY -and -not $env:KIRAAI_API_KEY) {
    # TEN bien phai la chuoi, khong phai bien. Hai lan sua truoc day deu ro
    # key: mot lan viet `$env:KIRA_API_KEY` trong double-quote, PowerShell noi
    # suy ra GIA TRI; lan sau bo them dau nhay don, nhung dau nhay don BEN
    # TRONG chuoi double-quote van bi noi suy. Toan tu -f la cach khong con
    # mo ho: duoi ben phai la literal, khong co noi suy nao chay o giua.
    Write-Output ("::warning title=bench::BAN DANG DAT '{0}' -- day la ten da bi loai (do duoc HTTP 401). Script nay doc '{1}'. Hay xoa '{0}' de tranh hiem." -f '$env:KIRA_API_KEY', $envVar)
}

if (-not (Test-Path "env:$envVar") -or [string]::IsNullOrWhiteSpace((Get-Item "env:$envVar").Value)) {
    Write-Output "Thieu credential. Hay dat bien moi truong $envVar TRUOC khi chay:"
    Write-Output ""
    Write-Output "    `$env:$envVar = '<key>'"
    Write-Output ""
    Write-Output "Gia tri khong duoc ghi ra file, khong duoc commit, khong duoc in."
    exit 3
}

# --- 2. interpreter --------------------------------------------------------
$python = Join-Path $PSScriptRoot "..\.venv\Scripts\python.exe"
if (-not (Test-Path $python)) {
    Write-Output "Khong tim thay $python. Bootstrap truoc: .\scripts\bootstrap.ps1"
    exit 4
}
$harness = Join-Path $PSScriptRoot "..\evaluation\bench\run_bench.py"
$agent   = Join-Path $PSScriptRoot "..\evaluation\bench\runner\agent_runner.py"

# --- 3. chay ---------------------------------------------------------------
# $env:PYTHONIOENCODING vi duoi day la fix Windows: stdout default la cp1252
# nen mot task co dau tieng Viet se lam crash harness truoc khi ghi artifact.
$env:PYTHONIOENCODING = "utf-8"

Write-Output "provider=$Provider model=$Model arm=$Arm"
Write-Output "out=$Out"
Write-Output "Credential: bien $envVar co mat, gia tri khong duoc in."
Write-Output ""

& $python $harness `
    --arm $Arm `
    --provider $Provider `
    --model $Model `
    --agent-cmd "`"$python`" `"$agent`"" `
    --out $Out
$rc = $LASTEXITCODE

Write-Output ""
Write-Output "=== harness exit=$rc ==="

# --- 4. doc artifact -------------------------------------------------------
if (-not (Test-Path $Out)) {
    Write-Output "Khong co artifact tai $Out. KHONG co so nao duoc do -- day la 0-empty, khong phai 0."
    exit $rc
}

$report = Get-Content $Out -Raw | ConvertFrom-Json
$agent_ = $report.agent

Write-Output ""
Write-Output "=== artifact $Out ==="
Write-Output ("  status              : {0}" -f $report.status)
Write-Output ("  score               : {0}" -f $agent_.score)
Write-Output ("  score_kind          : {0}" -f $agent_.score_kind)
Write-Output ("  is_model_measurement: {0}" -f $agent_.is_model_measurement)
Write-Output ("  arm                 : {0}" -f $report.arm)
Write-Output ("  tasks measured      : {0}" -f $agent_.tasks_measured)

if ($agent_.provider_calls_made -ne $null) {
    Write-Output ("  provider_calls_made : {0}" -f $agent_.provider_calls_made)
}

# provider_calls_made dem VERDICT doc duoc, khong phai so request HTTP thuc.
# Roadmap P1.5 yeu cau "actual model_request_count" -- day la hai thu khac nhau
# va khong duoc substitute cho nhau.
$perTask = $agent_.per_task
if ($perTask) {
    $pass = @($perTask | Where-Object { $_.passed -eq $true }).Count
    $fail = @($perTask | Where-Object { $_.passed -eq $false }).Count
    $err  = @($perTask | Where-Object { $_.status -and $_.status -ne "PASS" -and $_.status -ne "FAIL" }).Count
    Write-Output ("  PASS/FAIL/ERROR     : {0}/{1}/{2}" -f $pass, $fail, $err)
    Write-Output ""
    Write-Output "  Task FAIL (doc lai de biet model sai o dau):"
    foreach ($t in @($perTask | Where-Object { $_.passed -ne $true })) {
        $reason = $t.reason
        if (-not $reason) { $reason = $t.status }
        Write-Output ("    {0,-22} {1}" -f $t.task_id, $reason)
    }
}

Write-Output ""
if ($agent_.is_model_measurement -eq $true) {
    Write-Output "DAY LA MODEL MEASUREMENT. So nay co y nghia cho P1.5."
    Write-Output "Nhung chua duong '>80%': can repeat protocol (it nhat 3 run cung arm) va agreement gate."
}
else {
    Write-Output "KHONG PHAI MODEL MEASUREMENT -- score_kind la '$($agent_.score_kind)'."
    Write-Output "Day la diem cua lenh adapters_runner, khong phai cua model. Khong trich X tu day."
}

exit $rc
