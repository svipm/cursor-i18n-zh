'use strict';

const assert = require('node:assert/strict');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const test = require('node:test');

const root = path.resolve(__dirname, '..');
const publisherPath = path.join(root, 'scripts', 'publish-cursor-compat.ps1');
const mockPath = path.join(__dirname, 'fixtures', 'mock-gh.js');
const pwsh = process.platform === 'win32' ? 'pwsh.exe' : 'pwsh';
const VERSION = '3.31.15';
const PRODUCT_COMMIT = 'b'.repeat(40);
const RELEASE_COMMIT = 'a'.repeat(40);
const SOURCE_COMMIT = 'c'.repeat(40);
const LANGUAGE_PACK_COMMIT = 'd'.repeat(40);
const PACKAGE_NAME = 'cursor-i18n-zh-windows.zip';
const MANIFEST_NAME = 'cursor-compat.json';
const CHECKSUMS_NAME = 'SHA256SUMS-cursor.txt';
const TAG = `cursor-compat-v${VERSION}-${PRODUCT_COMMIT}`;
const HAS_PWSH = spawnSync(pwsh, ['-NoProfile', '-Command', 'exit 0']).status === 0;

function hash(bytes) {
  return crypto.createHash('sha256').update(bytes).digest('hex');
}

function makeBuild(directory, {
  releaseCommit = RELEASE_COMMIT,
  sourceCommit = SOURCE_COMMIT,
  manifestReleaseCommit = releaseCommit,
  manifestSourceCommit = sourceCommit,
  packageBytes = 'cursor package bytes',
  baselineCommit = PRODUCT_COMMIT,
} = {}) {
  const dist = path.join(directory, 'dist');
  fs.mkdirSync(dist, { recursive: true });
  const packagePath = path.join(dist, PACKAGE_NAME);
  const packageContent = Buffer.from(packageBytes);
  fs.writeFileSync(packagePath, packageContent);
  const packageHash = hash(packageContent);
  const manifest = {
    schema: 1,
    channel: 'stable',
    platform: 'win32-x64-user',
    version: VERSION,
    productCommit: PRODUCT_COMMIT,
    releaseCommit: manifestReleaseCommit,
    sourceCommit: manifestSourceCommit,
    engineVersion: '0.4.5',
    validatedAt: '2026-11-29T00:00:00.000Z',
    languagePack: {
      repository: 'https://github.com/microsoft/vscode-loc',
      commit: LANGUAGE_PACK_COMMIT,
      license: 'MIT',
    },
    locales: {
      'zh-cn': { accountUsageEmbedded: true },
      'zh-tw': { accountUsageEmbedded: true },
    },
    assets: { [PACKAGE_NAME]: { sha256: packageHash, size: packageContent.length } },
  };
  fs.writeFileSync(path.join(dist, MANIFEST_NAME), `${JSON.stringify(manifest, null, 2)}\n`);
  fs.writeFileSync(path.join(dist, CHECKSUMS_NAME), `${packageHash}  ${PACKAGE_NAME}\n`);
  fs.writeFileSync(path.join(dist, 'cursor-stable.json'), `${JSON.stringify({
    schema: 1,
    channel: 'stable',
    platform: 'win32-x64-user',
    version: VERSION,
    releaseCommit,
    commit: baselineCommit,
    metrics: { codeReplacements: 100, workbenchBundles: 2, cursorNlsReplacements: 130 },
  }, null, 2)}\n`);
}

function makeFixture(buildOptions) {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), 'cursor-publish-fixture-'));
  fs.mkdirSync(path.join(directory, 'scripts'));
  fs.mkdirSync(path.join(directory, 'bin'));
  fs.copyFileSync(publisherPath, path.join(directory, 'scripts', 'publish-cursor-compat.ps1'));
  makeBuild(directory, buildOptions);
  const statePath = path.join(directory, 'gh-state.json');
  fs.writeFileSync(statePath, JSON.stringify({ calls: [], releases: [] }, null, 2));
  const ghCommand = path.join(directory, 'bin', process.platform === 'win32' ? 'gh.cmd' : 'gh');
  if (process.platform === 'win32') {
    fs.writeFileSync(ghCommand, `@echo off\r\nnode "${mockPath}" %*\r\nexit /b %ERRORLEVEL%\r\n`);
  } else {
    fs.writeFileSync(ghCommand, `#!/bin/sh\nexec node '${mockPath.replaceAll("'", "'\\''")}' "$@"\n`, { mode: 0o755 });
  }
  return { directory, statePath, ghCommand };
}

function runPublisher(fixture) {
  const outputPath = path.join(fixture.directory, 'github-output.txt');
  const tracePath = path.join(fixture.directory, 'mock-gh-trace.log');
  const environment = {
    ...process.env,
    PATH: `${path.dirname(fixture.ghCommand)}${path.delimiter}${process.env.PATH || ''}`,
    GH_TOKEN: 'fixture-token',
    GITHUB_REPOSITORY: 'cursor-test/demo',
    GITHUB_SHA: SOURCE_COMMIT,
    EXPECTED_VERSION: VERSION,
    EXPECTED_RELEASE_COMMIT: RELEASE_COMMIT,
    GITHUB_OUTPUT: outputPath,
    MOCK_GH_STATE: fixture.statePath,
    MOCK_GH_TRACE_LOG: tracePath,
  };
  const result = spawnSync(pwsh, [
    '-NoLogo', '-NoProfile', '-NonInteractive',
    '-File', path.join(fixture.directory, 'scripts', 'publish-cursor-compat.ps1'),
  ], { cwd: fixture.directory, env: environment, encoding: 'utf8', timeout: 120_000 });
  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    output: fs.existsSync(outputPath) ? fs.readFileSync(outputPath, 'utf8') : '',
    trace: fs.existsSync(tracePath) ? fs.readFileSync(tracePath, 'utf8') : '',
    state: JSON.parse(fs.readFileSync(fixture.statePath, 'utf8')),
  };
}

function cleanup(fixture) {
  fs.rmSync(fixture.directory, { recursive: true, force: true });
}

function fixtureAssets(fixture) {
  const dist = path.join(fixture.directory, 'dist');
  return [PACKAGE_NAME, MANIFEST_NAME, CHECKSUMS_NAME].map((name, index) => {
    const bytes = fs.readFileSync(path.join(dist, name));
    return {
      id: index + 1,
      name,
      size: bytes.length,
      state: 'uploaded',
      digest: `sha256:${hash(bytes)}`,
      content: bytes.toString('base64'),
    };
  });
}

function fixtureRelease(fixture, { draft = true, assets = [] } = {}) {
  return {
    id: 1,
    tag_name: TAG,
    draft,
    prerelease: true,
    immutable: !draft,
    html_url: `https://github.com/cursor-test/demo/releases/tag/${TAG}`,
    assets,
  };
}

test('publishes a new compatibility release after verifying every asset', { skip: !HAS_PWSH }, () => {
  const fixture = makeFixture();
  try {
    const result = runPublisher(fixture);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.match(result.output, new RegExp(`^url=https://github\.com/cursor-test/demo/releases/tag/${TAG}$`, 'm'));
    const release = result.state.releases[0];
    assert.equal(release.draft, false);
    assert.equal(release.prerelease, true);
    assert.deepEqual(release.assets.map((asset) => asset.name).sort(), [CHECKSUMS_NAME, MANIFEST_NAME, PACKAGE_NAME].sort());
    assert.ok(result.state.calls.some((call) => call[0] === 'release' && call[1] === 'create'));
    assert.ok(result.state.calls.some((call) => call[0] === 'release' && call[1] === 'edit'));
  } finally {
    cleanup(fixture);
  }
});

test('repairs a draft containing a starter asset and publishes after verification', { skip: !HAS_PWSH }, () => {
  const fixture = makeFixture();
  try {
    const packagePath = path.join(fixture.directory, 'dist', PACKAGE_NAME);
    const starter = { id: 1, name: PACKAGE_NAME, size: 0, state: 'starter', digest: null, content: '' };
    fs.writeFileSync(fixture.statePath, JSON.stringify({
      calls: [],
      releases: [fixtureRelease(fixture, { assets: [starter] })],
    }));
    const result = runPublisher(fixture);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    const release = result.state.releases[0];
    assert.equal(release.draft, false);
    assert.equal(release.assets.find((asset) => asset.name === PACKAGE_NAME).size, fs.statSync(packagePath).size);
    const uploads = result.state.calls.filter((call) => call[0] === 'release' && call[1] === 'upload');
    assert.equal(uploads.length, 3);
  } finally {
    cleanup(fixture);
  }
});

test('recovers from a timed-out release creation after GitHub has created the draft', { skip: !HAS_PWSH }, () => {
  const fixture = makeFixture();
  try {
    const state = JSON.parse(fs.readFileSync(fixture.statePath, 'utf8'));
    state.failAfterCreate = true;
    fs.writeFileSync(fixture.statePath, JSON.stringify(state));
    const result = runPublisher(fixture);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.equal(result.state.releases.length, 1);
    assert.equal(result.state.releases[0].draft, false);
    assert.equal(result.state.calls.filter((call) => call[0] === 'release' && call[1] === 'create').length, 1);
  } finally {
    cleanup(fixture);
  }
});

test('recovers from a timed-out upload after GitHub has retained its bytes', { skip: !HAS_PWSH }, () => {
  const fixture = makeFixture();
  try {
    const state = JSON.parse(fs.readFileSync(fixture.statePath, 'utf8'));
    state.releases.push(fixtureRelease(fixture));
    state.failAfterUpload = PACKAGE_NAME;
    fs.writeFileSync(fixture.statePath, JSON.stringify(state));
    const result = runPublisher(fixture);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.equal(result.state.releases[0].draft, false);
    const packageUploads = result.state.calls.filter((call) => call[0] === 'release' && call[1] === 'upload'
      && call.some((argument) => argument.endsWith(PACKAGE_NAME)));
    assert.equal(packageUploads.length, 1, `${result.stderr}\n${result.trace}\n${JSON.stringify(result.state.calls, null, 2)}`);
  } finally {
    cleanup(fixture);
  }
});

test('reuses a published immutable release when its API and source commits predate the current build', { skip: !HAS_PWSH }, () => {
  const oldApiCommit = 'e'.repeat(40);
  const oldSourceCommit = 'f'.repeat(40);
  const fixture = makeFixture();
  try {
    const assets = fixtureAssets(fixture);
    const manifestAsset = assets.find((asset) => asset.name === MANIFEST_NAME);
    const publishedManifest = JSON.parse(Buffer.from(manifestAsset.content, 'base64').toString('utf8'));
    publishedManifest.releaseCommit = oldApiCommit;
    publishedManifest.sourceCommit = oldSourceCommit;
    const historicalManifestBytes = Buffer.from(`${JSON.stringify(publishedManifest, null, 2)}\n`);
    manifestAsset.size = historicalManifestBytes.length;
    manifestAsset.digest = `sha256:${hash(historicalManifestBytes)}`;
    manifestAsset.content = historicalManifestBytes.toString('base64');
    fs.writeFileSync(fixture.statePath, JSON.stringify({
      calls: [],
      releases: [fixtureRelease(fixture, { draft: false, assets })],
    }));
    const result = runPublisher(fixture);
    assert.equal(result.status, 0, `${result.stdout}\n${result.stderr}`);
    assert.match(result.output, new RegExp(`^url=https://github\.com/cursor-test/demo/releases/tag/${TAG}$`, 'm'));
    assert.ok(!result.state.calls.some((call) => call[0] === 'release' && ['create', 'upload', 'edit'].includes(call[1])));
  } finally {
    cleanup(fixture);
  }
});

test('rejects a bad package hash or mismatched stable baseline before any GitHub mutation', { skip: !HAS_PWSH }, async (t) => {
  for (const scenario of [
    { name: 'package hash mismatch', build: { packageBytes: 'package differs' } },
    { name: 'baseline product identity mismatch', build: { baselineCommit: 'e'.repeat(40) } },
  ]) {
    await t.test(scenario.name, () => {
      const fixture = makeFixture(scenario.build);
      try {
        if (scenario.name === 'package hash mismatch') {
          fs.appendFileSync(path.join(fixture.directory, 'dist', PACKAGE_NAME), 'tamper');
        }
        const result = runPublisher(fixture);
        assert.notEqual(result.status, 0);
        assert.equal(result.state.releases.length, 0);
        assert.ok(!result.state.calls.some((call) => call[0] === 'release' && ['create', 'upload', 'edit'].includes(call[1])));
      } finally {
        cleanup(fixture);
      }
    });
  }
});
