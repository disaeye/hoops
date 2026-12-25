// Conservative CI gate routing for the `route` job of .github/workflows/ci.yml
// (approved and activated).
//
// Every change runs at least one gate, and anything that is not explicitly
// recognised runs all six blocking gates. Reducing a gate set is only allowed
// for paths whose entire effect is covered by the remaining gates:
//   - documentation edits are checked by `lint` (which runs verify_docs);
//   - viewer sources are exercised by `browser` plus `lint` (viewer unit tests);
//   - `configs/tunables/**` edits affect param governance (`lint`), core engine
//     invariants (`g0`), rules/physics (`g1`), counterfactuals (`g2`) and WASM
//     parity (`wasm`), without requiring Chromium viewer regression (`browser`);
//   - the WASM verification scripts only affect `wasm` (+ `lint`);
//   - the Chromium/dev scripts only affect `browser` (+ `lint`).
// Shared infrastructure (`scripts/check.sh`, `target_guard.sh`, docs verifier,
// `package.json`, `.node-version`, `.github/**`, toolchain, lockfile, other
// configs, crates) always routes to all six blocking gates. A script is routed
// by everything that executes it: `dev_local.sh`/`cargo_dev.sh` are run by the
// browser gate's `test_dev_local.mjs`, and `wasm_step.mjs` is imported by the
// wasm gate's `verify_wasm.mjs`. `ci_routed_workflow.test.mjs` walks every
// gate's commands in `scripts/check.sh` transitively and fails if a reached
// script is not routed to that gate. The merge queue and any event other than
// `pull_request` always run all blocking gates; the `required` aggregate job is
// untouched by routing, so a skipped gate cannot turn a run green.
export const GATE_NAMES = Object.freeze({
  lint: 'Format, Clippy and JS',
  g0: 'G0 invariants (determinism, 0-alloc, boundaries)',
  g1: 'G1 rules, physics and workspace tests',
  g2: 'G2 emergence counterfactuals',
  wasm: 'NBA and FIBA native/WASM parity',
  browser: 'Chromium viewer regression',
});
export const GATES = Object.freeze(Object.keys(GATE_NAMES));
export const ALL_GATES = GATES;

function matrixForGates(gates) {
  if (!gates.length || new Set(gates).size !== gates.length || !gates.every((gate) => GATES.includes(gate))) {
    throw new Error('empty or invalid CI gate set');
  }
  return { include: gates.map((gate) => ({ gate, name: GATE_NAMES[gate] })) };
}

const VIEWER_SOURCES = /^viewer\/.*\.(?:js|mjs|css|html)$/;
const TUNABLES_CONFIGS = /^configs\/tunables\//;
const ALWAYS_ALL = [
  /^scripts\/check\.sh$/,
  /^scripts\/target_guard\.sh$/,
  /^scripts\/verify_docs\.mjs$/,
  /^scripts\/ci_(?:routes(?:\.test)?\.mjs|workflow\.test\.mjs|routed_workflow\.test\.mjs)$/,
];
const LINT_ONLY = [
  /^docs\/.*\.md$/,
  /^[^/]*\.md$/,
  /^scripts\/live_ws_probe\.mjs$/,
  /^scripts\/viewer_frame_probe\.mjs$/,
  /^scripts\/sim_reference\.(?:sh|test\.mjs)$/,
  /^scripts\/build_matrix\.mjs$/,
  /^scripts\/test_fast\.(?:sh|test\.mjs)$/,
  /^scripts\/filmroom_(?:dump|scan)\.mjs$/,
];
const WASM_SCRIPTS = /^scripts\/(?:verify_wasm_matches\.(?:sh|test\.mjs)|verify_wasm\.mjs|wasm_step(?:\.test)?\.mjs|wasm_trace(?:\.test)?\.mjs|compare_wasm_engines\.mjs)$/;
const BROWSER_SCRIPTS = /^scripts\/(?:test_viewer_browser\.mjs|verify_viewer_(?:browser|p22)\.mjs|test_dev_local\.mjs|dev_local\.sh|cargo_dev\.sh)$/;

function forPath(path) {
  if (ALWAYS_ALL.some((re) => re.test(path))) return ALL_GATES;
  if (TUNABLES_CONFIGS.test(path)) return ['lint', 'g0', 'g1', 'g2', 'wasm'];
  if (WASM_SCRIPTS.test(path)) return ['lint', 'wasm'];
  if (BROWSER_SCRIPTS.test(path) || VIEWER_SOURCES.test(path)) return ['lint', 'browser'];
  if (LINT_ONLY.some((re) => re.test(path))) return ['lint'];
  return ALL_GATES;
}

/**
 * Gate set for a set of changed paths and the triggering event.
 * `event` is the GitHub event name; only `pull_request` may reduce the set.
 */
export function routeGates(changedPaths, { event } = {}) {
  const paths = [...new Set(changedPaths)].filter((p) => p.length > 0);
  // Only an explicit `pull_request` may reduce the set; an absent or unknown event runs everything.
  if (event !== 'pull_request' || paths.length === 0) return ALL_GATES;
  const gates = new Set();
  for (const path of paths) for (const gate of forPath(path)) gates.add(gate);
  return GATES.filter((gate) => gates.has(gate));
}

// CLI: `node scripts/ci_routes.mjs <base-ref> <head-ref>` prints a `matrix={...}` line for
// `$GITHUB_OUTPUT`. For a PR, compare the pinned base to the exact merge tree under test.
if (process.argv[1] === new URL(import.meta.url).pathname) {
  const event = process.env.GITHUB_EVENT_NAME;
  let gates = ALL_GATES;
  let error = null;
  if (event === 'pull_request') {
    const [base, head] = process.argv.slice(2);
    if (!base || !head) {
      error = 'usage: GITHUB_EVENT_NAME=pull_request node scripts/ci_routes.mjs <base-ref> <head-ref>';
    } else {
      try {
        const { execFileSync } = await import('node:child_process');
        const git = (...args) => execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'] });
        const resolveCommit = (ref) => git('rev-parse', '--verify', '--end-of-options', `${ref}^{commit}`).trim();
        // A rename may leave a gate-sensitive old path. With --no-renames, routing
        // sees both paths; NUL separation handles unusual Git filenames losslessly.
        const names = git('diff', '--name-only', '--no-renames', '-z', resolveCommit(base), resolveCommit(head), '--').split('\0');
        gates = routeGates(names, { event });
      } catch (cause) {
        error = `CI routing failed closed; no matrix emitted: ${cause.message}`;
      }
    }
  }
  if (error) {
    console.error(error);
    process.exitCode = 2;
  } else {
    console.log(`matrix=${JSON.stringify(matrixForGates(gates))}`);
  }
}
