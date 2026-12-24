param(
  [int]$Iterations = 30
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Get-Percentile {
  param([double[]]$Values, [double]$Percent)
  $sorted = $Values | Sort-Object
  $rank = [Math]::Ceiling(($Percent / 100.0) * $sorted.Count) - 1
  if ($rank -lt 0) { $rank = 0 }
  if ($rank -ge $sorted.Count) { $rank = $sorted.Count - 1 }
  return [Math]::Round($sorted[$rank], 2)
}

function Invoke-HookOnce {
  param(
    [string]$Exe,
    [string]$HomeDir,
    [string]$WorkDir,
    [string]$Payload
  )
  $psi = [System.Diagnostics.ProcessStartInfo]::new()
  $psi.FileName = $Exe
  $psi.Arguments = "hook"
  $psi.WorkingDirectory = $WorkDir
  $psi.UseShellExecute = $false
  $psi.RedirectStandardInput = $true
  $psi.RedirectStandardOutput = $true
  $psi.RedirectStandardError = $true
  $psi.StandardInputEncoding = [System.Text.UTF8Encoding]::new($false)
  $psi.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
  $psi.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
  $psi.Environment["USERPROFILE"] = $HomeDir
  $psi.Environment["HOME"] = $HomeDir

  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $proc = [System.Diagnostics.Process]::Start($psi)
  $proc.StandardInput.Write($Payload)
  $proc.StandardInput.Close()
  $stdout = $proc.StandardOutput.ReadToEnd()
  $stderr = $proc.StandardError.ReadToEnd()
  if (-not $proc.WaitForExit(10000)) {
    $proc.Kill()
    throw "hook timed out"
  }
  $sw.Stop()
  if ($proc.ExitCode -ne 0) {
    throw "hook failed ($($proc.ExitCode)): $stderr"
  }
  $bytes = [System.Text.Encoding]::UTF8.GetByteCount($stdout.Trim())
  return [pscustomobject]@{
    Ms    = $sw.Elapsed.TotalMilliseconds
    Bytes = $bytes
  }
}

$repoRoot = (Get-Location).Path
$exe = Join-Path $repoRoot "target\release\cuenib.exe"
if (-not (Test-Path -LiteralPath $exe)) {
  throw "Release binary not found at $exe. Run cargo build --release --locked first."
}

$tempBase = Join-Path ([System.IO.Path]::GetTempPath()) ("cuenib-bench-" + [System.Guid]::NewGuid().ToString("N"))
$homeDir = Join-Path $tempBase "home"
$wsDir = Join-Path $tempBase "ws"
$globalDir = Join-Path $homeDir ".gemini\cuenib\global"

try {
  New-Item -ItemType Directory -Force -Path $homeDir, $wsDir, $globalDir | Out-Null
  Set-Content -LiteralPath (Join-Path $homeDir ".gemini\cuenib\cuenib.root.json") -Value '{"format":"cuenib","version":1}' -Encoding utf8NoBOM

  for ($i = 1; $i -le 20; $i++) {
    $id = "sample-$('{0:D2}' -f $i)"
    $body = "---`nname: `"Sample $i`"`ndescription: `"Synthetic convention $i for hook latency benchmarking.`"`n---`n`nDetail line $i.`n"
    Set-Content -LiteralPath (Join-Path $globalDir "$id.md") -Value $body -Encoding utf8NoBOM
  }

  # Warm up once
  $warmPayload = @{ hookEventName = "PreInvocation"; conversationId = "warm"; workspacePaths = @($wsDir); invocationNum = 0 } | ConvertTo-Json -Compress
  $null = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $warmPayload

  # 1. Cold start (fresh session each run)
  $coldMs = @()
  $coldBytes = @()
  for ($i = 0; $i -lt $Iterations; $i++) {
    $p = @{ hookEventName = "PreInvocation"; conversationId = "cold-$i"; workspacePaths = @($wsDir); invocationNum = 0 } | ConvertTo-Json -Compress
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $p
    $coldMs += $r.Ms
    $coldBytes += $r.Bytes
  }

  # 2. Unchanged inv=0
  $unch0Ms = @()
  $unch0Bytes = @()
  $steadyPayload0 = @{ hookEventName = "PreInvocation"; conversationId = "steady"; workspacePaths = @($wsDir); invocationNum = 0 } | ConvertTo-Json -Compress
  $null = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $steadyPayload0
  for ($i = 0; $i -lt $Iterations; $i++) {
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $steadyPayload0
    $unch0Ms += $r.Ms
    $unch0Bytes += $r.Bytes
  }

  # 3. Unchanged inv=1
  $unch1Ms = @()
  $unch1Bytes = @()
  $steadyPayload1 = @{ hookEventName = "PreInvocation"; conversationId = "steady"; workspacePaths = @($wsDir); invocationNum = 1 } | ConvertTo-Json -Compress
  for ($i = 0; $i -lt $Iterations; $i++) {
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $steadyPayload1
    $unch1Ms += $r.Ms
    $unch1Bytes += $r.Bytes
  }

  # 4. Incremental change (1 entry modified per run)
  $incMs = @()
  $incBytes = @()
  $targetFile = Join-Path $globalDir "sample-01.md"
  for ($i = 0; $i -lt $Iterations; $i++) {
    $body = "---`nname: `"Sample 1`"`ndescription: `"Updated convention rev $i.`"`n---`n`nDetail updated $i.`n"
    Set-Content -LiteralPath $targetFile -Value $body -Encoding utf8NoBOM
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $steadyPayload0
    $incMs += $r.Ms
    $incBytes += $r.Bytes
  }

  $exeInfo = Get-Item -LiteralPath $exe
  $os = [System.Environment]::OSVersion.VersionString
  $cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1 -ExpandProperty Name).Trim()
  $rustc = (& rustc --version).Trim()

  Write-Host "=== Cuenib Hook Benchmark (n=$Iterations per category, 20 synthetic memories) ==="
  Write-Host "OS: $os"
  Write-Host "CPU: $cpu"
  Write-Host "Rust: $rustc"
  Write-Host "Binary: $($exeInfo.Length) bytes"
  Write-Host ""
  Write-Host ("{0,-22} {1,10} {2,10} {3,14}" -f "Category", "P50 (ms)", "P95 (ms)", "Avg UTF-8 B")
  Write-Host ("{0,-22} {1,10} {2,10} {3,14}" -f "cold-start (inv=0)", (Get-Percentile $coldMs 50), (Get-Percentile $coldMs 95), [Math]::Round(($coldBytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-22} {1,10} {2,10} {3,14}" -f "unchanged (inv=0)", (Get-Percentile $unch0Ms 50), (Get-Percentile $unch0Ms 95), [Math]::Round(($unch0Bytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-22} {1,10} {2,10} {3,14}" -f "unchanged (inv=1)", (Get-Percentile $unch1Ms 50), (Get-Percentile $unch1Ms 95), [Math]::Round(($unch1Bytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-22} {1,10} {2,10} {3,14}" -f "incremental (inv=0)", (Get-Percentile $incMs 50), (Get-Percentile $incMs 95), [Math]::Round(($incBytes | Measure-Object -Average).Average, 1))
} finally {
  if (Test-Path -LiteralPath $tempBase) {
    Remove-Item -LiteralPath $tempBase -Recurse -Force -ErrorAction SilentlyContinue
  }
}
