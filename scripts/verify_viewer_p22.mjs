// P2.2 real-browser verification (ARCH §10.5): seven tactical layers, own-side coach sidecar
// panel (post-game SCD1 bundle and live 0x03 composites), narrative filters/jump, bookmarks,
// and the spectator negative. Run against a standalone server:
//   PLAYWRIGHT_CHROMIUM_EXECUTABLE=<chrome> node scripts/verify_viewer_p22.mjs http://127.0.0.1:38110/
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { chromium } from 'playwright';
import { decodeHps1Header, decodePublicFrameV1 } from '../viewer/codec.js';

const url = process.argv[2] ?? 'http://127.0.0.1:38110/';
const outDir = path.resolve(process.env.HOOPS_VIEWER_ARTIFACTS ?? 'target/verify/viewer');
fs.mkdirSync(outDir, { recursive: true });
const browser = await chromium.launch({ executablePath: process.env.PLAYWRIGHT_CHROMIUM_EXECUTABLE });

try {
  const context = await browser.newContext({ viewport: { width: 1280, height: 900 }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const loc = (selector) => page.locator(selector);
  // Mobile nav buttons only exist below 1024px; on desktop the inspector drawer auto-collapses during full-trace playback.
  const panel = async (name) => {
    const button = loc(`[data-panel="${name}"]`);
    if (await button.isVisible()) {
      await button.click();
      return;
    }
    if (['launch', 'coach', 'sims', 'models'].includes(name) && await loc('#inspector-drawer').isHidden()) {
      await loc('#btn-inspector-toggle').click();
    }
  };
  const waitEnabled = (id) => page.waitForFunction((id) => !document.querySelector(id).matches(':disabled'), id);
  const waitText = async (id, text) => {
    try {
      await page.waitForFunction(([id, text]) => document.querySelector(id).textContent.includes(text), [id, text], { timeout: 20_000 });
    } catch (error) {
      throw new Error(`${id} never contained "${text}": ${await loc(id).textContent()}；页面提示：${await loc('#action-status').textContent()}；连接：${await loc('#conn-status').textContent()}；浏览器错误：${errors.join(' | ')}`, { cause: error });
    }
  };
  const shot = async (name) => {
    const file = path.join(outDir, name);
    await page.screenshot({ path: file });
    return file;
  };
  const setSlider = async (tick) => {
    await page.evaluate((tick) => {
      const slider = document.querySelector('#tick-slider');
      slider.value = String(tick);
      slider.dispatchEvent(new Event('input', { bubbles: true }));
    }, tick);
  };
  const currentTick = () => loc('#sb-tick').textContent().then(Number);

  let header;
  let frame;
  let composites = 0;
  page.on('websocket', (socket) => socket.on('framereceived', ({ payload }) => {
    if (typeof payload === 'string') return;
    if (payload[0] === 1) header = decodeHps1Header(payload.subarray(1));
    if (payload[0] === 2) frame = decodePublicFrameV1(payload.subarray(1), header.roster_count);
    if (payload[0] === 3) {
      composites += 1;
      frame = decodePublicFrameV1(payload.subarray(46), header.roster_count);
    }
  }));

  await page.goto(url);
  await waitEnabled('#btn-launch');
  assert.equal(await loc('#role-select').inputValue(), 'home', 'default role is the home coach');

  // ---- Post-game: full-trace match, own-side sidecars via the SCD1 bundle ----------------------
  await panel('launch');
  await loc('#cfg-mode').selectOption('full_trace');
  await loc('#cfg-rule').selectOption('nba');
  if (await loc('#cfg-away').inputValue() === 'boston_five_out') {
    // The viewer disables mirror-match options; free the intended home team first.
    const initialHome = await loc('#cfg-home').inputValue();
    await loc('#cfg-away').selectOption(initialHome === 'mile_high_hub' ? 'twin_towers_grit' : 'mile_high_hub');
  }
  await loc('#cfg-home').selectOption('boston_five_out');
  await loc('#cfg-away').selectOption('mile_high_hub');
  await loc('#cfg-seed').fill('33');
  await loc('#cfg-max-ticks').fill('200000');
  await loc('#btn-launch').click();
  await waitText('#conn-status', '录像已载入');
  await waitEnabled('#chk-debug');
  const end = Number(await loc('#tick-slider').getAttribute('max'));
  assert(end > 20000, `a full game has > 20k frames, got ${end}`);
  await setSlider(12000);
  await waitText('#sb-tick', '12000');
  await loc('#chk-debug').check();
  await waitText('#coach-sidecar', '拍 ');
  await waitText('#coach-sidecar', '最近决策');
  const sidecarText = await loc('#coach-sidecar').textContent();
  assert(sidecarText.includes('传球候选 1') && sidecarText.includes('己方对位'), sidecarText);
  await waitText('#narrative-list', '死球');
  const narrativeCount = await loc('#narrative-list .narrative-jump').count();
  assert(narrativeCount > 200, `narrative segments: ${narrativeCount}`);

  // Move to a tick where the own side has a handler so the pass/blackboard layers have input.
  let handlerTick = -1;
  for (let tick = 12000; tick <= 12400 && handlerTick < 0; tick += 8) {
    await setSlider(tick);
    await page.waitForFunction((t) => Number(document.querySelector('#sb-tick').textContent) === t, tick, { timeout: 10_000 });
    const text = await loc('#coach-sidecar').textContent();
    if (/持球槽位 \d/.test(text) && /传球候选 1：槽位 \d/.test(text)) handlerTick = tick;
  }
  assert(handlerTick >= 0, 'no handler tick found in the loaded window');
  const handlerText = await loc('#coach-sidecar').textContent();
  assert(/拦截 \d+%/.test(handlerText), handlerText);

  // Layer screenshots: open tactical overlay strip first (default OFF in clean broadcast mode), then all on, all off, and each layer alone.
  const layers = ['cone', 'screen', 'matchup', 'trail', 'gravity', 'pass'];
  const files = [];
  if (await loc('#tactical-layers-strip').isHidden()) {
    await loc('#btn-tactical-overlays').click();
  }
  files.push(await shot('p22-layers-all.png'));
  for (const layer of layers) await loc(`#lyr-${layer}`).uncheck();
  files.push(await shot('p22-layers-off.png'));
  for (const layer of layers) {
    await loc(`#lyr-${layer}`).check();
    files.push(await shot(`p22-layer-${layer}.png`));
    await loc(`#lyr-${layer}`).uncheck();
  }
  for (const layer of layers) await loc(`#lyr-${layer}`).check();

  // Narrative filter: dead-ball only, then jump from the full list.
  await loc('#narr-filter').selectOption('deadball');
  const deadItems = await loc('#narrative-list .narrative-jump').allTextContents();
  assert(deadItems.length > 0 && deadItems.every((t) => t.includes('死球')), `${deadItems.length} dead-ball items`);
  await loc('#narr-filter').selectOption('home');
  const homeItems = await loc('#narrative-list .narrative-jump').allTextContents();
  assert(homeItems.length > 0 && homeItems.every((t) => t.includes('主队')), `home-related segments only; offenders: ${JSON.stringify(homeItems.filter((t) => !t.includes('主队')).slice(0, 3))}`);
  assert(homeItems.some((t) => t.includes('主队回合')) && homeItems.some((t) => t.includes('死球')), 'live and dead-ball home segments');
  await loc('#narr-filter').selectOption('away');
  const awayItems = await loc('#narrative-list .narrative-jump').allTextContents();
  assert(awayItems.length > 0 && awayItems.every((t) => t.includes('客队')), 'away-related segments only');
  await loc('#narr-filter').selectOption('all');
  const jump = loc('#narrative-list .narrative-jump').nth(300);
  const jumpTarget = await jump.textContent();
  const startTick = Number(/拍 (\d+)–/.exec(jumpTarget)?.[1] ?? -1);
  const beforeJump = await currentTick();
  assert(startTick > 0 && startTick < beforeJump, `expected a backward jump from ${beforeJump}: ${jumpTarget}`);
  await jump.click();
  // The old (later) tick can stay visible until the archive window loads.
  await page.waitForFunction((t) => Number(document.querySelector('#sb-tick').textContent) === t, startTick, { timeout: 15_000 });
  assert.equal(await currentTick(), startTick, 'narrative jump lands on the segment start');

  // Bookmarks: add the current tick, reload persistence, then remove.
  const booked = await currentTick();
  await loc('#btn-bookmark').click();
  await waitText('#bookmark-list', `拍 ${booked}`);
  const reopenMatch = async () => {
    await page.reload();
    await waitEnabled('#btn-launch');
    // This suite uses a fresh server; the full-trace match is still the only simulation.
    await loc('#btn-refresh-sims').click();
    await loc('.sim-item').click();
    await waitText('#conn-status', '录像已载入');
  };
  await reopenMatch();
  await waitText('#bookmark-list', `拍 ${booked}`);
  await loc('.bookmark-jump').click();
  await waitText('#sb-tick', String(booked));
  assert.equal(await currentTick(), booked);
  await loc('.bookmark-remove').click();
  await waitText('#bookmark-list', '尚无书签');
  await reopenMatch();
  await waitText('#bookmark-list', '尚无书签');
  await loc('#chk-debug').check();
  await waitText('#coach-sidecar', '拍 ');

  // Spectator negative: no sidecar panel data, debug stream disabled, sidecar-based filters empty.
  await loc('#role-select').selectOption('spectator');
  await waitText('#action-status', '已切换为观战视角');
  await waitText('#coach-sidecar', '观战者无法查看');
  assert(await loc('#chk-debug').isDisabled());
  assert(!(await loc('#chk-debug').isChecked()));
  await loc('#narr-filter').selectOption('screen');
  await waitText('#narrative-list', '当前筛选没有匹配的段落');
  files.push(await shot('p22-spectator.png'));
  await loc('#role-select').selectOption('home');
  await waitText('#action-status', '已切换为主队教练');

  // ---- Live: the home coach receives 0x03 composites and the panel follows play -----------------
  await panel('launch');
  await loc('#cfg-mode').selectOption('live');
  await loc('#cfg-pace').selectOption('5');
  await loc('#cfg-seed').fill('55');
  await loc('#btn-launch').click();
  await waitText('#conn-status', '直播已连接');
  await waitText('#coach-sidecar', '拍 ');
  const firstTick = await currentTick();
  const compositesBefore = composites;
  await page.waitForFunction((t) => Number(document.querySelector('#sb-tick').textContent) > t + 20, firstTick, { timeout: 15_000 });
  await waitText('#coach-sidecar', '传球候选');
  assert(composites >= compositesBefore + 20, `composites ${composites} vs ${compositesBefore}`);
  assert(frame && frame.tick > firstTick, 'frames keep flowing through the composite path');
  files.push(await shot('p22-live-sidecar.png'));
  assert.deepEqual(errors, [], `page errors: ${errors.join(' | ')}`);
  await context.close();
  console.log(`PASS verify_viewer_p22: full-trace sidecar panel (handler tick ${handlerTick}) + ${narrativeCount} narrative segments, filters/jump, bookmarks, spectator negative, live 0x03 composites (${composites}); screenshots: ${files.map((f) => path.basename(f)).join(', ')}`);
} finally {
  await browser.close();
}
