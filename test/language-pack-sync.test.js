'use strict';

const assert = require('node:assert/strict');
const http = require('node:http');
const test = require('node:test');
const { gzipSync } = require('node:zlib');

const { download, validateTranslationPack } = require('../scripts/sync-vscode-language-packs');

function serveResponse(t, respond) {
  const server = http.createServer(respond);
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', () => {
      server.removeListener('error', reject);
      t.after(() => new Promise((closeResolve, closeReject) => {
        server.close((error) => error ? closeReject(error) : closeResolve());
      }));
      resolve(`http://127.0.0.1:${server.address().port}`);
    });
  });
}

test('streams and bounds downloaded bytes when content length is absent', async (t) => {
  const address = await serveResponse(t, (_request, response) => {
    response.write('small ');
    response.end('language pack');
  });

  const bytes = await download('0123456789012345678901234567890123456789', 'pack.json', {
    source: address,
    maxBytes: 64,
  });
  assert.equal(bytes.toString('utf8'), 'small language pack');
});

test('rejects an unbounded streamed body before retaining the full response', async (t) => {
  const address = await serveResponse(t, (_request, response) => {
    response.write('first chunk');
    response.write('second chunk');
    response.end('third chunk');
  });

  await assert.rejects(
    download('0123456789012345678901234567890123456789', 'large.json', {
      source: address,
      maxBytes: 12,
    }),
    /超过 12 字节/,
  );
});

test('checks the decoded size of a compressed response', async (t) => {
  const text = 'language pack '.repeat(100);
  const compressed = gzipSync(text);
  const address = await serveResponse(t, (_request, response) => {
    response.setHeader('Content-Encoding', 'gzip');
    response.setHeader('Content-Length', compressed.length);
    response.end(compressed);
  });
  const commit = '0123456789012345678901234567890123456789';

  const bytes = await download(commit, 'pack.json', { source: address, maxBytes: 2048 });
  assert.equal(bytes.toString('utf8'), text);
  await assert.rejects(download(commit, 'pack.json', { source: address, maxBytes: 128 }), /超过 128 字节/);
});

test('accepts VS Code NLS JSON and rejects malformed translation values', () => {
  assert.equal(validateTranslationPack('zh-cn', Buffer.from(JSON.stringify({
    contents: { 'vs/workbench/test': { title: '中文', emptyLabel: '' } },
  }))), 1);
  assert.throws(() => validateTranslationPack('zh-cn', Buffer.from(JSON.stringify({
    contents: { 'vs/workbench/test': { title: ['中文'] } },
  }))), /非文本译文/);
});
