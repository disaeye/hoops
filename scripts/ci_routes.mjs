// Conservative CI gate routing for the active workflow. Only pull requests may
// reduce the matrix; merge_group and push: main always run every gate.
export const GATE_NAMES = Object.freeze({
  'js-docs': 'JS, docs and static protocol checks',
  'rust-lint': 'Rust format and Clippy',
  'rust-fast': 'Rust fast tests',
  'rust-full': 'Rust Tier 2 tests',
  wasm: 'Native/WASM parity',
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

const DOCS_ONLY = /^(?:docs\/.*\.md|[^/]*\.md)$/;
const JS_ONLY_SCRIPTS = [
  /^scripts\/(?:live_ws_probe|viewer_frame_probe|build_matrix|filmroom_dump|filmroom_scan)\.mjs$/,
  /^scripts\/(?:sim_reference|test_fast)\.(?:sh|test\.mjs)$/,
];
const VIEWER_AND_BROWSER = [
  /^viewer\/.*\.(?:js|mjs|css|html)$/,
  /^scripts\/(?:test_viewer_browser|verify_viewer_browser|verify_viewer_p22|test_dev_local)\.mjs$/,
  /^scripts\/(?:dev_local|cargo_dev)\.sh$/,
];
const WASM_SCRIPTS = /^scripts\/(?:verify_wasm_matches\.(?:sh|test\.mjs)|verify_wasm\.mjs|wasm_step(?:\.test)?\.mjs|wasm_trace(?:\.test)?\.mjs|compare_wasm_engines\.mjs)$/;
const CORE_LOGIC_CRATES = /^crates\/(?:hoops-core\/src\/(?!wire_schema_v1\/|wasm_abi\.rs).*|hoops-core\/tests\/.*|hoops-config\/.*|hoops-output\/.*|hoops-audit\/.*|hoops-cli\/(?!tests\/gates\.rs$).*)$/;
const PROTOCOL_AND_ABI = /^crates\/(?:hoops-spec\/.*|hoops-core\/src\/wire_schema_v1\/.*|hoops-core\/src\/wasm_abi\.rs)$/;
const SERVER_AND_CONFIGS = /^(?:crates\/hoops-server\/.*|configs\/.*)$/;

function forPath(path) {
  if (DOCS_ONLY.test(path)) return ['js-docs'];
  if (JS_ONLY_SCRIPTS.some((re) => re.test(path))) return ['js-docs'];
  if (VIEWER_AND_BROWSER.some((re) => re.test(path))) return ['js-docs', 'browser'];
  if (WASM_SCRIPTS.test(path)) return ['js-docs', 'wasm'];
  if (PROTOCOL_AND_ABI.test(path)) return ['js-docs', 'rust-lint', 'rust-fast', 'rust-full', 'wasm'];
  if (SERVER_AND_CONFIGS.test(path)) return ALL_GATES;
  if (/^crates\/hoops-cli\/tests\/gates\.rs$/.test(path)) return ['js-docs', 'rust-lint', 'rust-fast'];
  if (CORE_LOGIC_CRATES.test(path)) return ['rust-lint', 'rust-fast'];
  return ALL_GATES;
}

export function routeGates(changedPaths, { event } = {}) {
  const paths = [...new Set(changedPaths)].filter((p) => p.length > 0);
  if (event !== 'pull_request' || paths.length === 0) return ALL_GATES;
  const gates = new Set();
  for (const path of paths) for (const gate of forPath(path)) gates.add(gate);
  return GATES.filter((gate) => gates.has(gate));
}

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
