<#
.SYNOPSIS
  WSL2 上で AI on Stage ホスティング版検証サーバーを 1 コマンドで起動・状態確認・停止する補助スクリプト。

.EXAMPLE
  .\scripts\selfhost-dev.ps1 start
  .\scripts\selfhost-dev.ps1 start -Rebuild
  .\scripts\selfhost-dev.ps1 status
  .\scripts\selfhost-dev.ps1 stop
  .\scripts\selfhost-dev.ps1 stop -Clean
#>
param(
  [Parameter(Mandatory = $true, Position = 0)]
  [ValidateSet("start", "stop", "status")]
  [string]$Action,

  [int]$Port = 18090,
  [string]$Distro = "Ubuntu",
  [string]$DataDir = "/tmp/aionstage-selfhost-verify",
  [string]$TargetDir = "/tmp/stage-selfhost-wsl-target",
  [switch]$Rebuild,
  [switch]$Clean
)

$ErrorActionPreference = "Stop"

$repoWin = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$drive = $repoWin.Substring(0, 1).ToLowerInvariant()
$rest = $repoWin.Substring(2).Replace("\", "/")
$repoWsl = "/mnt/$drive$rest"
$binWsl = "$TargetDir/debug/stage-selfhost"
$logWsl = "/tmp/aionstage-selfhost-dev-$Port.log"
$pidWsl = "/tmp/aionstage-selfhost-dev-$Port.pid"

function Test-ServerReady([int]$CheckPort) {
  try {
    $code = curl.exe -s -o NUL -w "%{http_code}" "http://127.0.0.1:$CheckPort/admin"
    return ($code -eq "200")
  } catch {
    return $false
  }
}

if ($Action -eq "status") {
  $ready = Test-ServerReady $Port
  if ($ready) {
    Write-Host "[RUNNING] http://127.0.0.1:$Port/admin (HTTP 200)" -ForegroundColor Green
  } else {
    Write-Host "[STOPPED] 127.0.0.1:$Port は応答していません" -ForegroundColor Yellow
  }
  wsl.exe -d $Distro -- bash -lc "ss -ltn | grep -E ':$Port\b' || true; if [ -f '$logWsl' ]; then echo '--- recent log ---'; tail -n 10 '$logWsl'; fi"
  exit 0
}

if ($Action -eq "stop") {
  Write-Host "WSL2 検証サーバー（ポート $Port）を停止しています..."
  $stopCmd = @"
if [ -f '$pidWsl' ]; then
  pid=`$(cat '$pidWsl' 2>/dev/null || true)
  if [ -n "`$pid" ]; then kill "`$pid" 2>/dev/null || true; fi
  rm -f '$pidWsl'
fi
pkill -f '$binWsl' 2>/dev/null || true
sleep 0.3
ss -ltn | grep -E ':$Port\b' || echo 'stopped'
"@
  $stopCmd = ($stopCmd -replace "`r`n", "`n")
  wsl.exe -d $Distro -- bash -lc $stopCmd
  if ($Clean) {
    Write-Host "一時データ（$DataDir）とログを削除しています..."
    wsl.exe -d $Distro -- bash -lc "rm -rf '$DataDir' '$logWsl' '$pidWsl'"
  }
  Write-Host "停止完了。" -ForegroundColor Green
  exit 0
}

# Action -eq "start"
if (Test-ServerReady $Port) {
  Write-Host "すでにポート $Port で起動中です。再起動する場合は先に stop を実行してください。" -ForegroundColor Yellow
  Write-Host "  .\scripts\selfhost-dev.ps1 stop"
  exit 0
}

$distWebIndex = Join-Path $repoWin "dist-web\index.html"
if ($Rebuild -or -not (Test-Path $distWebIndex)) {
  Write-Host "[1/3] Web フロントエンドをビルドしています (npm run build:web)..."
  Push-Location $repoWin
  try {
    npm.cmd run build:web
    if ($LASTEXITCODE -ne 0) { throw "npm run build:web に失敗しました" }
  } finally {
    Pop-Location
  }
}

$hasBin = (wsl.exe -d $Distro -- bash -lc "test -x '$binWsl' && echo yes || echo no").Trim()
if ($Rebuild -or $hasBin -ne "yes") {
  Write-Host "[2/3] WSL2 用 stage-selfhost バイナリをビルドしています..."
  wsl.exe -d $Distro -- bash -lc "cd '$repoWsl' && CARGO_TARGET_DIR='$TargetDir' cargo build --locked -p stage-selfhost"
  if ($LASTEXITCODE -ne 0) { throw "cargo build -p stage-selfhost に失敗しました" }
}

$secPw = Read-Host -Prompt "検証用 管理者パスワードを入力してください" -AsSecureString
$bstr = [System.Runtime.InteropServices.Marshal]::SecureStringToBSTR($secPw)
try {
  $plainPw = [System.Runtime.InteropServices.Marshal]::PtrToStringAuto($bstr)
} finally {
  [System.Runtime.InteropServices.Marshal]::ZeroFreeBSTR($bstr)
}
if ([string]::IsNullOrWhiteSpace($plainPw)) {
  throw "管理者パスワードが空のため中止しました。"
}

Write-Host "[3/3] WSL2 で stage-selfhost を起動しています (127.0.0.1:$Port)..."
$pwB64 = [Convert]::ToBase64String([System.Text.Encoding]::UTF8.GetBytes($plainPw))
$plainPw = $null

$launchCmd = @"
set -eu
umask 077
mkdir -p '$DataDir'
AI_ON_STAGE_ADMIN_PASSWORD=`$(tr -d '\r\n' | base64 -d)
export STAGE_BIND='127.0.0.1:$Port'
export STAGE_DATA='$DataDir'
export STAGE_WEB='$repoWsl/dist-web'
export AI_ON_STAGE_ADMIN_PASSWORD
nohup '$binWsl' > '$logWsl' 2>&1 < /dev/null &
echo `$! > '$pidWsl'
"@
$launchCmd = $launchCmd -replace "`r`n", "`n"
$pwB64 | wsl.exe -d $Distro -- bash -lc $launchCmd
$pwB64 = $null
if ($LASTEXITCODE -ne 0) { throw "WSL2 サーバーの起動コマンドに失敗しました" }

$ok = $false
for ($i = 0; $i -lt 20; $i++) {
  if (Test-ServerReady $Port) {
    $ok = $true
    break
  }
  Start-Sleep -Milliseconds 300
}

if (-not $ok) {
  Write-Host "起動確認がタイムアウトしました。ログを確認してください:" -ForegroundColor Red
  wsl.exe -d $Distro -- bash -lc "tail -n 20 '$logWsl' 2>/dev/null || true"
  exit 1
}

Write-Host ""
Write-Host "起動完了！" -ForegroundColor Green
Write-Host "  管理画面 (PC): http://127.0.0.1:$Port/admin"
Write-Host "  停止コマンド : .\scripts\selfhost-dev.ps1 stop"
Write-Host "  状態確認     : .\scripts\selfhost-dev.ps1 status"
