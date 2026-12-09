#!/usr/bin/env node
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { validateTranslationPack, sha256, REPOSITORY, LOCALES } = require('./sync-vscode-language-packs');

const root = path.resolve(process.argv[2] || path.join(__dirname, '..'), 'language-packs');
const metadataPath = path.join(root, 'source.json');
const metadata = JSON.parse(fs.readFileSync(metadataPath, 'utf8'));

if (!metadata || metadata.schema !== 1
  || metadata.repository !== REPOSITORY
  || metadata.license !== 'MIT'
  || typeof metadata.commit !== 'string'
  || !/^[0-9a-f]{40}$/.test(metadata.commit)
  || !metadata.files || typeof metadata.files !== 'object' || Array.isArray(metadata.files)
  || !metadata.sourceFiles || typeof metadata.sourceFiles !== 'object' || Array.isArray(metadata.sourceFiles)) {
  throw new Error('Microsoft language pack provenance metadata is invalid');
}

const licensePath = path.join(root, 'LICENSE.md');
const licenseBytes = fs.readFileSync(licensePath);
const license = licenseBytes.toString('utf8');
if (!/MIT License/.test(license) || !/Copyright \(c\) Microsoft Corporation/.test(license)
  || metadata.sourceFiles['LICENSE.md'] !== sha256(licenseBytes)) {
  throw new Error('Microsoft language pack MIT license is missing or does not match source metadata');
}

for (const [locale, sourceDirectory] of Object.entries(LOCALES)) {
  const relative = `${locale}/translations/main.i18n.json`;
  const record = metadata.files[relative];
  const sourceFile = `i18n/${sourceDirectory}/translations/main.i18n.json`;
  if (!record || typeof record.sha256 !== 'string' || !/^[0-9a-f]{64}$/.test(record.sha256)
    || metadata.sourceFiles[sourceFile] !== record.sha256) {
    throw new Error(`Microsoft ${locale} language pack metadata is invalid`);
  }
  const file = path.join(root, ...relative.split('/'));
  const bytes = fs.readFileSync(file);
  if (sha256(bytes) !== record.sha256) {
    throw new Error(`Microsoft ${locale} language pack SHA256 does not match source metadata`);
  }
  if (validateTranslationPack(locale, bytes) !== record.entries) {
    throw new Error(`Microsoft ${locale} language pack entry count does not match source metadata`);
  }
}

console.log(`vscode-loc ${metadata.commit} provenance and language pack hashes verified.`);
