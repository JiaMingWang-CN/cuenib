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
  Copy-Item -LiteralPath (Join-Path $repoRoot "LICENSE") -Destination $distDir
  foreach ($fileName in @("plugin.json", "hooks.json", "mcp_config.json")) {
    Copy-Item -LiteralPath (Join-Path $pluginSrc $fileName) -Destination (Join-Path $distDir $fileName) -Force
  }
  foreach ($dirName in @("assets", "rules")) {
    $srcDir = Join-Path $pluginSrc $dirName
    if (Test-Path -LiteralPath $srcDir -PathType Container) {
      Copy-Item -LiteralPath $srcDir -Destination (Join-Path $distDir $dirName) -Recurse -Force
    }
  }
  Copy-Item -LiteralPath $exeSource -Destination (Join-Path $distDir "bin\cuenib.exe") -Force
}

if (Test-Path -LiteralPath (Join-Path $distDir "dsh")) {
  throw "AGY package must not include plugin/dsh subtree: $distDir\dsh"
}

Assert-FilePresent -Path (Join-Path $distDir "plugin.json") -Label "plugin manifest"
Assert-FilePresent -Path (Join-Path $distDir "hooks.json") -Label "hooks config"
Assert-FilePresent -Path (Join-Path $distDir "mcp_config.json") -Label "MCP config"
Assert-FilePresent -Path (Join-Path $distDir "rules\AGENTS.md") -Label "plugin rules"
Assert-FilePresent -Path (Join-Path $distDir "bin\cuenib.exe") -Label "plugin executable"
Assert-FilePresent -Path (Join-Path $distDir "LICENSE") -Label "license"

$mcpCfg = Get-Content -LiteralPath (Join-Path $distDir "mcp_config.json") -Raw | ConvertFrom-Json
$server = $mcpCfg.mcpServers.cuenib
if ($server.command -ne "./bin/cuenib.exe") {
  throw "mcp_config.json command must be './bin/cuenib.exe', got '$($server.command)'"
}
if ($server.cwd -ne '${PLUGIN_ROOT}') {
  throw "mcp_config.json cwd must be '`${PLUGIN_ROOT}', got '$($server.cwd)'"
}

$hooksCfg = Get-Content -LiteralPath (Join-Path $distDir "hooks.json") -Raw | ConvertFrom-Json
$stopHooks = $hooksCfg.cuenib.Stop
if ($null -eq $stopHooks -or @($stopHooks).Count -lt 1) {
  throw "hooks.json must declare a flat Stop hook handler"
}
if ($stopHooks[0].command -ne ".\bin\cuenib.exe hook" -or $stopHooks[0].timeout -ne 10) {
  throw "hooks.json Stop hook must invoke '.\bin\cuenib.exe hook' with timeout 10"
}
foreach ($pre in @($hooksCfg.cuenib.PreToolUse)) {
  if ($pre.matcher -match '(read_file|view_file)') {
    throw "hooks.json PreToolUse must not add high-frequency read hook matcher: $($pre.matcher)"
  }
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

    # 2. MCP smoke test from plugin root (verify all 5 tools)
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
      foreach ($reqTool in @("memory_list", "memory_read", "memory_write", "memory_forget", "memory_restore")) {
        if ($toolNames -notcontains $reqTool) {
          throw "MCP tools/list missing required tool '$reqTool': $toolsLine"
        }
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

    Write-Host "PASS: Staged dual-entry smoke test (Chinese + space path, 5 tools) succeeded."

    # 2b. Isolated empty-root extractor check (zero network, legal disabled exit 0)
    $checkHome = Join-Path $tempBase "check-home"
    New-Item -ItemType Directory -Force -Path $checkHome | Out-Null
    $psiCheck = [System.Diagnostics.ProcessStartInfo]::new()
    $psiCheck.FileName = $stagedExe
    $psiCheck.Arguments = "extractor check"
    $psiCheck.WorkingDirectory = $stagedPlugin
    $psiCheck.UseShellExecute = $false
    $psiCheck.RedirectStandardOutput = $true
    $psiCheck.RedirectStandardError = $true
    $psiCheck.StandardOutputEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiCheck.StandardErrorEncoding = [System.Text.UTF8Encoding]::new($false)
    $psiCheck.Environment["USERPROFILE"] = $checkHome
    $psiCheck.Environment["HOME"] = $checkHome
    $procCheck = [System.Diagnostics.Process]::Start($psiCheck)
    $checkOut = $procCheck.StandardOutput.ReadToEnd()
    $checkErr = $procCheck.StandardError.ReadToEnd()
    if (-not $procCheck.WaitForExit(10000)) {
      $procCheck.Kill()
      throw "extractor check timed out"
    }
    if ($procCheck.ExitCode -ne 0) {
      throw "extractor check failed with exit $($procCheck.ExitCode): $checkErr"
    }
    $checkJson = $checkOut | ConvertFrom-Json
    if ($checkJson.status -ne "disabled") {
      throw "expected empty-root extractor check status 'disabled', got '$($checkJson.status)'"
    }
    Assert-FilePresent -Path (Join-Path $checkHome ".cuenib\cuenib.root.json") -Label "v2 root marker"
    Write-Host "PASS: Isolated empty-root extractor check succeeded."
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

  # 4. Inspect the executable staged for either build or verification.
  $python = Get-Command python -CommandType Application -ErrorAction SilentlyContinue |
    Select-Object -First 1
  if ($null -eq $python) {
    throw "Python is required to inspect the staged executable's PE DLL imports."
  }
  $dlls = & $python.Source -c @"
import struct, sys

with open(sys.argv[1], 'rb') as executable:
    data = executable.read()

pe, = struct.unpack_from('<I', data, 0x3c)
if data[:2] != b'MZ' or data[pe:pe+4] != b'PE\0\0':
    raise ValueError('not a PE file')
num_sec, = struct.unpack_from('<H', data, pe+6)
opt_size, = struct.unpack_from('<H', data, pe+20)
opt = pe + 24
magic, = struct.unpack_from('<H', data, opt)
directories = {0x10b: 96, 0x20b: 112}[magic]
if opt_size < directories + 16:
    raise ValueError('missing PE import directory')
imp_rva, imp_size = struct.unpack_from('<II', data, opt+directories+8)
sections = [
    struct.unpack_from('<IIII', data, opt+opt_size+i*40+8)
    for i in range(num_sec)
]

def rva_offset(rva):
    for _, va, raw_size, raw_start in sections:
        if va <= rva < va + raw_size:
            offset = raw_start + rva - va
            if offset < len(data):
                return offset
    raise ValueError(f'PE import RVA outside file data: {rva:#x}')

names = []
off = rva_offset(imp_rva)
for i in range(0, imp_size - 19, 20):
    descriptor = struct.unpack_from('<IIIII', data, off+i)
    if not any(descriptor):
        break
    name_offset = rva_offset(descriptor[3])
    name_end = data.index(b'\0', name_offset)
    name = data[name_offset:name_end].decode('ascii')
    if not name:
        raise ValueError('empty PE import name')
    names.append(name)
else:
    raise ValueError('unterminated PE import table')
if not names:
    raise ValueError('no DLLs found in PE import table')
print(', '.join(names))
"@ $stagedExe
  if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($dlls)) {
    throw "PE DLL import inspection failed (Python exit $LASTEXITCODE)."
  }
  Write-Host "PE Imports: $dlls"
  if ($dlls -match '(?i)(libssl|libcrypto|openssl)') {
    throw "Forbidden OpenSSL DLL dependency found in PE imports: $dlls"
  }

  # 5. Candidate local archive + SHA-256 (do not publish)
  if (-not $SkipCopy) {
    $distParent = Split-Path -Parent $distDir
    $zipPath = Join-Path $distParent "cuenib-windows-x64.zip"
    $shaPath = "$zipPath.sha256"
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Compress-Archive -Path (Join-Path $distDir "*") -DestinationPath $zipPath -Force
    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $shaPath -Value "$hash  cuenib-windows-x64.zip" -Encoding ascii
    Write-Host "ARCHIVE: $zipPath"
    Write-Host "SHA-256: $hash"
  }
} finally {
  if (Test-Path -LiteralPath $tempBase) {
    Remove-Item -LiteralPath $tempBase -Recurse -Force -ErrorAction SilentlyContinue
  }
}
