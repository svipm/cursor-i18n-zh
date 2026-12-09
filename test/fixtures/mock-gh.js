'use strict';

const fs = require('node:fs');
const path = require('node:path');

const statePath = process.env.MOCK_GH_STATE;
const state = JSON.parse(fs.readFileSync(statePath, 'utf8'));
const args = process.argv.slice(2);
state.calls.push(args);

function save() {
  fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
}

function trace(message) {
  if (process.env.MOCK_GH_TRACE_LOG) {
    fs.appendFileSync(process.env.MOCK_GH_TRACE_LOG, `${message}\n`);
  }
}

function fail(message, status = 1) {
  save();
  process.stderr.write(`${message}\n`);
  process.exit(status);
}

function findRelease(tag) {
  return state.releases.find((release) => release.tag_name === tag);
}

function assetFor(release, name) {
  return release.assets.find((asset) => asset.name === name);
}

const tagLookup = args.find((value) => /^repos\/[^/]+\/[^/]+\/releases\/tags\//.test(value));
if (tagLookup) {
  const tag = tagLookup.split('/').at(-1);
  const release = findRelease(tag);
  if (!release || release.draft) {
    trace(`tag endpoint lookup for ${tag} found no published release`);
    fail('gh: HTTP 404: Not Found');
  }
  process.stdout.write(JSON.stringify(release));
  save();
  process.exit(0);
}

if (args[0] === 'api' && args.includes('--paginate')) {
  trace(`authenticated release list includes: ${state.releases.map((release) => release.tag_name).join(', ') || 'none'}`);
  process.stdout.write(JSON.stringify([state.releases]));
  save();
  process.exit(0);
}

if (args[0] === 'release' && args[1] === 'create') {
  const tag = args[2];
  if (findRelease(tag)) fail('Release already exists');
  const release = {
    id: 1,
    tag_name: tag,
    draft: true,
    prerelease: true,
    immutable: false,
    html_url: `https://github.com/cursor-test/demo/releases/tag/${tag}`,
    assets: [],
  };
  state.releases.push(release);
  if (state.failAfterCreate) {
    state.failAfterCreate = false;
    save();
    fail('gh: simulated timeout after creating release');
  }
  save();
  process.exit(0);
}

if (args[0] === 'release' && args[1] === 'upload') {
  const tag = args[2];
  const release = findRelease(tag);
  if (!release || !release.draft) fail('Draft release not found');
  const repoIndex = args.indexOf('--repo');
  const pathArg = args.slice(3, repoIndex).find((value) => !value.startsWith('--'));
  if (!pathArg) fail('Asset path missing');
  const bytes = fs.readFileSync(pathArg);
  const name = path.basename(pathArg);
  const digest = require('node:crypto').createHash('sha256').update(bytes).digest('hex');
  const existing = assetFor(release, name);
  if (existing && !args.includes('--clobber')) fail('Asset already exists');
  const asset = {
    id: release.assets.length + 1,
    name,
    size: bytes.length,
    state: 'uploaded',
    digest: `sha256:${digest}`,
    content: bytes.toString('base64'),
  };
  if (existing) release.assets.splice(release.assets.indexOf(existing), 1, asset);
  else release.assets.push(asset);
  if (state.failAfterUpload === name) {
    state.failAfterUpload = null;
    save();
    trace(`uploaded ${name}, then simulated an HTTP error`);
    fail('gh: simulated timeout after uploading asset');
  }
  save();
  process.exit(0);
}

if (args[0] === 'release' && args[1] === 'download') {
  const tag = args[2];
  const release = findRelease(tag);
  const pattern = args[args.indexOf('--pattern') + 1];
  const directory = args[args.indexOf('--dir') + 1];
  const asset = release && assetFor(release, pattern);
  if (!asset || !asset.content) fail('Asset not found');
  fs.mkdirSync(directory, { recursive: true });
  fs.writeFileSync(path.join(directory, asset.name), Buffer.from(asset.content, 'base64'));
  save();
  process.exit(0);
}

if (args[0] === 'release' && args[1] === 'edit') {
  const tag = args[2];
  const release = findRelease(tag);
  if (!release || !release.draft) fail('Draft release not found');
  release.draft = args.includes('--draft=false') ? false : release.draft;
  save();
  process.exit(0);
}

fail(`Unsupported gh command: ${args.join(' ')}`);
