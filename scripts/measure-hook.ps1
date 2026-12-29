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
$globalDir = Join-Path $homeDir ".cuenib\global"

try {
  New-Item -ItemType Directory -Force -Path $homeDir, $wsDir, $globalDir | Out-Null
  Set-Content -LiteralPath (Join-Path $homeDir ".cuenib\cuenib.root.json") -Value '{"format":"cuenib","version":2}' -Encoding utf8NoBOM

  for ($i = 1; $i -le 20; $i++) {
    $id = "sample-$('{0:D2}' -f $i)"
    $body = "---`nname: `"$id`"`ndescription: `"Synthetic convention $i for hook latency benchmarking.`"`n---`n`nDetail line $i.`n"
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
    $body = "---`nname: `"sample-01`"`ndescription: `"Updated convention rev $i.`"`n---`n`nDetail updated $i.`n"
    Set-Content -LiteralPath $targetFile -Value $body -Encoding utf8NoBOM
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $steadyPayload0
    $incMs += $r.Ms
    $incBytes += $r.Bytes
  }

  # 5. Stop hook benchmarks (disabled, enabled noop, long history 1 MiB)
  $trShort = Join-Path $tempBase "tr-short.jsonl"
  $trLong = Join-Path $tempBase "tr-long.jsonl"
  Set-Content -LiteralPath $trShort -Value '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nhi\n</USER_REQUEST>"}' -Encoding utf8NoBOM
  $filler = ('{"step_index":0,"source":"MODEL","type":"PLANNER_RESPONSE","content":"' + ('x' * 200) + '"}' + "`n")
  $sb = [System.Text.StringBuilder]::new(1100000)
  for ($k = 0; $k -lt 4000; $k++) { [void]$sb.Append($filler) }
  [void]$sb.Append('{"step_index":4000,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nhi\n</USER_REQUEST>"}' + "`n")
  Set-Content -LiteralPath $trLong -Value $sb.ToString() -Encoding utf8NoBOM

  $stopDisabledMs = @()
  for ($i = 0; $i -lt $Iterations; $i++) {
    $p = @{ hookEventName = "Stop"; conversationId = "stop-dis-$i"; workspacePaths = @($wsDir); transcriptPath = $trShort; terminationReason = "NO_TOOL_CALL" } | ConvertTo-Json -Compress
    $r = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $p
    $stopDisabledMs += $r.Ms
  }

  # Enable pointing to an unused local loopback port (noop because below intervalTurns and no correction)
  Set-Content -LiteralPath (Join-Path $homeDir ".cuenib\config.json") -Value '{"extractor":{"enabled":true,"provider":"openai-chat","modelName":"bench","apiKey":"fake","url":"http://127.0.0.1:9","intervalTurns":64}}' -Encoding utf8NoBOM

  $stopNoopMs = @()
  $stopLongMs = @()
  for ($i = 0; $i -lt $Iterations; $i++) {
    $pPre = @{ hookEventName = "PreInvocation"; conversationId = "stop-noop-$i"; workspacePaths = @($wsDir); transcriptPath = $trShort; invocationNum = 0; initialNumSteps = 0; lastUserInput = "hi" } | ConvertTo-Json -Compress
    $null = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pPre
    $pStop = @{ hookEventName = "Stop"; conversationId = "stop-noop-$i"; workspacePaths = @($wsDir); transcriptPath = $trShort; terminationReason = "NO_TOOL_CALL" } | ConvertTo-Json -Compress
    $stopNoopMs += (Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pStop).Ms

    $pPreL = @{ hookEventName = "PreInvocation"; conversationId = "stop-long-$i"; workspacePaths = @($wsDir); transcriptPath = $trLong; invocationNum = 0; initialNumSteps = 4000; lastUserInput = "hi" } | ConvertTo-Json -Compress
    $null = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pPreL
    $pStopL = @{ hookEventName = "Stop"; conversationId = "stop-long-$i"; workspacePaths = @($wsDir); transcriptPath = $trLong; terminationReason = "NO_TOOL_CALL" } | ConvertTo-Json -Compress
    $stopLongMs += (Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pStopL).Ms
  }

  # 6. PostToolUse (disabled/enabled) and Stop enqueue benchmarks
  $postDisabledMs = @()
  $postEnabledMs = @()
  $stopEnqueueMs = @()
  $env:CUENIB_EXTRACTOR_IDLE_MS = "50"
  for ($i = 0; $i -lt $Iterations; $i++) {
    $pPost = @{ hookEventName = "PostToolUse"; conversationId = "pt-$i"; stepIdx = 2; toolCall = @{ id = "c1"; name = "run_command"; args = @{ CommandLine = "echo ok" } }; toolResult = "ok"; isError = $false } | ConvertTo-Json -Compress
    $postEnabledMs += (Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pPost).Ms

    $trEnq = Join-Path $tempBase "tr-enq-$i.jsonl"
    Set-Content -LiteralPath $trEnq -Value '{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","content":"<USER_REQUEST>\nhi\n</USER_REQUEST>"}' -Encoding utf8NoBOM
    $p0 = @{ hookEventName = "PreInvocation"; conversationId = "enq-$i"; workspacePaths = @($wsDir); transcriptPath = $trEnq; invocationNum = 0; lastUserInput = "hi" } | ConvertTo-Json -Compress
    $null = Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $p0
    Add-Content -LiteralPath $trEnq -Value '{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","content":"hello"}' -Encoding utf8NoBOM
    $pStopE = @{ hookEventName = "Stop"; conversationId = "enq-$i"; workspacePaths = @($wsDir); transcriptPath = $trEnq; terminationReason = "NO_TOOL_CALL" } | ConvertTo-Json -Compress
    $stopEnqueueMs += (Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pStopE).Ms
  }
  Remove-Item -LiteralPath (Join-Path $homeDir ".cuenib\config.json") -Force -ErrorAction SilentlyContinue
  for ($i = 0; $i -lt $Iterations; $i++) {
    $pPost = @{ hookEventName = "PostToolUse"; conversationId = "ptd-$i"; stepIdx = 2; toolCall = @{ id = "c1"; name = "run_command"; args = @{ CommandLine = "echo ok" } }; toolResult = "ok"; isError = $false } | ConvertTo-Json -Compress
    $postDisabledMs += (Invoke-HookOnce -Exe $exe -HomeDir $homeDir -WorkDir $wsDir -Payload $pPost).Ms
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
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "Category", "P50 (ms)", "P95 (ms)", "Avg UTF-8 B")
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "cold-start (inv=0)", (Get-Percentile $coldMs 50), (Get-Percentile $coldMs 95), [Math]::Round(($coldBytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "unchanged (inv=0)", (Get-Percentile $unch0Ms 50), (Get-Percentile $unch0Ms 95), [Math]::Round(($unch0Bytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "unchanged (inv=1)", (Get-Percentile $unch1Ms 50), (Get-Percentile $unch1Ms 95), [Math]::Round(($unch1Bytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "incremental (inv=0)", (Get-Percentile $incMs 50), (Get-Percentile $incMs 95), [Math]::Round(($incBytes | Measure-Object -Average).Average, 1))
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "stop-disabled", (Get-Percentile $stopDisabledMs 50), (Get-Percentile $stopDisabledMs 95), 2)
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "stop-enabled-noop", (Get-Percentile $stopNoopMs 50), (Get-Percentile $stopNoopMs 95), 2)
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "stop-long-history-1mb", (Get-Percentile $stopLongMs 50), (Get-Percentile $stopLongMs 95), 2)
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "post-tool-disabled", (Get-Percentile $postDisabledMs 50), (Get-Percentile $postDisabledMs 95), 2)
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "post-tool-enabled", (Get-Percentile $postEnabledMs 50), (Get-Percentile $postEnabledMs 95), 2)
  Write-Host ("{0,-24} {1,10} {2,10} {3,14}" -f "stop-enabled-enqueue", (Get-Percentile $stopEnqueueMs 50), (Get-Percentile $stopEnqueueMs 95), 2)
} finally {
  if (Test-Path -LiteralPath $tempBase) {
    Remove-Item -LiteralPath $tempBase -Recurse -Force -ErrorAction SilentlyContinue
  }
}
