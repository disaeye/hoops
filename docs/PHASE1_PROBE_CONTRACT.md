# Phase 0.1 — read-only baseline probe contract

Status: implemented locally; full configured-match trace collection validated. This is not yet a paired full-match OFF/ON causal-equivalence report.

## Controls and scope

- `hoops-core` exposes the default-off `baseline-probe` feature. `hoops-config/baseline-probe` propagates it optionally; no unconditional dev-dependency feature unification is used.
- Collection requires an active thread-local `ProbeGuard`; its RAII drop restores the prior runtime flag and discards the trace. The unified thread-local trace contains movement, decision, shot, screen, and completed-tick samples.
- The guarded hooks only append cloned/read-only diagnostic records. They do not feed samples back into rules, action selection, state, RNG, public frames, wire encoding, or hashes.
- Movement pass IDs distinguish multiple movement passes in one tick. The current trace distinguishes kinematic target, post-target-separation target, post-steering actor velocity, velocity-separation delta, pre/post body contact, post-CCD actor state, authoritative writeback, and tick displacement. Target branch provenance and pair-attributed separation are still incomplete; target_source is currently a placeholder for legacy movement samples.
- Decision samples capture the OnBallAction scoring candidates, proposed/accepted choice, policy metadata, current readiness and RNG counters. The generic accept-policy hook also records policy acceptance/rejection events; not all decision-point-specific observation fields are currently populated with equivalent richness.
- Shot samples cover commit, GroundPrep post-kinematics, pre/post takeoff vertical transition and release entry. Rim-facing error remains a placeholder (0); exact authoritative form and decision-time vs post-release classifications need further review.
- Screen samples record the on-ball pair observation/readiness/contact/use and readiness ticks around the unique post-CCD observation hook. No second screen-observation call was added.

## Validation performed

- `cargo fmt --check`, `git diff --check`, `cargo check -p hoops-core --tests`, and the same check with `--features baseline-probe` passed.
- `cargo test -p hoops-core --lib`: 169 passed, 1 ignored. Feature-enabled library suite: 169 passed, 1 ignored.
- Probe-focused observer OFF/ON test uses identical seed/input for 2,000 ticks. It compares per-tick `GameState`, `EngineIntentState`, pre-reset RNG counters, event payloads and state/event/rolling hashes; compares final canonical state, events, hashes, public/debug frames, coach sidecars and audit outputs; and asserts nonempty movement, decision, screen, shot and tick samples.
- `cargo test -p hoops-config --test motion_baseline --no-run` and its feature-enabled equivalent passed.
- Default release full-match motion baseline passed for Boston five-out vs mile_high_hub, NBA, seeds 33/34/35: 95,293 ticks; 9,578 events; 660 shot releases; all games ended normally.
- Feature-enabled release full-match trace run passed on the same configs/seeds with nonempty all five buffers: movement 5,415,284; decisions 559,000; shots 2,721; screens 75,324; ticks 95,293. This is an ON-only coverage run, not an OFF/ON paired full-match equality run.
- `node scripts/verify_docs.mjs` passed (14 docs checked, 14 WASM exports verified).

## Explicitly not established

- Do not claim full-match probe-on/off equality. The three-seed release audits were run separately, and the current config test does not compare their per-tick state/intent/RNG/event/hash traces side-by-side.
- The 2,000-tick equivalence scenario does not reach terminal GameEnded or validate final box-score reconstruction. Terminal fields are captured if present, but were absent in that short test.
- Therefore no A1+ implementation or later behavior experiment may rely on the probe as a full-dimension configured-match zero-perturbation gate yet. Add a paired full-match comparator before closing the broader zero-perturbation acceptance contract.

No simulation tuning, authoritative behavior, protocol, ABI, RNG call, or public-frame layout was changed. Changes remain uncommitted on `feature_decision_emergence`.
