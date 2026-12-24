param(
  [string]$PluginOut = "dist/plugin",
  [switch]$SkipCopy
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

function Assert-FilePresent {
  param([string]$Path, [string]$Label)
  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    throw "Missing required package file ($Label): $Path"
  }
  $item = Get-Item -LiteralPath $Path
  if ($item.Length -le 0) {
    throw "Required package file is empty ($Label): $Path"
  }
}

$repoRoot = (Get-Location).Path
$exeSource = Join-Path $repoRoot "target\release\cuenib.exe"
$pluginSrc = Join-Path $repoRoot "plugin"
$distDir = if ([System.IO.Path]::IsPathRooted($PluginOut)) { $PluginOut } else { Join-Path $repoRoot $PluginOut }

if (-not $SkipCopy) {
  Assert-FilePresent -Path $exeSource -Label "release binary"
  if (Test-Path -LiteralPath $distDir) {
    Remove-Item -LiteralPath $distDir -Recurse -Force
  }
  New-Item -ItemType Directory -Force -Path (Join-Path $distDir "bin") | Out-Null
  Copy-Item -Path (Join-Path $pluginSrc "*") -Destination $distDir -Recurse -Force
  Copy-Item -LiteralPath $exeSource -Destination (Join-Path $distDir "bin\cuenib.exe") -Force
}

Assert-FilePresent -Path (Join-Path $distDir "plugin.json") -Label "plugin manifest"
Assert-FilePresent -Path (Join-Path $distDir "hooks.json") -Label "hooks config"
Assert-FilePresent -Path (Join-Path $distDir "mcp_config.json") -Label "MCP config"
Assert-FilePresent -Path (Join-Path $distDir "rules\AGENTS.md") -Label "plugin rules"
Assert-FilePresent -Path (Join-Path $distDir "bin\cuenib.exe") -Label "plugin executable"

$mcpCfg = Get-Content -LiteralPath (Join-Path $distDir "mcp_config.json") -Raw | ConvertFrom-Json
$server = $mcpCfg.mcpServers.cuenib
if ($server.command -ne "./bin/cuenib.exe") {
  throw "mcp_config.json command must be './bin/cuenib.exe', got '$($server.command)'"
}
if ($server.cwd -ne '${PLUGIN_ROOT}') {
  throw "mcp_config.json cwd must be '`${PLUGIN_ROOT}', got '$($server.cwd)'"
}

$tempBase = Join-Path ([System.IO.Path]::GetTempPath()) ("cuenib 验包 测试\" + [System.Guid]::NewGuid().ToString("N"))
$stagedPlugin = Join-Path $tempBase "plugin"
$tempHome = Join-Path $tempBase "home"
$tempWorkspace = Join-Path $tempBase "workspace 项目"

try {
  New-Item -ItemType Directory -Force -Path $stagedPlugin, $tempHome, $tempWorkspace | Out-Null
  Copy-Item -Path (Join-Path $distDir "*") -Destination $stagedPlugin -Recurse -Force

  $stagedExe = Join-Path $stagedPlugin "bin\cuenib.exe"
  Assert-FilePresent -Path $stagedExe -Label "staged executable"

  $envOldUser = $env:USERPROFILE
  $envOldHome = $env:HOME
  $env:USERPROFILE = $tempHome
  $env:HOME = $tempHome

  try {
    $sessionId = "smoke-session-1"

    # 1. PreToolUse hook smoke test from plugin root
    $hookReq = @{
      hookEventName  = "PreToolUse"
      conversationId = $sessionId
      workspacePaths = @($tempWorkspace)
      cwd            = $tempWorkspace
      toolCall       = @{
        id   = "smoke-call-1"
        name = "memory_list"
        args = @{}
      }
    } | ConvertTo-Json -Compress -Depth 6

    $psiHook = [System.Diagnostics.ProcessStartInfo]::new()
    $psiHook.FileName = $stagedExe
    $psiHook.Arguments = "hook"
    $psiHook.WorkingDirectory = $stagedPlugin
    $psiHook.UseShellExecute = $false
    $psiHook.RedirectStandardInput = $true
    $psiHook.RedirectStandardOutput = $true
    $psiHook.RedirectStandardError = $true
    $psiHook.StandardInputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiHook.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiHook.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiHook.Environment["USERPROFILE"] = $tempHome
    $psiHook.Environment["HOME"] = $tempHome

    $procHook = [System.Diagnostics.Process]::Start($psiHook)
    $procHook.StandardInput.Write($hookReq)
    $procHook.StandardInput.Close()
    $hookOut = $procHook.StandardOutput.ReadToEnd()
    $hookErr = $procHook.StandardError.ReadToEnd()
    if (-not $procHook.WaitForExit(10000)) {
      $procHook.Kill()
      throw "Hook smoke test timed out"
    }
    if ($procHook.ExitCode -ne 0) {
      throw "Hook smoke test failed with exit $($procHook.ExitCode): $hookErr"
    }
    $hookJson = $hookOut | ConvertFrom-Json
    if ($null -ne $hookJson.PSObject.Properties["decision"]) {
      throw "PreToolUse hook must not emit decision field"
    }
    $binding = $hookJson.overwrite._cuenibBinding
    if ([string]::IsNullOrWhiteSpace($binding)) {
      throw "Hook smoke test did not emit overwrite._cuenibBinding: $hookOut"
    }

    # 2. MCP smoke test from plugin root
    $psiMcp = [System.Diagnostics.ProcessStartInfo]::new()
    $psiMcp.FileName = $stagedExe
    $psiMcp.Arguments = "mcp"
    $psiMcp.WorkingDirectory = $stagedPlugin
    $psiMcp.UseShellExecute = $false
    $psiMcp.RedirectStandardInput = $true
    $psiMcp.RedirectStandardOutput = $true
    $psiMcp.RedirectStandardError = $true
    $psiMcp.StandardInputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiMcp.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiMcp.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiMcp.Environment["USERPROFILE"] = $tempHome
    $psiMcp.Environment["HOME"] = $tempHome

    $procMcp = [System.Diagnostics.Process]::Start($psiMcp)
    try {
      $initReq = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"cuenib-smoke","version":"0.1.0"}}}'
      $procMcp.StandardInput.WriteLine($initReq)
      $procMcp.StandardInput.Flush()
      $initLine = $procMcp.StandardOutput.ReadLine()
      if ([string]::IsNullOrWhiteSpace($initLine)) {
        $err = $procMcp.StandardError.ReadToEnd()
        throw "MCP initialize returned empty output. stderr=$err"
      }
      $initResp = $initLine | ConvertFrom-Json
      if ($null -ne $initResp.PSObject.Properties["error"]) {
        throw "MCP initialize failed: $initLine"
      }

      $procMcp.StandardInput.WriteLine('{"jsonrpc":"2.0","method":"notifications/initialized","params":{}}')
      $procMcp.StandardInput.WriteLine('{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}')
      $procMcp.StandardInput.Flush()
      $toolsLine = $procMcp.StandardOutput.ReadLine()
      $toolsResp = $toolsLine | ConvertFrom-Json
      $toolNames = @($toolsResp.result.tools | ForEach-Object { $_.name })
      if ($toolNames -notcontains "memory_list") {
        throw "MCP tools/list missing memory_list: $toolsLine"
      }

      $callObj = @{
        jsonrpc = "2.0"
        id      = 3
        method  = "tools/call"
        params  = @{
          name      = "memory_list"
          arguments = @{ _cuenibBinding = $binding }
          _meta     = @{ "antigravity.google/conversation_id" = $sessionId }
        }
      } | ConvertTo-Json -Compress -Depth 6
      $procMcp.StandardInput.WriteLine($callObj)
      $procMcp.StandardInput.Flush()
      $callLine = $procMcp.StandardOutput.ReadLine()
      $callResp = $callLine | ConvertFrom-Json
      if ($callResp.result.isError -eq $true) {
        throw "MCP memory_list returned error: $callLine"
      }
      $procMcp.StandardInput.Close()
      if (-not $procMcp.WaitForExit(5000)) {
        $procMcp.Kill()
      }
    } finally {
      if (-not $procMcp.HasExited) {
        $procMcp.Kill()
      }
    }

    Write-Host "PASS: Staged dual-entry smoke test (Chinese + space path) succeeded."
  } finally {
    $env:USERPROFILE = $envOldUser
    $env:HOME = $envOldHome
  }

  # 3. AGY strict manifest validation if available
  $agy = Get-Command agy -ErrorAction SilentlyContinue
  if ($null -ne $agy) {
    $validateOut = & $agy.Source plugin validate $stagedPlugin --strict 2>&1
    $validateExit = $LASTEXITCODE
    Write-Host ($validateOut | Out-String).Trim()
    if ($validateExit -ne 0) {
      throw "agy plugin validate --strict failed with exit $validateExit"
    }
    Write-Host "PASS: agy plugin validate --strict passed on staged plugin."
  } else {
    Write-Host "SKIP: agy CLI not found on PATH; host manifest validation pending on a machine with AGY."
  }
} finally {
  if (Test-Path -LiteralPath $tempBase) {
    Remove-Item -LiteralPath $tempBase -Recurse -Force -ErrorAction SilentlyContinue
  }
}
