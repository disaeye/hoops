#!/usr/bin/env node
// Viewer frame probe: drives the real Viewer through the same live and replay
// scenes on desktop and mobile, and reports client-side frame delivery, long
// tasks, CDP CPU/layout metrics and the top self-time functions per scene.
//
//   node scripts/viewer_frame_probe.mjs [--server PATH] [--label NAME] [--out FILE]
//        [--seconds 10] [--scenes desktop-live,mobile-live,desktop-replay,mobile-replay]
// Not a gate. It starts its own loopback server with a temporary data directory.
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { chromium } from 'playwright';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(__dirname, '..');
const { values } = parseArgs({
  options: {
    server: { type: 'string', default: path.join(root, process.env.CARGO_TARGET_DIR ?? 'target', 'release/hoops-server') },
    label: { type: 'string', default: 'run' }, out: { type: 'string' }, seconds: { type: 'string', default: '10' },
    scenes: { type: 'string', default: 'desktop-live,mobile-live,desktop-replay,mobile-replay' },
    viewer: { type: 'string', default: path.join(root, 'viewer') },
    counts: { type: 'boolean', default: false },
    screenshots: { type: 'string' },
  },
});
const seconds = Number(values.seconds);
const scenes = values.scenes.split(',');
const allowedScenes = new Set(['desktop-live', 'mobile-live', 'desktop-replay', 'mobile-replay']);
if (!Number.isFinite(seconds) || seconds < 1 || seconds > 60 || scenes.some((s) => !allowedScenes.has(s))) {
  throw new Error('seconds must be 1–60 and scenes must be desktop-live, mobile-live, desktop-replay or mobile-replay');
}
const REFRESH_HZ = 60; // Estimated frame slots, not a measured physical-display refresh rate.
const dataDir = await mkdtemp(path.join(tmpdir(), 'hoops-viewer-probe-'));
let server;
let serverDone;
let browser;
const stop = new AbortController();
for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => stop.abort(new Error(`interrupted by ${signal}`)));
const deadline = AbortSignal.any([stop.signal, AbortSignal.timeout((scenes.length * (seconds + 30) + 20) * 1000)]);
const report = { label: values.label, seconds, scenes: {} };
try {
  server = spawn(values.server, ['--bind', '127.0.0.1:0', '--data-dir', dataDir, '--configs-dir', path.join(root, 'configs'), '--viewer-dir', path.resolve(values.viewer)], { cwd: root, stdio: ['ignore', 'pipe', 'inherit'] });
  serverDone = once(server, 'close');
  serverDone.catch(() => {});
  let output = '';
  server.stdout.on('data', (bytes) => { output += bytes; });
  const readyDeadline = Date.now() + 15_000;
  while (!/listening on (http:\/\/127\.0\.0\.1:\d+)/.test(output)) {
    deadline.throwIfAborted();
    if (Date.now() > readyDeadline || server.exitCode !== null || server.signalCode !== null) throw new Error(`server did not start: ${output}`);
    await Promise.race([new Promise((resolve) => setTimeout(resolve, 20)), serverDone.then(() => { throw new Error(`server exited: ${output}`); })]);
  }
  const base = output.match(/listening on (http:\/\/127\.0\.0\.1:\d+)/)[1];
  browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });
  for (const scene of scenes) {
    const mobile = scene.startsWith('mobile');
    const replay = scene.endsWith('replay');
    const context = await browser.newContext(mobile
      ? { viewport: { width: 360, height: 760 }, isMobile: true, hasTouch: true, deviceScaleFactor: 2 }
      : { viewport: { width: 1280, height: 800 } });
    deadline.throwIfAborted();
    const page = await context.newPage();
    page.setDefaultTimeout(12_000);
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    const loc = (selector) => page.locator(selector);
    // Mobile navigates through the bottom bar; desktop shows launch/sims side by side and tabs the rest.
    const panel = async (name) => {
      if (mobile) await loc(`[data-panel="${name}"]`).click();
      else if (await loc(`.tab[data-tab="tab-${name}"]`).count()) await loc(`.tab[data-tab="tab-${name}"]`).click();
    };
    const waitStatus = (text) => page.waitForFunction((text) => document.querySelector('#conn-status').textContent.includes(text), text, { timeout: 20_000 });

    await page.goto(`${base}/`);
    await page.waitForFunction(() => !document.querySelector('#btn-launch').matches(':disabled'));
    await panel('launch');
    await loc('#cfg-seed').fill('42');
    if (replay) {
      // Launch a deterministic full archive rather than measuring a short forfeit.
      await loc('#cfg-mode').selectOption('full_trace');
      await loc('#cfg-max-ticks').fill('200000');
      await loc('#btn-launch').click();
      await waitStatus('录像已载入');
      await page.waitForFunction(() => Number(document.querySelector('#tick-slider').max) > 20000);
      await page.evaluate(() => {
        const slider = document.querySelector('#tick-slider');
        slider.value = '12000';
        slider.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await page.waitForFunction(() => Number(document.querySelector('#sb-tick').textContent) === 12000);
      await loc('#replay-speed').selectOption('1');
      if (await loc('#btn-play-pause').evaluate((el) => el.textContent.includes('播放'))) await loc('#btn-play-pause').click();
    } else {
      await loc('#cfg-pace').selectOption('5');
      await loc('#btn-launch').click();
      await waitStatus('直播已连接');
      await page.waitForFunction(() => Number(document.querySelector('#sb-tick').textContent) > 5);
    }

    // Settle, then instrument: a rAF counter, long-task observer and a CPU profile.
    await new Promise((resolve) => setTimeout(resolve, 1500));
    const cdp = await context.newCDPSession(page);
    await cdp.send('Performance.enable');
    await cdp.send('Profiler.enable');
    await cdp.send('Profiler.setSamplingInterval', { interval: 250 });
    await page.evaluate(() => {
      window.__probe = { timestamps: [], longTasks: 0, longTaskMs: 0, start: performance.now() };
      const tick = (ts) => { window.__probe.timestamps.push(ts); if (performance.now() - window.__probe.start < 120_000) requestAnimationFrame(tick); };
      requestAnimationFrame(tick);
      new PerformanceObserver((list) => { for (const entry of list.getEntries()) { window.__probe.longTasks += 1; window.__probe.longTaskMs += entry.duration; } }).observe({ type: 'longtask', buffered: false });
    });
    const metricsBefore = Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));
    const heapBefore = metricsBefore.JSHeapUsedSize;
    const tickAtStart = Number(await loc('#sb-tick').textContent());
    await cdp.send('Profiler.start');
    // Opt-in instrumentation changes the workload; do not mix it with timing samples.
    if (values.counts) await page.evaluate(() => {
      const proto = CanvasRenderingContext2D.prototype;
      window.__probe.measureTextCalls = 0;
      window.__probe.originalMeasureText = proto.measureText;
      proto.measureText = function (...args) {
        window.__probe.measureTextCalls += 1;
        return window.__probe.originalMeasureText.apply(this, args);
      };
    });
    const sample = await page.evaluate(async (seconds) => {
      let heapPeak = 0;
      const end = performance.now() + seconds * 1000;
      while (performance.now() < end) {
        heapPeak = Math.max(heapPeak, performance.memory.usedJSHeapSize);
        await new Promise((resolve) => setTimeout(resolve, 50));
      }
      if (window.__probe.originalMeasureText) CanvasRenderingContext2D.prototype.measureText = window.__probe.originalMeasureText;
      const { originalMeasureText, ...result } = window.__probe;
      void originalMeasureText;
      return { ...result, elapsedMs: performance.now() - window.__probe.start, heapPeak };
    }, seconds);
    const { profile } = await cdp.send('Profiler.stop');
    const metricsAfter = Object.fromEntries((await cdp.send('Performance.getMetrics')).metrics.map((m) => [m.name, m.value]));
    const delta = (name) => Math.round((metricsAfter[name] - metricsBefore[name]) * 10_000) / 10_000;
    const heapUsage = await cdp.send('Runtime.getHeapUsage');
    const browserCdp = await browser.newBrowserCDPSession();
    const processList = (await browserCdp.send('SystemInfo.getProcessInfo')).processInfo;
    await browserCdp.detach();
    // Chromium may have auxiliary renderer processes; report the aggregate
    // rather than pretending to identify the page's renderer.
    const rendererStatuses = await Promise.all(processList.filter((proc) => proc.type === 'renderer')
      .map((proc) => import('node:fs/promises').then((fs) => fs.readFile(`/proc/${proc.id}/status`, 'utf8')).catch(() => '')));
    const rendererRssKiB = rendererStatuses.reduce((sum, status) => sum + Number(/^VmRSS:\s+(\d+)/m.exec(status)?.[1] ?? 0), 0) || null;

    // Self time per function across the profile.
    const self = new Map();
    const byId = new Map(profile.nodes.map((n) => [n.id, n]));
    const total = profile.samples.length;
    for (const id of profile.samples) {
      const node = byId.get(id);
      const fn = node.callFrame.functionName || '(anonymous)';
      const url = (node.callFrame.url || '').replace(/^.*\/viewer\//, '').replace(/^.*\//, '');
      const key = `${fn} ${url}:${node.callFrame.lineNumber + 1}`;
      self.set(key, (self.get(key) ?? 0) + 1);
    }
    const top = [...self.entries()].sort((a, b) => b[1] - a[1]).slice(0, 14)
      .map(([fn, n]) => ({ fn, selfPct: Math.round((n / total) * 1000) / 10 }));
    const tickAtEnd = Number(await loc('#sb-tick').textContent());
    const intervals = sample.timestamps.slice(1).map((t, i) => t - sample.timestamps[i]);
    if (errors.length || tickAtEnd <= tickAtStart || !intervals.length || !total) throw new Error(`${scene}: invalid sample; tick ${tickAtStart}→${tickAtEnd}, errors=${errors.join('; ')}`);
    if (values.screenshots && replay) {
      await loc('#btn-play-pause').click();
      await page.evaluate(() => {
        const slider = document.querySelector('#tick-slider');
        slider.value = '12000';
        slider.dispatchEvent(new Event('input', { bubbles: true }));
      });
      await page.waitForFunction(() => Number(document.querySelector('#sb-tick').textContent) === 12000);
      await loc('#court-canvas').screenshot({ path: `${values.screenshots}-${scene}.png` });
    }
    report.scenes[scene] = {
      errors, elapsedMs: Math.round(sample.elapsedMs), tickAtStart, tickAtEnd,
      measureTextCalls: sample.measureTextCalls ?? null,
      rafFrames: sample.timestamps.length,
      estimated60HzSlots: Math.round((sample.elapsedMs / 1000) * REFRESH_HZ),
      estimatedMissed60HzSlots: Math.max(0, Math.round((sample.elapsedMs / 1000) * REFRESH_HZ) - sample.timestamps.length),
      rafIntervalsOver25ms: intervals.filter((ms) => ms > 25).length,
      rafIntervalsOver50ms: intervals.filter((ms) => ms > 50).length,
      maxRafIntervalMs: Math.round(Math.max(...intervals) * 10) / 10,
      longTasks: sample.longTasks, longTaskMs: Math.round(sample.longTaskMs),
      taskSeconds: delta('TaskDuration'), scriptSeconds: delta('ScriptDuration'), layoutSeconds: delta('LayoutDuration'), styleSeconds: delta('RecalcStyleDuration'),
      layouts: delta('LayoutCount'), styles: delta('RecalcStyleCount'),
      // Aggregate renderer RSS is an end-of-sample snapshot, not a peak.
      // The CDP heap is live JS heap; performance.memory's peak is approximate.
      rendererRssKiB,
      heapUsedMiB: Math.round((heapUsage.usedSize / 1_048_576) * 100) / 100,
      heapGrowthMiB: Math.round(((sample.heapPeak - heapBefore) / 1_048_576) * 100) / 100,
      top,
    };
    await context.close();
  }
} finally {
  await browser?.close();
  if (server && server.exitCode === null && server.signalCode === null) {
    server.kill('SIGTERM');
    const timer = setTimeout(() => server.kill('SIGKILL'), 3000);
    try { await serverDone; } finally { clearTimeout(timer); }
  }
  await rm(dataDir, { recursive: true, force: true });
}
const text = JSON.stringify(report);
console.log(text);
if (values.out) await writeFile(values.out, `${text}\n`);
