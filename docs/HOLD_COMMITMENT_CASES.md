# Hold commitment cases (ISS-040)

This document records the narrow end-of-game on-ball `Hold` contract. It is not a general possession/causality trace and does not close `FollowPlay` or the WP pass-value portion of ISS-031.

## Behavior contract

- An accepted `Hold` creates engine-private continuation state: current possession ID, controlling lineup slot, player roster index, and accepted simulation tick.
- While the same player controls the live ball with a live dribble, no urgent opportunity has appeared, the interval has not elapsed, there is no real double-team, and no teammate is genuinely open within outlet range, the ordinary action window remains closed.
- The commitment does not freeze the handler. Existing movement, physics, clock advancement, and steal resolution continue.
- On interval expiry or a basketball-relevant interruption (shot-clock/game-clock/rim urgency, restricted live-ball release, gathered/stopped ball, pump fake/paint constraint, double-team, or genuinely open outlet), the commitment is ended and a fresh action read occurs immediately, even if ordinary cadence would otherwise stay closed. The normal candidate legality and execution checks still apply.
- Loss/change of holder or possession does not transfer the old player's intent to a new holder. Selecting a non-Hold action clears the old commitment; accepting Hold again records a new acceptance tick.

## Recovery and archive compatibility

Native `HSC3` container version 4 appends two optional Hold records. The record is not placed in `GameState`, frozen V1/V2/WASM layouts, or the zero-reserved Sidecar V1. Checkpoint validation ties each record to the currently bound holder and possession. V3 checkpoints are still decoded using their original field order and restore with no Hold commitment. Their runtime continuation is pinned to legacy one-tick Hold semantics; when re-encoded as V4, that semantic lineage flag remains false across further independent restores/slices. Only a newly initialized engine starts with persistent-Hold semantics enabled. Old checkpoints remain readable, but this does not claim historical trajectories are replayed under new intent semantics.

## Fixed evidence

- Unit fixtures: `engine::hold_probe` in `crates/hoops-core/src/engine/hold_probe.rs`.
- Integration fixtures: `crates/hoops-core/tests/on_ball_policies.rs`.
- Focused commands:
  - `cargo test --locked -p hoops-core --lib hold_probe -- --nocapture`
  - `cargo test --locked -p hoops-core --test on_ball_policies -- --nocapture`
  - `cargo test --locked -p hoops-core --test slice_checkpoint -- --nocapture`
- Expected assertions: no per-tick re-read inside the interval; movement continues; interval expiry re-reads; shot-clock urgency, gathered feet, double-team and newly open outlet reopen immediately; the same accepted tick and no re-read inside the interval survive V4 restore; V3 decode restores no implied commitment, keeps legacy semantics through a subsequent V4 encode, and the frozen short-track Golden remains replayable.

The focused logs from the implementation run are under `target/verify/onball-hold/` (working-tree verification artifacts, not protocol fixtures). The `StartPlay` defensive-rebound process probe originally observed only 180 ticks and stopped finding the target away defensive rebound after this default-policy change. The fixture now keeps searching for the away rebound (rather than stopping at either team's rebound) and allows 1800 ticks; the same seed reaches and verifies the handoff. This updates only probe matching/search horizon, not engine rules or physics. Full-game, multi-seed, and statistics calibration remain assigned to final unified validation rather than this isolated Hold issue.
