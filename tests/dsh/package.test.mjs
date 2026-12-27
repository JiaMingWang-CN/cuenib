import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const REPO_ROOT = process.cwd();
const DSH_SCRIPT = path.join(REPO_ROOT, 'scripts', 'check-dsh-package.ps1');
const DSH_ARCHIVE = path.join(REPO_ROOT, 'dist', 'cuenib-dsh-windows-x64.zip');
const AGY_ARCHIVE = path.join(REPO_ROOT, 'dist', 'cuenib-windows-x64.zip');

function sha256File(filePath) {
  return createHash('sha256').update(readFileSync(filePath)).digest('hex').toLowerCase();
}

function listZipEntries(zipPath) {
  const res = spawnSync(
    'pwsh',
    [
      '-NoProfile',
      '-Command',
      `Add-Type -AssemblyName System.IO.Compression.FileSystem; $z=[System.IO.Compression.ZipFile]::OpenRead('${zipPath.replace(/'/g, "''")}'); try { $z.Entries | ForEach-Object { $_.FullName -replace '\\\\','/' } } finally { $z.Dispose() }`,
    ],
    { encoding: 'utf8' },
  );
  assert.equal(res.status, 0, res.stderr);
  return res.stdout
    .split(/\r?\n/)
    .map((s) => s.trim())
    .filter(Boolean);
}

test('reject_missing_payload', () => {
  assert.equal(existsSync(DSH_ARCHIVE), true, 'run check-dsh-package.ps1 first');
  const tempBase = mkdtempSync(path.join(tmpdir(), 'cuenib-dsh-neg-'));
  try {
    for (const rel of ['bin/cuenib.exe', 'rules.md', 'cordis.patch.yml', 'index.mjs', 'LICENSE']) {
      const workZip = path.join(tempBase, `missing-${rel.replace(/[\\/]/g, '_')}.zip`);
      const extractDir = path.join(tempBase, `ext-${rel.replace(/[\\/]/g, '_')}`);
      mkdirSync(extractDir, { recursive: true });
      const unpack = spawnSync(
        'pwsh',
        [
          '-NoProfile',
          '-Command',
          `Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('${DSH_ARCHIVE.replace(/'/g, "''")}', '${extractDir.replace(/'/g, "''")}')`,
        ],
        { encoding: 'utf8' },
      );
      assert.equal(unpack.status, 0, unpack.stderr);
      rmSync(path.join(extractDir, rel));

      const repack = spawnSync(
        'pwsh',
        [
          '-NoProfile',
          '-Command',
          `Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::CreateFromDirectory('${extractDir.replace(/'/g, "''")}', '${workZip.replace(/'/g, "''")}', [System.IO.Compression.CompressionLevel]::Optimal, $false)`,
        ],
        { encoding: 'utf8' },
      );
      assert.equal(repack.status, 0, repack.stderr);
      writeFileSync(`${workZip}.sha256`, `${sha256File(workZip)}  ${path.basename(workZip)}\n`, 'ascii');

      const verify = spawnSync(
        'pwsh',
        ['-NoProfile', '-File', DSH_SCRIPT, '-VerifyOnly', '-Archive', workZip],
        { encoding: 'utf8' },
      );
      assert.notEqual(
        verify.status,
        0,
        `expected verify to fail when ${rel} is missing, got 0`,
      );
    }
  } finally {
    rmSync(tempBase, { recursive: true, force: true });
  }
});

test('clean_install_tree', () => {
  assert.equal(existsSync(DSH_ARCHIVE), true, 'DSH archive missing');
  const expectedSha = readFileSync(`${DSH_ARCHIVE}.sha256`, 'utf8').trim().split(/\s+/)[0].toLowerCase();
  assert.equal(sha256File(DSH_ARCHIVE), expectedSha);

  const dshEntries = listZipEntries(DSH_ARCHIVE);
  assert.equal(dshEntries.includes('hooks.json'), false);
  assert.equal(dshEntries.includes('mcp_config.json'), false);
  assert.equal(dshEntries.includes('plugin.json'), false);

  if (existsSync(AGY_ARCHIVE)) {
    const agyEntries = listZipEntries(AGY_ARCHIVE);
    assert.ok(agyEntries.includes('LICENSE'), 'AGY archive must include LICENSE');
    assert.equal(
      agyEntries.some((e) => e === 'dsh' || e.startsWith('dsh/')),
      false,
      `AGY archive must not include dsh subtree: ${agyEntries.join(', ')}`,
    );
  }

  const tempBase = mkdtempSync(path.join(tmpdir(), 'cuenib 安装 测试 '));
  try {
    const extractDir = path.join(tempBase, 'bundle');
    mkdirSync(extractDir, { recursive: true });
    const unpack = spawnSync(
      'pwsh',
      [
        '-NoProfile',
        '-Command',
        `Add-Type -AssemblyName System.IO.Compression.FileSystem; [System.IO.Compression.ZipFile]::ExtractToDirectory('${DSH_ARCHIVE.replace(/'/g, "''")}', '${extractDir.replace(/'/g, "''")}')`,
      ],
      { encoding: 'utf8' },
    );
    assert.equal(unpack.status, 0, unpack.stderr);
    const pkg = JSON.parse(readFileSync(path.join(extractDir, 'package.json'), 'utf8'));
    assert.equal(pkg.engines.dsh, '0.4.0-alpha.1 || 0.4.0-alpha.2 || 0.4.0-alpha.3 || 0.4.0-rc.1');

    const verify = spawnSync(
      'pwsh',
      ['-NoProfile', '-File', DSH_SCRIPT, '-VerifyOnly', '-Archive', DSH_ARCHIVE],
      { encoding: 'utf8' },
    );
    assert.equal(verify.status, 0, verify.stderr + verify.stdout);
  } finally {
    rmSync(tempBase, { recursive: true, force: true });
  }
});
