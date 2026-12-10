# Step 1 Baseline Report

## Reproduction

- Source revision at baseline start: `66a5511c9b12e1fe3ada8b4d27ef282bc6284182`
- Working tree had local edits during the probe run; therefore this identifies the base revision, not a committed snapshot of the exact probe source.
- Config bundle: `configs/`, match `boston_five_out` vs `mile_high_hub`, NBA rules.
- Full-match seeds: `33, 34, 35`; each game was required to end normally.
- Command: `cargo test --release -p hoops-config --test motion_baseline -- --ignored --nocapture`
- Total: 92,280 ticks, 9,415 recorded events, 587 shot releases.

## Measured Results

| Measure | Result | Denominator / interpretation |
|---|---:|---|
| Shot windups observed | 587 | Pending release observed at a live-ball tick |
| Shot releases | 587 (100%) | In these three games, every observed pending shot released |
| Windups interrupted | 0 (0%) | Pending release cleared before release |
| Catch-and-shoot releases | 47 | Pending-shot classification |
| Start horizontal speed, p50 / p90 | 1.865 / 4.299 m/s | Snapshot when pending release first observed |
| Start-to-release horizontal displacement, p50 / p90 | 0.476 / 1.186 m | Release-event coordinates minus first pending-release snapshot coordinates |
| Facing error to rim, p50 / p90 | 0.779 / 2.436 rad | Absolute wrapped error at first observed pending-release snapshot |
| Handler Drive starts with an active SetScreen | 18 | Detected from action state at tick sampling |
| Those Drive starts while `screen_ready_ticks < 2` | 10 (55.56%) | A live `SetScreen` actor was present; readiness was sampled before that tick's movement |

Release zones `[0..7]`: `[194, 38, 80, 45, 230, 0, 0, 0]`.

Per seed `(seed, final_tick, windups, releases, interrupted, drive_starts_with_screen, unready_drive_starts)`:

- `(33, 30323, 197, 197, 0, 7, 3)`
- `(34, 30579, 196, 196, 0, 3, 2)`
- `(35, 31378, 194, 194, 0, 8, 5)`

These figures support a real moving-shot trajectory question: the median shot start speed is nonzero and the 90th percentile start-to-release displacement exceeds one metre. They do **not** establish that all those attempts are stationary jumpers; the engine's public shot event does not identify pull-up/drift/layup intent. The drive/screen statistic is a screening signal, not proof of a bad decision: a handler may reject the screen, and readiness may change within the tick.

## Deterministic Tests

- `cargo test -p hoops-core baseline_probe --lib`: 2 passed. The test-only observer compared per-tick canonical `GameState` hashes, emitted event sequence, and final canonical state hash for the same seed/input, with and without trace collection.
- `cargo test -p hoops-config --test play_weight_baseline`: 1 passed. Loads the actual Boston team and playbooks from `configs/`, checks the declared weights, repeat discount and fixed-sample CDF behavior.
- The generic 2,000-tick read-only probe comparison is a zero-perturbation check for the observer implementation. The full Boston configuration run is not yet run as a paired observed/unobserved hash comparison because its detailed pipeline hooks are `#[cfg(test)]` inside `hoops-core`, while the config integration test consumes the normal library build.

## Code-Level Audit

- `ScreenObservation.ready` and `screen_ready_ticks` already exist. Current read sites include handler movement/setup and shot/pass decisions in `engine/offense.rs`, `PlayEdgeConditionV2::ScreenReady` in `engine/mod.rs`, and defensive pre-switch logic in `engine/defense.rs`. Existing readiness checks planted `SetScreen`, grounded state and low setter speed; it does not encode the proposed screen-side/orientation geometry.
- `run_ccd_on_actors` orders body-contact mechanics before swept CCD. Test-only samples are placed on both sides of each stage.
- Boston declared weights are `.35/.30/.20/.10/.05` for `spread_pnr/five_out_delay/horns_flare/spain_pnr/ato_quick_three`. With `spread_pnr` as previous play, its pre-normalized mass is `.1225`, the other listed masses stay unchanged, total `.7725`. The core unit test separately covers normal-path missing-play weight `.05` and all-zero/filtered fallback `.1`.

## Remaining Instrumentation Limits

The test-only pipeline trace now records plan target, post-target-separation target, post-steering velocity, separation velocity delta, pre/post body-contact actor state, post-swept-CCD actor state, final offensive state, per-tick authoritative displacement, release-event location, and screen-ready counter before/after movement. It does not yet label the exact target-producing branch (`Transition`, `PlaybookAnchor`, `ActiveCut`, etc.), identify the active screen pair in each sample, or cleanly split ordinary swept integration displacement from CCD collision correction. Shot type grouping is likewise absent from the wire event. Do not infer branch attribution or stationary-vs-drift shot rates from these aggregate numbers.

No simulation behavior, RNG calls, public frame or wire schema was changed. All pipeline hooks compile only under `#[cfg(test)]`.
