#!/usr/bin/env node
// Enforce minimal, drift-free documentation:
// 1. Every relative markdown link in docs/ and root README.md must resolve to an existing file.
// 2. Total markdown prose under docs/ must stay within the empirical byte budget (2,048 bytes),
//    preventing unstructured specs that duplicate executable code/types/tests from creeping back.

import { readdirSync, readFileSync, statSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const docsDir = path.join(root, 'docs');
const MAX_DOCS_BYTES = 2048;

const errors = [];
const docFiles = existsSync(docsDir)
  ? readdirSync(docsDir)
      .filter((f) => f.endsWith('.md'))
      .sort()
      .map((f) => path.join(docsDir, f))
  : [];

let totalBytes = 0;
for (const file of docFiles) {
  totalBytes += statSync(file).size;
}
if (totalBytes > MAX_DOCS_BYTES) {
  errors.push(
    `docs/ prose budget exceeded: ${totalBytes} bytes > ${MAX_DOCS_BYTES} bytes. ` +
      'Convert enforceable rules into Rust types, tests, or lints instead of adding prose.'
  );
}

const filesToCheckLinks = [...docFiles];
const rootReadme = path.join(root, 'README.md');
if (existsSync(rootReadme)) {
  filesToCheckLinks.push(rootReadme);
}

const linkRe = /\[[^\]]*\]\(([^)#\s]+)(?:#[^)]*)?\)/g;
for (const file of filesToCheckLinks) {
  const text = readFileSync(file, 'utf8');
  const dir = path.dirname(file);
  for (const match of text.matchAll(linkRe)) {
    const target = match[1];
    if (/^(https?:|mailto:|data:)/i.test(target)) continue;
    const resolved = path.resolve(dir, target);
    if (!existsSync(resolved)) {
      errors.push(`${path.relative(root, file)}: broken link -> ${target}`);
    }
  }
}

if (errors.length > 0) {
  console.error('verify_docs.mjs failed:');
  for (const err of errors) console.error('  -', err);
  process.exit(1);
}

console.log(
  `verify_docs.mjs passed (${docFiles.length} doc file(s), ${totalBytes}/${MAX_DOCS_BYTES} bytes, all links valid).`
);
