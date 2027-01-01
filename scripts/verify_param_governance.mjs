#!/usr/bin/env node
// Hoops 参数治理门禁脚本（M5）：
// 1. 源码引用一致性守卫：
//    扫描 crates/hoops-core/src/ 对 EngineTunables 字段的生产代码引用，校验与
//    configs/tunables/param_registry.toml 的 status 字段严格一致：
//    - 排除边界 1：crates/hoops-core/src/wire_schema_v1/**（Wire 编解码层，非运行时消费）。
//    - 排除边界 2：源码中的 #[cfg(test)] 测试块（单测构造/断言不属于生产引用）。
//    - 排除边界 3：crates/hoops-core/src/tactics/mod.rs 中已绕过的旧 EPV/WP/协防三角/势场遗留函数
//      （follow_play_late_penalty / compute_help_triangle / evaluate_v_wp / evaluate_wp_hold /
//       epv_ft / epv_shoot_with_inputs / epv_drive_with_cached_best_pass / epv_pass /
//       epv_hold / evaluate_spacing_potential_field）。
//    - Meta 类别（tunables_schema_version）由 hoops-spec / hoops-config / wire_schema_v1 持有，
//      不要求在 hoops-core 生产物理/规则路径中出现。
//    - status = "deprecated_dead" 在排除上述边界后生产引用必须为 0（防止死参数被静默重新启用）。
//    - status = "active" / "active_sunset"（非 Meta）生产引用必须 >= 1（防止活跃参数退化为死参数）。
// 2. 机制/校准提交分离守卫（支持 --base <ref> 与 --allow-mixed）：
//    若同一次变更同时触及核心引擎机制（crates/hoops-core/src/{engine,physics,rules}/**）与
//    校准表（configs/tunables/default_v1.toml），默认报错提示拆分为“机制提交 + 校准提交”。

import { execFileSync } from 'node:child_process';
import { existsSync, readdirSync, readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

export const MAX_ACTIVE_CLASS_D_CAP = 12;

export const LEGACY_BYPASSED_TACTICS_FUNCTIONS = new Set([
  'follow_play_late_penalty',
  'compute_help_triangle',
  'evaluate_v_wp',
  'evaluate_wp_hold',
  'epv_ft',
  'epv_shoot_with_inputs',
  'epv_drive_with_cached_best_pass',
  'epv_pass',
  'epv_hold',
  'evaluate_spacing_potential_field',
]);

const MECHANISM_PATH_RE = /^crates\/hoops-core\/src\/(engine|physics|rules)\//;
const CALIBRATION_TABLE_PATH = 'configs/tunables/default_v1.toml';

/**
 * 解析 configs/tunables/default_v1.toml 的顶级参数键列表。
 */
export function parseDefaultTunablesKeys(tomlText) {
  const keys = [];
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const line = rawLine.replace(/#.*$/, '').trim();
    if (!line || line.startsWith('[')) continue;
    const match = line.match(/^([a-zA-Z0-9_]+)\s*=/);
    if (match) keys.push(match[1]);
  }
  return keys;
}

/**
 * 解析 configs/tunables/param_registry.toml（零外部依赖的轻量严格解析器）。
 */
export function parseParamRegistryToml(tomlText) {
  const result = {
    registry_schema_version: 1,
    max_active_class_d: MAX_ACTIVE_CLASS_D_CAP,
    params: [],
  };

  let current = null;
  for (const rawLine of tomlText.split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    if (trimmed === '[[param]]') {
      current = {};
      result.params.push(current);
      continue;
    }

    const eqIdx = trimmed.indexOf('=');
    if (eqIdx === -1) continue;
    const key = trimmed.slice(0, eqIdx).trim();
    const rawVal = trimmed.slice(eqIdx + 1).trim();

    let value;
    if (rawVal.startsWith('"') && rawVal.endsWith('"')) {
      value = rawVal.slice(1, -1);
    } else if (rawVal === 'true') {
      value = true;
    } else if (rawVal === 'false') {
      value = false;
    } else if (/^-?\d+(\.\d+)?$/.test(rawVal)) {
      value = Number(rawVal);
    } else {
      value = rawVal;
    }

    if (current === null) {
      result[key] = value;
    } else {
      current[key] = value;
    }
  }

  return result;
}

/**
 * 去除 Rust 源码中的注释（保留行号对齐）以及 #[cfg(test)] 块。
 */
export function stripCommentsAndCfgTestBlocks(rustSource) {
  // 1. 剥离块注释 /* ... */（保留换行符以保持行号）
  const withoutBlockComments = rustSource.replace(/\/\*[\s\S]*?\*\//g, (m) =>
    m.replace(/[^\n]/g, ' ')
  );

  // 2. 逐行剥离 // 行注释与 #[cfg(test)] 块
  const lines = withoutBlockComments.split(/\r?\n/);
  const kept = [];
  let inTestBlock = false;
  let braceDepth = 0;
  let sawCfgTest = false;

  for (let i = 0; i < lines.length; i++) {
    const rawLine = lines[i];
    const code = rawLine.replace(/\/\/.*$/, '');
    const trimmed = code.trim();

    if (!inTestBlock) {
      if (/^#\[cfg\(test\)\]/.test(trimmed)) {
        sawCfgTest = true;
        if (code.includes('{')) {
          inTestBlock = true;
          braceDepth = countChar(code, '{') - countChar(code, '}');
          if (braceDepth <= 0) {
            inTestBlock = false;
            sawCfgTest = false;
          }
        }
        kept.push('');
        continue;
      }

      if (sawCfgTest) {
        if (code.includes('{')) {
          inTestBlock = true;
          braceDepth = countChar(code, '{') - countChar(code, '}');
          if (braceDepth <= 0) {
            inTestBlock = false;
            sawCfgTest = false;
          }
        } else if (trimmed.endsWith(';')) {
          sawCfgTest = false;
        }
        kept.push('');
        continue;
      }

      kept.push(code);
    } else {
      braceDepth += countChar(code, '{') - countChar(code, '}');
      if (braceDepth <= 0) {
        inTestBlock = false;
        sawCfgTest = false;
      }
      kept.push('');
    }
  }

  return kept;
}

/**
 * 剥离 tactics/mod.rs 中已绕过的旧函数体（保留其余活跃函数如 shot_windup_params 引用）。
 */
export function stripBypassedTacticsFunctions(lines) {
  const result = [];
  let skippingFn = false;
  let braceDepth = 0;
  let awaitingBody = false;

  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    if (!skippingFn && !awaitingBody) {
      const fnMatch = line.match(/^\s*(?:pub(?:\([^)]*\))?\s+)?fn\s+([a-zA-Z0-9_]+)\b/);
      if (fnMatch && LEGACY_BYPASSED_TACTICS_FUNCTIONS.has(fnMatch[1])) {
        if (line.includes('{')) {
          skippingFn = true;
          braceDepth = countChar(line, '{') - countChar(line, '}');
          if (braceDepth <= 0) skippingFn = false;
        } else {
          awaitingBody = true;
        }
        result.push('');
        continue;
      }
      result.push(line);
    } else if (awaitingBody) {
      if (line.includes('{')) {
        awaitingBody = false;
        skippingFn = true;
        braceDepth = countChar(line, '{') - countChar(line, '}');
        if (braceDepth <= 0) skippingFn = false;
      }
      result.push('');
    } else {
      braceDepth += countChar(line, '{') - countChar(line, '}');
      if (braceDepth <= 0) skippingFn = false;
      result.push('');
    }
  }

  return result;
}

function countChar(str, ch) {
  let n = 0;
  for (let i = 0; i < str.length; i++) {
    if (str[i] === ch) n++;
  }
  return n;
}

function walkRsFiles(dir) {
  const out = [];
  if (!existsSync(dir)) return out;
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      out.push(...walkRsFiles(full));
    } else if (entry.isFile() && entry.name.endsWith('.rs')) {
      out.push(full);
    }
  }
  return out.sort();
}

/**
 * 扫描 crates/hoops-core/src 下各参数键的生产代码引用（已排除 wire_schema_v1、#[cfg(test)] 与 tactics/mod.rs 遗留函数）。
 */
export function scanCoreSourceRefs(coreSrcDir, keys) {
  const refs = new Map();
  for (const k of keys) refs.set(k, []);

  const rsFiles = walkRsFiles(coreSrcDir);
  for (const filePath of rsFiles) {
    const rel = path.relative(coreSrcDir, filePath).split(path.sep).join('/');
    // 排除边界 1：Wire 编解码层（仅序列化/反序列化，非运行时消费）
    if (rel === 'wire_schema_v1' || rel.startsWith('wire_schema_v1/')) {
      continue;
    }

    const raw = readFileSync(filePath, 'utf8');
    // 排除边界 2：注释与 #[cfg(test)] 测试块
    let lines = stripCommentsAndCfgTestBlocks(raw);

    // 排除边界 3：tactics/mod.rs 中已绕过的旧 EPV/WP/协防三角/势场遗留函数
    if (rel === 'tactics/mod.rs') {
      lines = stripBypassedTacticsFunctions(lines);
    }

    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (!line.includes('.')) continue;
      for (const k of keys) {
        const re = new RegExp(`\\.${k}\\b`);
        if (re.test(line)) {
          refs.get(k).push(`${rel}:${i + 1}`);
        }
      }
    }
  }

  return refs;
}

/**
 * 校验注册表与源码引用、default_v1.toml 键集、以及活跃 D 类上限的一致性。
 */
export function checkSourceConsistency({ defaultKeys, registry, refsByKey }) {
  const errors = [];
  const defaultSet = new Set(defaultKeys);
  const seenKeys = new Set();
  let activeClassDCount = 0;

  const effectiveCap = Math.min(
    Number(registry.max_active_class_d ?? MAX_ACTIVE_CLASS_D_CAP),
    MAX_ACTIVE_CLASS_D_CAP
  );
  if (Number(registry.max_active_class_d) > MAX_ACTIVE_CLASS_D_CAP) {
    errors.push(
      `param_registry.toml max_active_class_d (${registry.max_active_class_d}) 超过基线上限 ${MAX_ACTIVE_CLASS_D_CAP}`
    );
  }

  for (const entry of registry.params) {
    const { key, class: paramClass, status } = entry;
    if (!key) {
      errors.push('param_registry.toml 存在缺少 key 的 [[param]] 条目');
      continue;
    }
    if (seenKeys.has(key)) {
      errors.push(`param_registry.toml 重复登记键 '${key}'`);
      continue;
    }
    seenKeys.add(key);

    if (!defaultSet.has(key)) {
      errors.push(`param_registry.toml 包含 default_v1.toml 中不存在的多余键 '${key}'`);
      continue;
    }

    const refs = refsByKey.get(key) ?? [];

    if (paramClass === 'Meta') {
      continue;
    }

    if (status === 'deprecated_dead') {
      if (refs.length > 0) {
        errors.push(
          `死参数被静默重新启用：'${key}' 标注为 deprecated_dead，但在生产代码中存在 ${refs.length} 处引用 (${refs.slice(0, 3).join(', ')})`
        );
      }
    } else if (status === 'active' || status === 'active_sunset') {
      if (paramClass === 'D') {
        activeClassDCount += 1;
      }
      if (refs.length === 0) {
        errors.push(
          `活跃参数退化为死参数：'${key}' 标注为 ${status}，但在 crates/hoops-core/src/ 生产代码中 0 引用`
        );
      }
    } else {
      errors.push(`param_registry.toml 键 '${key}' 存在未知 status '${status}'`);
    }
  }

  for (const key of defaultKeys) {
    if (!seenKeys.has(key)) {
      errors.push(`param_registry.toml 漏登记 default_v1.toml 键 '${key}'`);
    }
  }

  if (activeClassDCount > effectiveCap) {
    errors.push(
      `活跃 D 类参数数量 (${activeClassDCount}) 超过上限 (${effectiveCap})，违反“只减不增”护栏`
    );
  }

  return {
    ok: errors.length === 0,
    errors,
    stats: {
      totalKeys: defaultKeys.length,
      registeredKeys: seenKeys.size,
      activeClassDCount,
      deprecatedDeadCount: registry.params.filter((p) => p.status === 'deprecated_dead').length,
    },
  };
}

/**
 * 功能 2：机制/校准提交分离守卫。
 * 若同一次变更同时修改核心引擎机制（crates/hoops-core/src/{engine,physics,rules}/**）与
 * 校准表（configs/tunables/default_v1.toml），默认报错提示拆分为“机制提交 + 校准提交”。
 */
export function checkMechanismCalibrationSeparation(changedFiles, { allowMixed = false } = {}) {
  const normalized = changedFiles
    .map((f) => f.trim().replace(/\\/g, '/'))
    .filter(Boolean);

  const mechanismFiles = normalized.filter((f) => MECHANISM_PATH_RE.test(f));
  const touchesCalibration = normalized.includes(CALIBRATION_TABLE_PATH);

  if (mechanismFiles.length > 0 && touchesCalibration) {
    const sample = mechanismFiles.slice(0, 5).join(', ');
    if (allowMixed) {
      return {
        ok: true,
        warnings: [
          `[allow-mixed 应急放行] 本次变更同时包含核心机制 (${sample}) 与校准表 (${CALIBRATION_TABLE_PATH})，请在提交说明中记录应急原因。`,
        ],
        errors: [],
        mechanismFiles,
        touchesCalibration,
      };
    }
    return {
      ok: false,
      warnings: [],
      errors: [
        `检测到机制与校准混合提交：同时修改了核心引擎机制 (${sample}) 与校准表 (${CALIBRATION_TABLE_PATH})。请拆分为“机制提交 + 校准提交”（应急情况可显式传入 --allow-mixed 并记录说明）。`,
      ],
      mechanismFiles,
      touchesCalibration,
    };
  }

  return {
    ok: true,
    warnings: [],
    errors: [],
    mechanismFiles,
    touchesCalibration,
  };
}

function getGitChangedFiles(repoRoot, baseRef) {
  const files = new Set();
  if (baseRef) {
    const diffOut = execFileSync('git', ['diff', '--name-only', `${baseRef}...HEAD`], {
      cwd: repoRoot,
      encoding: 'utf8',
    });
    for (const line of diffOut.split(/\r?\n/)) {
      if (line.trim()) files.add(line.trim());
    }
  }
  // 同时包含当前工作区已暂存与未暂存的变更
  for (const args of [
    ['diff', '--name-only'],
    ['diff', '--cached', '--name-only'],
  ]) {
    const out = execFileSync('git', args, { cwd: repoRoot, encoding: 'utf8' });
    for (const line of out.split(/\r?\n/)) {
      if (line.trim()) files.add(line.trim());
    }
  }
  return [...files].sort();
}

export function parseCliArgs(argv) {
  let baseRef = null;
  let allowMixed = false;
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (arg === '--base') {
      baseRef = argv[++i] ?? null;
      if (!baseRef) {
        throw new Error('--base 需要指定 Git ref（例如 --base main 或 --base HEAD~1）');
      }
    } else if (arg.startsWith('--base=')) {
      baseRef = arg.slice('--base='.length);
    } else if (arg === '--allow-mixed') {
      allowMixed = true;
    } else if (arg === '-h' || arg === '--help') {
      return { help: true, baseRef, allowMixed };
    } else {
      throw new Error(`未知参数: ${arg}`);
    }
  }
  return { help: false, baseRef, allowMixed };
}

export function runGovernanceCheck(repoRoot, { baseRef = null, allowMixed = false } = {}) {
  const defaultTomlPath = path.join(repoRoot, CALIBRATION_TABLE_PATH);
  const registryTomlPath = path.join(repoRoot, 'configs/tunables/param_registry.toml');
  const coreSrcDir = path.join(repoRoot, 'crates/hoops-core/src');

  const defaultKeys = parseDefaultTunablesKeys(readFileSync(defaultTomlPath, 'utf8'));
  const registry = parseParamRegistryToml(readFileSync(registryTomlPath, 'utf8'));
  const refsByKey = scanCoreSourceRefs(coreSrcDir, defaultKeys);

  const consistency = checkSourceConsistency({ defaultKeys, registry, refsByKey });

  let separation = {
    ok: true,
    warnings: [],
    errors: [],
    mechanismFiles: [],
    touchesCalibration: false,
  };
  if (baseRef !== null) {
    const changedFiles = getGitChangedFiles(repoRoot, baseRef);
    separation = checkMechanismCalibrationSeparation(changedFiles, { allowMixed });
  } else {
    // 无 --base 时仍检查当前工作区是否意外同时改了机制代码与 default_v1.toml
    try {
      const workingFiles = getGitChangedFiles(repoRoot, null);
      separation = checkMechanismCalibrationSeparation(workingFiles, { allowMixed });
    } catch {
      // 非 git 目录时跳过工作区 diff 检查
    }
  }

  return {
    ok: consistency.ok && separation.ok,
    errors: [...consistency.errors, ...separation.errors],
    warnings: [...separation.warnings],
    stats: consistency.stats,
  };
}

function main() {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
  let opts;
  try {
    opts = parseCliArgs(process.argv.slice(2));
  } catch (err) {
    console.error(`verify_param_governance.mjs 参数错误：${err.message}`);
    process.exit(2);
  }

  if (opts.help) {
    console.log(
      '用法: node scripts/verify_param_governance.mjs [--base <git-ref>] [--allow-mixed]'
    );
    process.exit(0);
  }

  const report = runGovernanceCheck(repoRoot, opts);
  for (const warn of report.warnings) {
    console.warn(`警告: ${warn}`);
  }
  if (!report.ok) {
    console.error('verify_param_governance.mjs 校验失败：');
    for (const err of report.errors) {
      console.error('  -', err);
    }
    process.exit(1);
  }

  console.log(
    `verify_param_governance.mjs 校验通过（${report.stats.registeredKeys}/${report.stats.totalKeys} 参数一致，活跃 D 类 ${report.stats.activeClassDCount}/${MAX_ACTIVE_CLASS_D_CAP}，死参数 ${report.stats.deprecatedDeadCount}）。`
  );
}

const isDirectExecution =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isDirectExecution) {
  main();
}
