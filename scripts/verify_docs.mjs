#!/usr/bin/env node
// 文档门禁校验：
// 1. docs/ 与根目录 README.md 中的相对 Markdown 链接必须指向存在的文件。
// 2. docs/ 下的 Markdown 总字节数不得超过 12288 字节（优先用类型、测试与 lint 替代散文）。
// 3. docs/ 下的每个 Markdown 文档正文必须使用中文编写（去除代码块与行内代码后需包含中文字符）。

import { readdirSync, readFileSync, statSync, existsSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const docsDir = path.join(root, 'docs');
const MAX_DOCS_BYTES = 12288;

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
  const raw = readFileSync(file, 'utf8');
  const prose = raw
    .replace(/```[\s\S]*?```/g, '')
    .replace(/`[^`]*`/g, '');
  if (!/[\u4e00-\u9fff]/.test(prose)) {
    errors.push(`${path.relative(root, file)}: 文档正文必须使用中文编写。`);
  }
}

if (totalBytes > MAX_DOCS_BYTES) {
  errors.push(
    `docs/ 字节数超限：${totalBytes} > ${MAX_DOCS_BYTES} 字节。请优先将规则收敛到代码类型、测试或 lint 中。`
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
      errors.push(`${path.relative(root, file)}: 无效链接 -> ${target}`);
    }
  }
}

if (errors.length > 0) {
  console.error('verify_docs.mjs 校验失败：');
  for (const err of errors) console.error('  -', err);
  process.exit(1);
}

console.log(
  `verify_docs.mjs 校验通过（${docFiles.length} 个中文文档，${totalBytes}/${MAX_DOCS_BYTES} 字节，链接有效）。`
);
