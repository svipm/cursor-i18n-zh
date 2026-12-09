#!/usr/bin/env node
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..');
const REPOSITORY = 'https://github.com/microsoft/vscode-loc';
const SOURCE = 'https://raw.githubusercontent.com/microsoft/vscode-loc';
const OUTPUT = path.join(ROOT, 'language-packs');
const LOCALES = {
  'zh-cn': 'vscode-language-pack-zh-hans',
  'zh-tw': 'vscode-language-pack-zh-hant',
};
const MAX_FILE_BYTES = 10 * 1024 * 1024;

function requestedCommit() {
  const index = process.argv.indexOf('--commit');
  if (index < 0) return null;
  const value = process.argv[index + 1];
  if (!value || !/^[0-9a-f]{40}$/i.test(value)) {
    throw new Error('--commit 需要一个 40 位 Git commit SHA');
  }
  return value.toLowerCase();
}

function resolveCommit(pinnedCommit) {
  if (pinnedCommit) return pinnedCommit;
  const result = spawnSync('git', ['ls-remote', '--exit-code', REPOSITORY + '.git', 'HEAD'], {
    cwd: ROOT,
    encoding: 'utf8',
    timeout: 30000,
    windowsHide: true,
  });
  if (result.status !== 0) {
    throw new Error(`无法读取 vscode-loc 最新 commit: ${(result.stderr || '').trim()}`);
  }
  const commit = result.stdout.trim().split(/\s+/)[0];
  if (!/^[0-9a-f]{40}$/i.test(commit)) {
    throw new Error(`vscode-loc 返回的 commit 格式无效: ${commit}`);
  }
  return commit.toLowerCase();
}

async function download(commit, relativePath, options = {}) {
  const source = options.source || SOURCE;
  const maxBytes = options.maxBytes || MAX_FILE_BYTES;
  const url = `${source}/${commit}/${relativePath}`;
  const response = await fetch(url, {
    redirect: 'error',
    signal: AbortSignal.timeout(options.timeoutMs || 60000),
    headers: { 'User-Agent': 'cursor-i18n-zh-language-pack-sync' },
  });
  if (!response.ok) throw new Error(`下载 ${relativePath} 失败: HTTP ${response.status}`);
  if (!response.body) throw new Error(`${relativePath} 文件为空`);
  // fetch 解压响应后再交付字节。按实际收到的数据限制大小，兼容分块和压缩响应。
  const chunks = [];
  let size = 0;
  for await (const chunk of response.body) {
    size += chunk.byteLength;
    if (size > maxBytes) throw new Error(`${relativePath} 超过 ${maxBytes} 字节`);
    chunks.push(chunk);
  }
  if (!size) throw new Error(`${relativePath} 文件为空`);
  return Buffer.concat(chunks, size);
}

function validateTranslationPack(locale, bytes) {
  let value;
  try {
    value = JSON.parse(bytes.toString('utf8'));
  } catch (error) {
    throw new Error(`${locale} 语言包 JSON 无效: ${error.message}`);
  }
  if (!value || !value.contents || typeof value.contents !== 'object' || Array.isArray(value.contents)) {
    throw new Error(`${locale} 语言包缺少 contents 对象`);
  }
  let entryCount = 0;
  for (const module of Object.values(value.contents)) {
    if (!module || typeof module !== 'object' || Array.isArray(module)) {
      throw new Error(`${locale} 语言包包含无效模块`);
    }
    for (const entry of Object.values(module)) {
      if (typeof entry !== 'string') throw new Error(`${locale} 语言包包含非文本译文`);
      if (entry) entryCount++;
    }
  }
  if (!entryCount) {
    throw new Error(`${locale} 语言包没有有效译文`);
  }
  return entryCount;
}

function sha256(bytes) {
  return crypto.createHash('sha256').update(bytes).digest('hex');
}

function writeSnapshot(artifacts) {
  const token = crypto.randomBytes(8).toString('hex');
  const stage = path.join(ROOT, `.language-packs-${process.pid}-${token}`);
  const backup = path.join(ROOT, `.language-packs-backup-${process.pid}-${token}`);
  fs.mkdirSync(stage, { recursive: false });
  let movedOldSnapshot = false;
  try {
    for (const [relativePath, bytes] of artifacts) {
      const destination = path.join(stage, relativePath);
      fs.mkdirSync(path.dirname(destination), { recursive: true });
      fs.writeFileSync(destination, bytes, { flag: 'wx' });
    }

    if (fs.existsSync(OUTPUT)) {
      fs.renameSync(OUTPUT, backup);
      movedOldSnapshot = true;
    }
    try {
      fs.renameSync(stage, OUTPUT);
    } catch (error) {
      if (movedOldSnapshot) {
        try {
          fs.renameSync(backup, OUTPUT);
        } catch (rollbackError) {
          throw new Error(`${error.message}; 旧快照保留在 ${backup}: ${rollbackError.message}`);
        }
      }
      throw error;
    }
    if (movedOldSnapshot) fs.rmSync(backup, { recursive: true, force: true });
  } finally {
    if (fs.existsSync(stage)) fs.rmSync(stage, { recursive: true, force: true });
  }
}

async function main() {
  const commit = resolveCommit(requestedCommit());
  const paths = [
    'LICENSE.md',
    ...Object.entries(LOCALES).map(([, directory]) => `i18n/${directory}/translations/main.i18n.json`),
  ];
  const downloaded = await Promise.all(paths.map(async (relativePath) => [relativePath, await download(commit, relativePath)]));
  const sourceFiles = new Map(downloaded);
  const license = sourceFiles.get('LICENSE.md').toString('utf8');
  if (!/MIT License/.test(license) || !/Copyright \(c\) Microsoft Corporation/.test(license)) {
    throw new Error('vscode-loc LICENSE.md 不包含预期的 Microsoft MIT 许可声明');
  }

  const artifacts = new Map([
    ['LICENSE.md', sourceFiles.get('LICENSE.md')],
  ]);
  const files = {};
  for (const [locale, directory] of Object.entries(LOCALES)) {
    const sourcePath = `i18n/${directory}/translations/main.i18n.json`;
    const bytes = sourceFiles.get(sourcePath);
    const entries = validateTranslationPack(locale, bytes);
    const outputPath = `${locale}/translations/main.i18n.json`;
    artifacts.set(outputPath, bytes);
    files[outputPath] = { sha256: sha256(bytes), entries };
  }
  const metadata = {
    schema: 1,
    repository: REPOSITORY,
    commit,
    license: 'MIT',
    sourceFiles: Object.fromEntries([...sourceFiles.keys()].map((sourcePath) => [sourcePath, sha256(sourceFiles.get(sourcePath))])),
    files,
    synchronizedAt: new Date().toISOString(),
  };
  artifacts.set('source.json', Buffer.from(`${JSON.stringify(metadata, null, 2)}\n`, 'utf8'));
  writeSnapshot(artifacts);
  console.log(`已获取 vscode-loc ${commit}`);
  for (const [locale, record] of Object.entries(files)) {
    console.log(`${locale}: ${record.entries} 个候选译文, SHA256 ${record.sha256}`);
  }
  console.log(`快照目录: ${path.relative(ROOT, OUTPUT)}`);
}

if (require.main === module) {
  main().catch((error) => {
    console.error(`[语言包同步失败] ${error.message}`);
    process.exitCode = 1;
  });
}

module.exports = { download, validateTranslationPack, sha256, REPOSITORY, LOCALES };
