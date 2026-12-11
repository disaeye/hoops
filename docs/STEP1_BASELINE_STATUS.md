# Step 1 Baseline Report

## Reproduction

- Source revision at baseline start: `66a5511c9b12e1fe3ada8b4d27ef282bc6284182`
- Working tree had local edits during the probe run; therefore this identifies the base revision, not a committed snapshot of the exact probe source.
- Config bundle: `configs/`, match `boston_five_out` vs `mile_high_hub`, NBA rules.
- Full-match seeds: `33, 34, 35`; each game was required to end normally.
- Command: `cargo test -p hoops-config --test motion_baseline -- --ignored --nocapture`
- This Step 2 rerun uses the lifecycle fix from `takeoff_at_tick = start_tick + 2` for `windup_ticks >= 2`; `ground_prep_kinematic_ticks` counts live ticks observed while the active phase is GroundPrep.
- Total: 95,293 ticks, 9,578 recorded events, 660 shot releases.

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
| Handler Drive starts with an active SetScreen | 9 | Detected from action state at tick sampling |
| Those Drive starts while `screen_ready_ticks < 2` | 7 (77.78%) | A live `SetScreen` actor was present; readiness was sampled before that tick's movement |
| GroundPrep kinematic ticks | 934 | Read-only count across the three configured games while `GameState.shot_lifecycle.phase == GroundPrep` before the tick step |

Step 2 rerun aggregate: start speed p50/p90 `1.745 / 4.298 m/s`, start-to-release displacement p50/p90 `0.324 / 0.750 m`, facing error p50/p90 `0.724 / 2.363 rad`. These are not a paired causal A/B: the changed lifecycle alters game trajectories and shot mix, so compare them descriptively only.

| Action | C&S | Zone | n | Speed p50 / p90 | Displacement p50 / p90 | Facing error p50 / p90 |
| --- | --- | --- | ---: | --- | --- | --- |
| ShootJumper (10) | no | 0 | 28 | 3.430 / 4.798 m/s | 1.024 / 1.439 m | 0.633 / 1.280 rad |
| ShootJumper (10) | no | 1 | 24 | 1.997 / 4.082 m/s | 0.592 / 1.225 m | 1.941 / 2.966 rad |
| ShootJumper (10) | no | 2 | 77 | 2.269 / 4.195 m/s | 0.681 / 1.254 m | 0.738 / 1.760 rad |
| ShootJumper (10) | no | 3 | 45 | 0.032 / 3.050 m/s | 0.062 / 0.723 m | 0.854 / 2.266 rad |
| ShootJumper (10) | no | 4 | 187 | 1.893 / 4.290 m/s | 0.551 / 1.274 m | 0.767 / 2.287 rad |
| ShootJumper (10) | yes | 2 | 3 | 0 / 0 m/s | 0 / 0.001 m | 0 / 0 rad |
| ShootJumper (10) | yes | 4 | 43 | 0 / 0 m/s | 0 / 0.001 m | 0 / 0 rad |
| Layup (11) | no | 0 | 162 | 2.205 / 4.629 m/s | 0.426 / 0.893 m | 1.047 / 2.523 rad |
| Layup (11) | no | 1 | 14 | 2.701 / 4.937 m/s | 0.541 / 0.988 m | 2.522 / 2.954 rad |
| Layup (11) | yes | 0 | 1 | 0.612 / 0.612 m/s | 0.122 / 0.122 m | 0.194 / 0.194 rad |
| Dunk (12) | no | 0 | 3 | 1.892 / 2.572 m/s | 0.771 / 0.788 m | 0.671 / 0.717 rad |

The grouped run used action state at first observation of `pending_release`, together with `is_catch_and_shoot` and the shot event's release zone. It confirms that the large overall movement/facing errors are not solely caused by layups: non-C&S `ShootJumper` attempts in zones 2/4 retain substantial start speed and displacement, with facing-error p90 around 1.76–2.29 rad. These are descriptive cohorts only: event zone is release zone, not an independent shot-form tag, and action state reflects current internal animation state.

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
