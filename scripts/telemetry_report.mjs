#!/usr/bin/env node
import fs from 'node:fs';
import path from 'node:path';
import { spawnSync } from 'node:child_process';

const root = path.resolve(import.meta.dirname, '..');
const baselinePath = path.join(root, 'configs/benchmarks/telemetry_baseline.json');
const outputPath = process.env.TELEMETRY_OUTPUT ?? path.join(root, 'target/telemetry/telemetry-report.json');
const summaryPath = process.env.GITHUB_STEP_SUMMARY;
const baseline = JSON.parse(fs.readFileSync(baselinePath, 'utf8'));
const args = [
  'run', '--locked', '--release', '-p', 'hoops-cli', '--', 'calibrate',
  '--rule', process.env.TELEMETRY_RULE ?? 'nba',
  '--home', process.env.TELEMETRY_HOME ?? 'boston_five_out',
  '--away', process.env.TELEMETRY_AWAY ?? 'mile_high_hub',
  '--games', process.env.TELEMETRY_GAMES ?? '50',
  '--exp-id', process.env.TELEMETRY_EXP_ID ?? '11',
  '--seed', process.env.TELEMETRY_SEED ?? '42',
];
const started = Date.now();
const result = spawnSync('cargo', args, { cwd: root, encoding: 'utf8', maxBuffer: 32 * 1024 * 1024 });
let report = null;
try {
  report = JSON.parse(result.stdout.trim());
} catch {
  // A crash, panic, or malformed command response is infrastructure failure.
}
let status = 'BROKEN';
const drift = [];
if (report) {
  if (result.status === null || result.error || !report) {
    status = 'BROKEN';
  } else if (result.status === 1 && report.within_targets === false) {
    status = 'TRACKING';
  } else if (result.status === 0 && report.within_targets === true) {
    status = 'TRACKING';
  } else {
    status = 'BROKEN';
  }
  const metrics = report.realism ?? {};
  for (const [name, rule] of Object.entries(baseline.metrics)) {
    const value = metrics[name];
    if (typeof value !== 'number' || !Number.isFinite(value)) continue;
    if (Math.abs(value - rule.baseline) > rule.tolerance) drift.push({ name, value, ...rule });
  }
  if (drift.length) status = 'DRIFT_WARN';
}
const output = {
  status,
  exit_code: result.status,
  duration_ms: Date.now() - started,
  command: ['cargo', ...args],
  report,
  drift,
  stderr_tail: (result.stderr ?? '').slice(-4000),
};
fs.mkdirSync(path.dirname(outputPath), { recursive: true });
fs.writeFileSync(outputPath, `${JSON.stringify(output, null, 2)}\n`);
const lines = [
  '## Tier 3 telemetry',
  '',
  `**${status}**`,
  '',
  `- Exit code: \`${result.status ?? 'signal'}\``,
  `- Duration: ${output.duration_ms} ms`,
  `- Baseline: \`${path.relative(root, baselinePath)}\` (not modified)`,
];
if (drift.length) lines.push('', '| Metric | Value | Baseline | Tolerance |', '| --- | ---: | ---: | ---: |', ...drift.map((d) => `| ${d.name} | ${d.value} | ${d.baseline} | ${d.tolerance} |`));
if (summaryPath) fs.appendFileSync(summaryPath, `${lines.join('\n')}\n`);
console.log(lines.join('\n'));
