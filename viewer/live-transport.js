// Pure transport & UI-capability helpers for live HTTP fallback (I-01) and
// archive PBP / layer controls (I-10). Kept DOM-free so Node tests can verify
// every status code and boundary condition directly.

export const HTTP_FRAME_BATCH_SIZE = 60;
export const HTTP_POLL_BASE_MS = 300;
export const HTTP_POLL_EMPTY_MS = 350;
export const HTTP_POLL_MAX_BACKOFF_MS = 3000;

/**
 * Compute an inclusive [fromTick, toTick] window whose length is at most
 * `batchSize` ticks (fixing the inclusive off-by-one when adding batchSize).
 */
export function nextHttpFrameRange(lastFrameTick, simLastTick = 0, batchSize = HTTP_FRAME_BATCH_SIZE) {
  const size = Math.max(1, Math.floor(batchSize));
  const fromTick = Number.isInteger(lastFrameTick) && lastFrameTick >= 0
    ? lastFrameTick + 1
    : Math.max(0, Math.floor(simLastTick ?? 0) - 20);
  return { fromTick, toTick: fromTick + size - 1 };
}

/**
 * Classify an HTTP response status from GET /simulations/{id}/frames during
 * live HTTP fallback polling.
 */
export function classifyHttpFrameStatus(status, errorCode = null, prevBackoffMs = HTTP_POLL_BASE_MS) {
  if (status === 200 || status === 206) {
    return { action: 'decode', retryMs: HTTP_POLL_BASE_MS };
  }
  if (status === 416) {
    return { action: 'hold_cursor', retryMs: HTTP_POLL_EMPTY_MS };
  }
  if (status === 410 || errorCode === 'MatchAborted') {
    return { action: 'stop_aborted', retryMs: null };
  }
  if (status === 401 || status === 403) {
    return { action: 'stop_auth', retryMs: null };
  }
  if (status === 503) {
    const nextBackoff = Math.min(HTTP_POLL_MAX_BACKOFF_MS, Math.max(800, Math.round(prevBackoffMs * 1.8)));
    return { action: 'backoff', retryMs: nextBackoff };
  }
  const nextBackoff = Math.min(HTTP_POLL_MAX_BACKOFF_MS, Math.max(600, Math.round(prevBackoffMs * 1.6)));
  return { action: 'backoff', retryMs: nextBackoff };
}

/**
 * Binary-search ascending events (sorted by tick, then event_seq) for the
 * latest event whose tick <= currentTick. Returns -1 if none.
 */
export function findActivePbpIndex(sortedEvents, currentTick) {
  if (!sortedEvents || !sortedEvents.length || !Number.isFinite(currentTick)) return -1;
  let lo = 0;
  let hi = sortedEvents.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (sortedEvents[mid].tick <= currentTick) lo = mid + 1;
    else hi = mid;
  }
  return lo - 1;
}

/**
 * Determine per-layer checkbox availability from actual data capabilities:
 * - cone / screen / trail: PublicFrame only (available whenever frames exist).
 * - matchup / gravity / pass: CoachSidecar (available when sidecars exist or
 *   coach telemetry is active via WS or archived debug mode for non-spectators).
 */
export function computeLayerCapabilities({
  anyFrames,
  hasSidecars,
  coachTelemetryAvailable,
  archivedDebug,
  isSpectator,
}) {
  const publicOk = Boolean(anyFrames);
  const sidecarOk = !isSpectator && Boolean(hasSidecars || coachTelemetryAvailable || archivedDebug);
  const sidecarReason = isSpectator
    ? '观战身份无己方 Coach Sidecar 数据'
    : '需要实时 WS 己方教练连接或归档复盘叠加层';
  return {
    'lyr-cone': { enabled: publicOk, reason: publicOk ? '' : '等待比赛帧数据' },
    'lyr-screen': { enabled: publicOk, reason: publicOk ? '' : '等待比赛帧数据' },
    'lyr-trail': { enabled: publicOk, reason: publicOk ? '' : '等待比赛帧数据' },
    'lyr-matchup': { enabled: sidecarOk, reason: sidecarOk ? '' : sidecarReason },
    'lyr-gravity': { enabled: sidecarOk, reason: sidecarOk ? '' : sidecarReason },
    'lyr-pass': { enabled: sidecarOk, reason: sidecarOk ? '' : sidecarReason },
  };
}
