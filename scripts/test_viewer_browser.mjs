import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { writeSync } from 'node:fs';
import { access, mkdir, mkdtemp, open, rm } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..');
const target = path.resolve(root, process.env.CARGO_TARGET_DIR || 'target');
const serverBinary = path.join(target, 'release', process.platform === 'win32' ? 'hoops-server.exe' : 'hoops-server');
const outDir = path.join(target, 'verify', 'viewer');
const suites = ['verify_viewer_browser.mjs', 'verify_viewer_p22.mjs'];
const stop = new AbortController();
for (const name of ['SIGINT', 'SIGTERM']) {
  process.once(name, () => stop.abort(new Error(`browser verification interrupted by ${name}`)));
}
const signal = AbortSignal.any([stop.signal, AbortSignal.timeout(180_000)]);

function start(command, args, options) {
  const child = spawn(command, args, options);
  const done = once(child, 'close');
  done.catch(() => {}); // Cleanup also awaits children that fail to spawn.
  return { child, done };
}

async function terminate(process) {
  if (!process) return;
  const { child, done } = process;
  if (child.exitCode === null && child.signalCode === null && child.kill('SIGTERM')) {
    const timer = new AbortController();
    try {
      await Promise.race([done, delay(3000, null, { signal: timer.signal }).then(() => child.kill('SIGKILL'))]);
    } finally {
      timer.abort();
    }
  }
  await done;
}

async function run(suite) {
  signal.throwIfAborted();
  const dataDir = await mkdtemp(path.join(tmpdir(), 'hoops-viewer-ci-'));
  const logPath = path.join(outDir, `${path.basename(suite, '.mjs')}.server.log`);
  let log;
  let server;
  let browserTest;
  let lines;
  try {
    log = await open(logPath, 'a');
    await log.truncate();
    server = start(serverBinary, ['--bind', '127.0.0.1:0', '--data-dir', dataDir], {
      cwd: root,
      env: { ...process.env, RUST_LOG: 'hoops_server=info', NO_COLOR: '1' },
      stdio: ['ignore', 'pipe', log.fd],
    });
    // Keep draining stdout after finding the port, and report any later server exit.
    server.child.stdout.on('data', (chunk) => writeSync(log.fd, chunk));
    lines = createInterface({ input: server.child.stdout });
    const exited = server.done.then(([code, exitSignal]) => {
      throw new Error(`hoops-server exited (exit=${code}, signal=${exitSignal})`);
    });
    const ready = AbortSignal.any([signal, AbortSignal.timeout(15_000)]);
    const url = await Promise.race([
      (async () => {
        for await (const line of lines) {
          const match = line.match(/hoops-server listening on (http:\/\/127\.0\.0\.1:\d+)/);
          if (match) return `${match[1]}/`;
        }
        throw new Error('server log closed before readiness');
      })(),
      once(ready, 'abort').then(() => ready.throwIfAborted()),
      exited,
    ]);
    lines.close();
    const response = await fetch(new URL('/api/v1/health', url), { signal: AbortSignal.any([signal, AbortSignal.timeout(5000)]) });
    assert(response.ok && (await response.json()).ok === true, 'hoops-server health check failed');

    browserTest = start(process.execPath, ['--max-old-space-size=160', path.join(__dirname, suite), url], {
      cwd: root,
      env: { ...process.env, HOOPS_VIEWER_ARTIFACTS: outDir },
      stdio: 'inherit',
    });
    const [code, exitSignal] = await Promise.race([once(browserTest.child, 'exit', { signal }), exited]);
    assert.equal(code, 0, `${suite} failed (exit=${code}, signal=${exitSignal})`);
  } catch (error) {
    throw new Error(`${suite}: ${error.message} (server log: ${logPath})`, { cause: error });
  } finally {
    lines?.close();
    await Promise.allSettled([terminate(browserTest), terminate(server)]);
    await log?.close();
    await rm(dataDir, { recursive: true, force: true });
  }
}

await access(serverBinary).catch((error) => {
  throw new Error(`missing ${serverBinary}; run bash scripts/check.sh browser to build it`, { cause: error });
});
await mkdir(outDir, { recursive: true });
for (const suite of suites) await run(suite);
