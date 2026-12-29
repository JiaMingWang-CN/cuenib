param(
  [switch]$VerifyOnly,
  [string]$Archive = "",
  [string]$OutDir = "dist"
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest

Add-Type -AssemblyName System.IO.Compression.FileSystem

function Assert-FilePresent {
  param([string]$Path, [string]$Label)
  if (-not (Test-Path -LiteralPath $Path -PathType Leaf)) {
    throw "Missing required DSH package file ($Label): $Path"
  }
  $item = Get-Item -LiteralPath $Path
  if ($item.Length -le 0) {
    throw "Required DSH package file is empty ($Label): $Path"
  }
}

$repoRoot = (Get-Location).Path
$dshSrc = Join-Path $repoRoot "plugin\dsh"
$exeSource = Join-Path $repoRoot "target\release\cuenib.exe"
$iconSource = Join-Path $repoRoot "plugin\assets\logo.svg"
$licenseSource = Join-Path $repoRoot "LICENSE"
$distDir = if ([System.IO.Path]::IsPathRooted($OutDir)) { $OutDir } else { Join-Path $repoRoot $OutDir }

$requiredRel = @(
  "package.json",
  "cordis.patch.yml",
  "index.mjs",
  "bridge.mjs",
  "scope.mjs",
  "delivery.mjs",
  "extractor.mjs",
  "rules.md",
  "locale/zh-CN.json",
  "locale/en-US.json",
  "icon.svg",
  "LICENSE",
  "bin/cuenib.exe"
)

$forbiddenRel = @(
  "plugin.json",
  "hooks.json",
  "mcp_config.json"
)

$tempBase = Join-Path ([System.IO.Path]::GetTempPath()) ("cuenib dsh 验包\" + [System.Guid]::NewGuid().ToString("N"))
$stageDir = Join-Path $tempBase "stage"
$extractDir = Join-Path $tempBase "extract 插件"
$tempHome = Join-Path $tempBase "home 用户"
$tempWorkspace = Join-Path $tempBase "workspace 项目"

try {
  $zipPath = ""
  if ($VerifyOnly) {
    if ([string]::IsNullOrWhiteSpace($Archive)) {
      throw "-Archive is required when -VerifyOnly is specified"
    }
    $zipPath = $Archive
    Assert-FilePresent -Path $zipPath -Label "archive"
  } else {
    Assert-FilePresent -Path $exeSource -Label "release binary"
    Assert-FilePresent -Path $iconSource -Label "logo icon"
    Assert-FilePresent -Path $licenseSource -Label "license"
    New-Item -ItemType Directory -Force -Path (Join-Path $stageDir "bin"), (Join-Path $stageDir "locale") | Out-Null

    foreach ($f in @("package.json", "cordis.patch.yml", "index.mjs", "bridge.mjs", "scope.mjs", "delivery.mjs", "extractor.mjs", "rules.md")) {
      $src = Join-Path $dshSrc $f
      Assert-FilePresent -Path $src -Label $f
      Copy-Item -LiteralPath $src -Destination (Join-Path $stageDir $f) -Force
    }
    foreach ($loc in @("zh-CN.json", "en-US.json")) {
      $src = Join-Path $dshSrc "locale\$loc"
      Assert-FilePresent -Path $src -Label "locale/$loc"
      Copy-Item -LiteralPath $src -Destination (Join-Path $stageDir "locale\$loc") -Force
    }
    Copy-Item -LiteralPath $iconSource -Destination (Join-Path $stageDir "icon.svg") -Force
    Copy-Item -LiteralPath $licenseSource -Destination (Join-Path $stageDir "LICENSE") -Force
    Copy-Item -LiteralPath $exeSource -Destination (Join-Path $stageDir "bin\cuenib.exe") -Force

    New-Item -ItemType Directory -Force -Path $distDir | Out-Null
    $zipPath = Join-Path $distDir "cuenib-dsh-windows-x64.zip"
    $shaPath = "$zipPath.sha256"
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    [System.IO.Compression.ZipFile]::CreateFromDirectory($stageDir, $zipPath, [System.IO.Compression.CompressionLevel]::Optimal, $false)
    $hash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath $shaPath -Value "$hash  cuenib-dsh-windows-x64.zip" -Encoding ascii
  }

  # Verify SHA-256 sidecar if present
  $sidecar = "$zipPath.sha256"
  if (Test-Path -LiteralPath $sidecar -PathType Leaf) {
    $expectedLine = (Get-Content -LiteralPath $sidecar -Raw).Trim()
    $expectedHash = ($expectedLine -split '\s+')[0].ToLowerInvariant()
    $actualHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($expectedHash -ne $actualHash) {
      throw "SHA-256 mismatch for ${zipPath}: expected $expectedHash, got $actualHash"
    }
  }

  # Validate zip entries against path traversal and extract safely
  New-Item -ItemType Directory -Force -Path $extractDir, $tempHome, $tempWorkspace | Out-Null
  $zip = [System.IO.Compression.ZipFile]::OpenRead($zipPath)
  try {
    $entryNames = @()
    foreach ($entry in $zip.Entries) {
      $norm = $entry.FullName -replace '\\', '/'
      if ([System.IO.Path]::IsPathRooted($norm) -or $norm.StartsWith("/") -or $norm -match '(^|/)\.\.(/|$)' -or $norm -match '^[A-Za-z]:') {
        throw "Unsafe archive entry path rejected: $($entry.FullName)"
      }
      if (-not [string]::IsNullOrEmpty($entry.Name)) {
        $entryNames += $norm
      }
    }
    foreach ($req in $requiredRel) {
      if ($entryNames -notcontains $req) {
        throw "Archive missing required DSH bundle file: $req"
      }
    }
    foreach ($bad in $forbiddenRel) {
      if ($entryNames -contains $bad) {
        throw "DSH bundle must not contain AGY-specific file: $bad"
      }
    }
    $zip.Dispose()
    $zip = $null
    [System.IO.Compression.ZipFile]::ExtractToDirectory($zipPath, $extractDir)
  } finally {
    if ($null -ne $zip) { $zip.Dispose() }
  }

  # Verify manifest fields
  $pkg = Get-Content -LiteralPath (Join-Path $extractDir "package.json") -Raw | ConvertFrom-Json
  if ($pkg.name -ne "@local/cuenib") {
    throw "Unexpected package name: $($pkg.name)"
  }
  if ($pkg.type -ne "module") {
    throw "package.json type must be 'module'"
  }
  if ($pkg.engines.dsh -ne "0.4.0-alpha.1 || 0.4.0-alpha.2 || 0.4.0-alpha.3 || 0.4.0-rc.1") {
    throw "package.json engines.dsh must be '0.4.0-alpha.1 || 0.4.0-alpha.2 || 0.4.0-alpha.3 || 0.4.0-rc.1', got '$($pkg.engines.dsh)'"
  }

  # Smoke test loading extracted bundle directly in Node (Chinese + space path)
  $smokeScript = @'
import assert from 'node:assert/strict';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const [bundleDir, homeDir, wsDir] = process.argv.slice(2);
process.env.USERPROFILE = homeDir;
process.env.HOME = homeDir;

const tools = new Map();
const listeners = new Map();
const cleanups = [];
const rawCtx = {
  tools: {
    register(def) { tools.set(def.name, def); return () => tools.delete(def.name); },
    get(name) { return tools.get(name); },
  },
  workingDirectory: { get() { return wsDir; }, host() { return undefined; } },
  on(name, fn) {
    const arr = listeners.get(name) ?? [];
    arr.push(fn);
    listeners.set(name, arr);
    return () => {};
  },
  effect(fn) { const c = fn(); if (typeof c === 'function') cleanups.push(c); },
};

const mod = await import(pathToFileURL(path.join(bundleDir, 'index.mjs')).href);
const allowed = new Set(['on', 'effect', 'get', 'inject', 'logger', 'then', ...(Array.isArray(mod.inject) ? mod.inject : [])]);
const ctx = new Proxy(rawCtx, {
  get(obj, prop, receiver) {
    if (typeof prop === 'symbol') return Reflect.get(obj, prop, receiver);
    if (!allowed.has(prop)) {
      throw new Error(`cannot get property "${String(prop)}" without inject`);
    }
    return Reflect.get(obj, prop, receiver);
  },
});
await mod.apply(ctx);
for (const name of ['memory_list', 'memory_read', 'memory_write', 'memory_forget', 'memory_restore']) {
  assert.equal(tools.has(name), true, `missing tool ${name}`);
}

const session = {
  id: 'smoke-dsh-1',
  header: { cwd: wsDir },
  events: [],
  surface: { nodes: [] },
  snapshotEvents() { return [...this.events]; },
  eventAt(seq) { return this.events.find((e) => e.seq === seq); },
};
const agent = { id: session.id, session };

const callTool = async (name, args) => {
  const exec = { name, callId: 'smoke', token: Symbol(name), agent, signal: new AbortController().signal, arguments: args };
  const pre = listeners.get('tools/pre-execute')[0];
  const d = await pre(exec, async () => ({ kind: 'allow' }));
  assert.equal(d.kind, 'allow');
  return tools.get(name).execute(args, exec);
};

const created = await callTool('memory_write', {
  scope: 'project',
  id: '烟测项',
  expectAbsent: true,
  note: { name: '烟测项', description: '包烟测', body: '只用 pnpm' },
});
assert.equal(created.status, 'created');
const read = await callTool('memory_read', { scope: 'project', id: '烟测项' });
assert.equal(read.body.trim(), '只用 pnpm');

const preStep = listeners.get('agent/pre-step')[0];
const userMsg = { id: 'u1', role: 'user', content: [{ type: 'text', text: 'hi' }], source: { kind: 'user' } };
const stepRes = await preStep({ agent, messages: [userMsg], step: 1, signal: new AbortController().signal }, async () => ({ kind: 'proceed', messages: [userMsg] }));
assert.equal(stepRes.messages.length, 2);
assert.equal(stepRes.messages[1].content[0].text.includes('烟测项'), true);

// Verify config.json read interception and clean env isolation
const preExec = listeners.get('tools/pre-execute')[0];
const cfgRead = await preExec(
  { name: 'read_file', token: Symbol('r1'), agent, arguments: { path: path.join(homeDir, '.cuenib', 'config.json') } },
  async () => ({ kind: 'allow' }),
);
assert.equal(cfgRead.kind, 'deny');
const mdRead = await preExec(
  { name: 'read_file', token: Symbol('r2'), agent, arguments: { path: path.join(homeDir, '.cuenib', 'global', 'ok.md') } },
  async () => ({ kind: 'allow' }),
);
assert.equal(mdRead.kind, 'allow');

const bridgeMod = await import(pathToFileURL(path.join(bundleDir, 'bridge.mjs')).href);
assert.equal(bridgeMod.buildCleanEnv({ USERPROFILE: homeDir, DEEPSEEK_API_KEY: 'secret' }).DEEPSEEK_API_KEY, undefined);

for (const c of cleanups) c();
console.log('PASS: DSH bundle extracted smoke test succeeded.');
'@
  $smokeFile = Join-Path $tempBase "smoke.mjs"
  Set-Content -LiteralPath $smokeFile -Value $smokeScript -Encoding utf8NoBOM
  & node $smokeFile $extractDir $tempHome $tempWorkspace
  if ($LASTEXITCODE -ne 0) {
    throw "DSH bundle smoke test failed with exit $LASTEXITCODE"
  }

  if (-not $VerifyOnly) {
    $finalHash = (Get-FileHash -LiteralPath $zipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    Write-Host "ARCHIVE: $zipPath"
    Write-Host "SHA-256: $finalHash"
  } else {
    Write-Host "PASS: Verified DSH bundle archive: $zipPath"
  }
} finally {
  if (Test-Path -LiteralPath $tempBase) {
    Remove-Item -LiteralPath $tempBase -Recurse -Force -ErrorAction SilentlyContinue
  }
}
