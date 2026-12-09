'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const test = require('node:test');

const root = path.resolve(__dirname, '..');
const html = fs.readFileSync(path.join(root, 'desktop-sample', 'ui', 'index.html'), 'utf8');
const script = fs.readFileSync(path.join(root, 'desktop-sample', 'ui', 'app.js'), 'utf8');
const styles = fs.readFileSync(path.join(root, 'desktop-sample', 'ui', 'styles.css'), 'utf8');

test('Cursor compatibility card exposes build identity, validation and locale status', () => {
  for (const id of [
    'cursorCompatCard',
    'cursorCompatState',
    'cursorCompatVersion',
    'cursorCompatCommit',
    'cursorCompatEngineVersion',
    'cursorCompatAppPath',
    'cursorCompatEnginePath',
    'cursorCompatValidatedAt',
    'cursorCompatLocales',
    'cursorCompatMessage',
    'cursorCompatProgressStatus',
  ]) {
    assert.match(html, new RegExp(`id=["']${id}["']`));
  }
  assert.match(script, /invoke\("check_cursor_compatibility"\)/);
  assert.match(script, /status\.productCommit/);
  assert.match(script, /status\.locales\[locale\]/);
  assert.match(script, /accountUsageEmbedded/);
  assert.match(script, /status\.validatedAt/);
  assert.match(script, /status\.appDir/);
  assert.match(script, /status\.managedEnginePath/);
});

test('verified engine downloads default on while localization remains a separate action', () => {
  for (const id of [
    'cursorCompatAutoUpdate',
    'checkCursorCompatibilityButton',
    'updateCursorCompatibilityButton',
    'viewCursorCompatibilityButton',
    'cursorCompatProgress',
    'cursorCompatProgressText',
    'cursorCompatProgressValue',
    'cursorCompatProgressBar',
  ]) {
    assert.match(html, new RegExp(`id=["']${id}["']`));
  }
  assert.match(html, /不会安装或启用汉化, 也不会修改 Cursor 安装文件/);
  assert.match(html, /自动下载与本机匹配的已验证引擎/);
  assert.match(script, /window\.localStorage\.getItem\(CURSOR_COMPAT_AUTO_UPDATE_KEY\) !== "disabled"/);
  assert.match(script, /window\.localStorage\.setItem\(CURSOR_COMPAT_AUTO_UPDATE_KEY, enabled \? "enabled" : "disabled"\)/);
  assert.match(script, /CURSOR_COMPAT_CHECK_INTERVAL_MS = 30 \* 60 \* 1000/);
  assert.match(script, /invoke\("update_cursor_compatibility",\s*\{\s*request:\s*\{\s*expectedVersion: status\.version,\s*expectedProductCommit: status\.productCommit,\s*expectedAppDir: status\.appDir,\s*\},\s*\}\)/);
  assert.match(script, /cursor-compat-download-progress/);
  assert.match(script, /invoke\("open_cursor_compat_release", \{ url \}\)/);
  assert.match(script, /await refreshEnvironmentAndApps\(\);[\s\S]{0,180}setInterval\(\(\) => loadCursorCompatibilityStatus\(\)/);
  assert.match(styles, /\.cursor-compat-actions \[hidden\] \{ display: none; \}/);
});

test('compatibility checks and engine updates require initialization and a fresh validated identity', () => {
  assert.match(script, /if \(!state\.initialized\) return/);
  assert.match(script, /state\.initialized = true;\s*await refreshEnvironmentAndApps\(\)/);
  assert.match(script, /if \(state\.cursorCompatibilityChecking \|\| state\.cursorCompatibilityUpdating\) return/);
  assert.match(script, /if \(!invoke \|\| !state\.initialized \|\| state\.running \|\| state\.cursorCompatibilityChecking \|\| state\.cursorCompatibilityUpdating\) return/);
  assert.match(script, /status\?\.state === "available" && !status\.managedEngineCurrent/);
  assert.match(script, /status\.version && status\.productCommit && status\.appDir && status\.engineVersion/);
  assert.match(script, /state\.cursorCompatibilityAutoUpdate && cursorCompatibilityUpdateReady\(status\)/);
  assert.match(script, /request:\s*\{\s*expectedVersion: status\.version,[\s\S]*expectedProductCommit: status\.productCommit,[\s\S]*expectedAppDir: status\.appDir/);
  assert.match(script, /renderCursorCompatibility\(\{ state: "preview"/);
  assert.match(script, /loadCursorCompatibilityStatus\(\{ force: true \}\)/);
  assert.match(script, /const CURSOR_COMPAT_AUTO_UPDATE_KEY = .+;/);
  assert.match(script, /void updateCursorCompatibility\(\{ automatic: true \}\)/);
});
