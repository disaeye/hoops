import test from 'node:test';
import assert from 'node:assert/strict';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  MAX_ACTIVE_CLASS_D_CAP,
  checkMechanismCalibrationSeparation,
  checkSourceConsistency,
  parseCliArgs,
  runGovernanceCheck,
  stripBypassedTacticsFunctions,
  stripCommentsAndCfgTestBlocks,
} from './verify_param_governance.mjs';

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');

test('real repository passes full parameter governance check', () => {
  const report = runGovernanceCheck(repoRoot);
  assert.equal(report.ok, true, `unexpected governance errors: ${report.errors.join('; ')}`);
  assert.equal(report.stats.totalKeys, 117);
  assert.equal(report.stats.registeredKeys, 117);
  assert.equal(report.stats.activeClassDCount, 12);
  assert.equal(report.stats.deprecatedDeadCount, 46);
});

test('stripCommentsAndCfgTestBlocks ignores comments and #[cfg(test)] blocks', () => {
  const src = `
    fn prod_fn(t: &EngineTunables) -> f64 {
        // t.decision.pace_tempo_scale
        /* t.referee.sym_perturbation_sigma */
        t.resolution.rebound_sigma_m
    }

    #[cfg(test)]
    mod tests {
        fn helper(t: &EngineTunables) -> f64 {
            t.decision.pace_tempo_scale
        }
    }

    fn after_test(t: &EngineTunables) -> f64 {
        t.resolution.steal_hazard_base
    }
  `;
  const lines = stripCommentsAndCfgTestBlocks(src).join('\n');
  assert.match(lines, /\.rebound_sigma_m\b/);
  assert.match(lines, /\.steal_hazard_base\b/);
  assert.doesNotMatch(lines, /\.pace_tempo_scale\b/);
  assert.doesNotMatch(lines, /\.sym_perturbation_sigma\b/);
});

test('stripBypassedTacticsFunctions excludes legacy functions while preserving active ones', () => {
  const lines = [
    'pub fn active_helper(t: &EngineTunables) -> f64 {',
    '    t.physics.shot_windup_params[3]',
    '}',
    'pub fn evaluate_v_wp(t: &EngineTunables) -> f64 {',
    '    let x = t.decision.wp_avg_poss_ds;',
    '    x',
    '}',
    'fn epv_hold(t: &EngineTunables) -> f64 {',
    '    t.decision.epv_halfcourt_base',
    '}',
  ];
  const stripped = stripBypassedTacticsFunctions(lines).join('\n');
  assert.match(stripped, /\.shot_windup_params\b/);
  assert.doesNotMatch(stripped, /\.wp_avg_poss_ds\b/);
  assert.doesNotMatch(stripped, /\.epv_halfcourt_base\b/);
});

test('checkSourceConsistency detects dead parameter re-enablement and dead active parameters', () => {
  const defaultKeys = ['tunables_schema_version', 'active_p', 'dead_p'];
  const baseRegistry = {
    registry_schema_version: 1,
    max_active_class_d: MAX_ACTIVE_CLASS_D_CAP,
    params: [
      { key: 'tunables_schema_version', class: 'Meta', status: 'active' },
      { key: 'active_p', class: 'B', status: 'active' },
      { key: 'dead_p', class: 'D', status: 'deprecated_dead' },
    ],
  };

  // Valid baseline
  const okRes = checkSourceConsistency({
    defaultKeys,
    registry: baseRegistry,
    refsByKey: new Map([
      ['tunables_schema_version', []],
      ['active_p', ['resolve/mod.rs:10']],
      ['dead_p', []],
    ]),
  });
  assert.equal(okRes.ok, true);

  // Dead param silently re-enabled
  const revivedRes = checkSourceConsistency({
    defaultKeys,
    registry: baseRegistry,
    refsByKey: new Map([
      ['tunables_schema_version', []],
      ['active_p', ['resolve/mod.rs:10']],
      ['dead_p', ['engine/mod.rs:42']],
    ]),
  });
  assert.equal(revivedRes.ok, false);
  assert.match(revivedRes.errors[0], /死参数被静默重新启用/);

  // Active param with 0 production references
  const staleRes = checkSourceConsistency({
    defaultKeys,
    registry: baseRegistry,
    refsByKey: new Map([
      ['tunables_schema_version', []],
      ['active_p', []],
      ['dead_p', []],
    ]),
  });
  assert.equal(staleRes.ok, false);
  assert.match(staleRes.errors[0], /活跃参数退化为死参数/);

  // Missing key in registry
  const missingRes = checkSourceConsistency({
    defaultKeys: [...defaultKeys, 'unregistered_p'],
    registry: baseRegistry,
    refsByKey: new Map([
      ['tunables_schema_version', []],
      ['active_p', ['resolve/mod.rs:10']],
      ['dead_p', []],
      ['unregistered_p', ['resolve/mod.rs:20']],
    ]),
  });
  assert.equal(missingRes.ok, false);
  assert.match(missingRes.errors[0], /漏登记/);
});

test('checkMechanismCalibrationSeparation enforces split commits and supports --allow-mixed', () => {
  // Mechanism-only commit passes
  assert.equal(
    checkMechanismCalibrationSeparation([
      'crates/hoops-core/src/engine/l1_physics/physics.rs',
    ]).ok,
    true
  );

  // Calibration-only commit passes
  assert.equal(
    checkMechanismCalibrationSeparation([
      'configs/tunables/default_v1.toml',
      'configs/tunables/param_registry.toml',
    ]).ok,
    true
  );

  // Mixed mechanism + default_v1.toml fails by default
  const mixedFail = checkMechanismCalibrationSeparation([
    'crates/hoops-core/src/engine/l2_rules/shot_execution.rs',
    'configs/tunables/default_v1.toml',
  ]);
  assert.equal(mixedFail.ok, false);
  assert.match(mixedFail.errors[0], /机制提交 \+ 校准提交/);

  // Mixed physics/rules path + default_v1.toml also fails
  const mixedRulesFail = checkMechanismCalibrationSeparation([
    'crates/hoops-core/src/rules/foul.rs',
    'configs/tunables/default_v1.toml',
  ]);
  assert.equal(mixedRulesFail.ok, false);

  // Emergency override with --allow-mixed passes with warning
  const mixedAllowed = checkMechanismCalibrationSeparation(
    [
      'crates/hoops-core/src/engine/l1_physics/kinematics.rs',
      'configs/tunables/default_v1.toml',
    ],
    { allowMixed: true }
  );
  assert.equal(mixedAllowed.ok, true);
  assert.equal(mixedAllowed.warnings.length, 1);
  assert.match(mixedAllowed.warnings[0], /allow-mixed/);
});

test('parseCliArgs handles --base and --allow-mixed flags', () => {
  assert.deepEqual(parseCliArgs([]), { help: false, baseRef: null, allowMixed: false });
  assert.deepEqual(parseCliArgs(['--base', 'main', '--allow-mixed']), {
    help: false,
    baseRef: 'main',
    allowMixed: true,
  });
  assert.deepEqual(parseCliArgs(['--base=HEAD~1']), {
    help: false,
    baseRef: 'HEAD~1',
    allowMixed: false,
  });
  assert.throws(() => parseCliArgs(['--base']), /--base/);
  assert.throws(() => parseCliArgs(['--unknown']), /未知参数/);
});
