import test from 'node:test';
import assert from 'node:assert/strict';
import {
  HTTP_FRAME_BATCH_SIZE,
  HTTP_POLL_BASE_MS,
  HTTP_POLL_EMPTY_MS,
  HTTP_POLL_MAX_BACKOFF_MS,
  classifyHttpFrameStatus,
  computeLayerCapabilities,
  findActivePbpIndex,
  nextHttpFrameRange,
} from '../viewer/live-transport.js';

test('nextHttpFrameRange uses inclusive range without off-by-one overflow', () => {
  const r1 = nextHttpFrameRange(100, 120, 60);
  assert.deepEqual(r1, { fromTick: 101, toTick: 160 });
  assert.equal(r1.toTick - r1.fromTick + 1, 60);

  const r0 = nextHttpFrameRange(null, 5, HTTP_FRAME_BATCH_SIZE);
  assert.deepEqual(r0, { fromTick: 0, toTick: 59 });

  const rMid = nextHttpFrameRange(null, 150, 40);
  assert.deepEqual(rMid, { fromTick: 130, toTick: 169 });
});

test('classifyHttpFrameStatus handles 206, 416, 503, 410, 401/403 correctly', () => {
  assert.deepEqual(classifyHttpFrameStatus(206), { action: 'decode', retryMs: HTTP_POLL_BASE_MS });
  assert.deepEqual(classifyHttpFrameStatus(200), { action: 'decode', retryMs: HTTP_POLL_BASE_MS });
  assert.deepEqual(classifyHttpFrameStatus(416), { action: 'hold_cursor', retryMs: HTTP_POLL_EMPTY_MS });
  assert.deepEqual(classifyHttpFrameStatus(410), { action: 'stop_aborted', retryMs: null });
  assert.deepEqual(classifyHttpFrameStatus(401), { action: 'stop_auth', retryMs: null });
  assert.deepEqual(classifyHttpFrameStatus(403), { action: 'stop_auth', retryMs: null });

  const b1 = classifyHttpFrameStatus(503, 'ArchiveFinalizingInProgress', 300);
  assert.equal(b1.action, 'backoff');
  assert.equal(b1.retryMs, 800);
  const b2 = classifyHttpFrameStatus(503, 'ArchiveFinalizingInProgress', b1.retryMs);
  assert.ok(b2.retryMs > b1.retryMs && b2.retryMs <= HTTP_POLL_MAX_BACKOFF_MS);
});

test('findActivePbpIndex binary-searches latest event <= currentTick', () => {
  const events = [
    { tick: 10, event_seq: 1 },
    { tick: 25, event_seq: 2 },
    { tick: 25, event_seq: 3 },
    { tick: 100, event_seq: 4 },
  ];
  assert.equal(findActivePbpIndex(events, 5), -1);
  assert.equal(findActivePbpIndex(events, 10), 0);
  assert.equal(findActivePbpIndex(events, 24), 0);
  assert.equal(findActivePbpIndex(events, 25), 2);
  assert.equal(findActivePbpIndex(events, 99), 2);
  assert.equal(findActivePbpIndex(events, 150), 3);
});

test('computeLayerCapabilities gates PublicFrame vs CoachSidecar layers independently', () => {
  // HTTP fallback for home coach: PublicFrame layers enabled, sidecar layers disabled.
  const httpCoach = computeLayerCapabilities({
    anyFrames: true,
    hasSidecars: false,
    coachTelemetryAvailable: false,
    archivedDebug: false,
    isSpectator: false,
  });
  assert.equal(httpCoach['lyr-cone'].enabled, true);
  assert.equal(httpCoach['lyr-screen'].enabled, true);
  assert.equal(httpCoach['lyr-trail'].enabled, true);
  assert.equal(httpCoach['lyr-matchup'].enabled, false);
  assert.equal(httpCoach['lyr-gravity'].enabled, false);
  assert.equal(httpCoach['lyr-pass'].enabled, false);

  // Spectator never gets CoachSidecar layers even if archivedDebug is toggled.
  const spectator = computeLayerCapabilities({
    anyFrames: true,
    hasSidecars: true,
    coachTelemetryAvailable: true,
    archivedDebug: true,
    isSpectator: true,
  });
  assert.equal(spectator['lyr-cone'].enabled, true);
  assert.equal(spectator['lyr-matchup'].enabled, false);

  // Live WS coach gets all layers enabled.
  const wsCoach = computeLayerCapabilities({
    anyFrames: true,
    hasSidecars: false,
    coachTelemetryAvailable: true,
    archivedDebug: false,
    isSpectator: false,
  });
  assert.equal(wsCoach['lyr-matchup'].enabled, true);
  assert.equal(wsCoach['lyr-gravity'].enabled, true);
  assert.equal(wsCoach['lyr-pass'].enabled, true);
});
