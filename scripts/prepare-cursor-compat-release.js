#!/usr/bin/env node
'use strict';

const crypto = require('node:crypto');
const fs = require('node:fs');
const path = require('node:path');

const LOCALES = ['zh-cn', 'zh-tw'];
const PACKAGE = 'cursor-i18n-zh-windows.zip';
const COMMIT = /^[0-9a-f]{40}$/;
const VERSION = /^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)$/;

function validateInputs({ release, reports, languagePack, sourceCommit, engineVersion, productCommit }) {
  if (release.schema !== 1 || release.channel !== 'stable' || release.platform !== 'win32-x64-user'
    || !VERSION.test(release.version) || !COMMIT.test(release.commit)
    || !COMMIT.test(sourceCommit) || !COMMIT.test(productCommit) || !VERSION.test(engineVersion)) {
    throw new Error('Cursor 发布、安装包或项目源码身份无效');
  }
  if (languagePack.schema !== 1 || !COMMIT.test(languagePack.commit)
    || languagePack.repository !== 'https://github.com/microsoft/vscode-loc' || languagePack.license !== 'MIT') {
    throw new Error('缺少已校验的 Microsoft 中文资源来源');
  }
  const locales = {};
  let validatedAt = 0;
  let releaseMetrics = null;
  for (const locale of LOCALES) {
    const report = reports[locale];
    const metrics = report?.evaluation?.metrics;
    const nls = report?.patchReport?.files?.['out/nls.messages.json'];
    const time = Date.parse(report?.generatedAt);
    if (report?.schema !== 1 || report.locale !== locale || report.cursor?.version !== release.version
      || report.cursor?.commit !== productCommit || report.evaluation?.passed !== true
      || !Number.isSafeInteger(metrics?.accountUsageBundles) || metrics.accountUsageBundles < 0
      || nls?.languagePackSource !== 'embedded' || !(nls.languagePack > 0)
      || !Number.isFinite(time) || time <= 0) {
      throw new Error(`${locale} 兼容性报告未验证当前 Cursor 构建和随包中文资源`);
    }
    locales[locale] = { accountUsageEmbedded: metrics.accountUsageBundles > 0 };
    if (locale === 'zh-cn') {
      const metricNames = ['codeReplacements', 'workbenchBundles', 'accountUsageBundles', 'cursorNlsReplacements'];
      if (metricNames.some((name) => !Number.isSafeInteger(metrics[name]) || metrics[name] < 0)
        || metrics.codeReplacements === 0 || metrics.workbenchBundles === 0 || metrics.cursorNlsReplacements === 0) {
        throw new Error('zh-cn 兼容性报告缺少可记录的成功门禁指标');
      }
      releaseMetrics = Object.fromEntries(metricNames.map((name) => [name, metrics[name]]));
    }
    validatedAt = Math.max(time, validatedAt);
  }
  return { locales, metrics: releaseMetrics, validatedAt: new Date(validatedAt).toISOString() };
}

async function main() {
  const root = path.resolve(__dirname, '..');
  const dist = path.join(root, 'dist');
  const read = (file) => JSON.parse(fs.readFileSync(path.join(root, file), 'utf8'));
  const release = read('build/cursor-release.json');
  const reports = Object.fromEntries(LOCALES.map((locale) => [locale, read(`build/cursor-compat-${locale}.json`)]));
  const languagePack = read('language-packs/source.json');
  const engineVersion = read('package.json').version;
  const sourceCommit = process.env.GITHUB_SHA;
  const productCommit = process.env.CURSOR_INSTALLED_COMMIT;
  const { locales, metrics, validatedAt } = validateInputs({ release, reports, languagePack, sourceCommit, engineVersion, productCommit });
  const packagePath = path.join(dist, PACKAGE);
  const size = fs.statSync(packagePath).size;
  if (!size || size > 32 * 1024 * 1024) throw new Error('Cursor 兼容包大小超出允许范围');
  const hasher = crypto.createHash('sha256');
  for await (const chunk of fs.createReadStream(packagePath)) hasher.update(chunk);
  const sha256 = hasher.digest('hex');
  const manifest = {
    schema: 1,
    channel: release.channel,
    platform: release.platform,
    version: release.version,
    productCommit,
    releaseCommit: release.commit,
    sourceCommit,
    engineVersion,
    validatedAt,
    metrics,
    languagePack: { repository: languagePack.repository, commit: languagePack.commit, license: languagePack.license },
    locales,
    assets: { [PACKAGE]: { sha256, size } },
  };
  fs.writeFileSync(path.join(dist, 'cursor-compat.json'), `${JSON.stringify(manifest, null, 2)}\n`);
  fs.writeFileSync(path.join(dist, 'SHA256SUMS-cursor.txt'), `${sha256}  ${PACKAGE}\n`);
  console.log(`已生成 Cursor ${release.version} (${productCommit.slice(0, 8)}) 兼容包清单`);
}

if (require.main === module) {
  main().catch((error) => {
    console.error(`[兼容包准备失败] ${error.message}`);
    process.exitCode = 1;
  });
}

module.exports = { validateInputs };
