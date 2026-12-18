use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::hint::black_box;
use std::time::{Duration, Instant};

use hoops_core::physics::{
    projectile::{advance_ball, BallGroundParams, MAX_SUBSTEPS_PER_TICK},
    run_swept_ccd_step,
    shot::ShotBasket,
    CcdActor, CcdDebugHooks, CourtGeometry, MAX_CCD_TOI_PASSES, MAX_CONTACT_PAIRS_PER_TICK,
    MAX_DEPN_SWEEPS, MAX_DYKSTRA_INNER, MAX_PLAYER_CIRCLE_PAIRS, MAX_SURFACE_LOCK_ITERS,
};
mod common;

use hoops_core::{
    AnchoredCommand, AuditGroundTruthRecord, DebugOverlayFrameV1, GameRecordEventV1, NullSimSink,
    PublicFrameV1, RuleSet, SimSink, SimulationEngine, StepStatus,
};

struct CountingAllocator;

thread_local! {
    static ALLOCATION_STATE: Cell<(bool, usize)> = const { Cell::new((false, 0)) };
}

fn begin_allocation_tracking() {
    ALLOCATION_STATE.with(|state| state.set((true, 0)));
}

fn end_allocation_tracking() -> usize {
    ALLOCATION_STATE.with(|state| {
        let (_, allocations) = state.replace((false, 0));
        allocations
    })
}

fn record_allocation() {
    ALLOCATION_STATE.with(|state| {
        let (tracking, allocations) = state.get();
        if tracking {
            state.set((true, allocations + 1));
        }
    });
}

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        record_allocation();
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        record_allocation();
        unsafe { System.realloc(ptr, layout, new_size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

// Host scheduling can dominate the maximum sample on shared runners.
fn enforce_wall_time() -> bool {
    std::env::var("HOOPS_ASSERT_WALL_TIME").as_deref() == Ok("1")
}

#[derive(Default)]
struct AuditCountingSink {
    shot_records: usize,
    pnr_records: usize,
}

impl SimSink for AuditCountingSink {
    fn on_public_frame(&mut self, _frame: &PublicFrameV1) {}
    fn on_debug_frame(&mut self, _frame: &DebugOverlayFrameV1) {}
    fn on_game_event(&mut self, _event: &GameRecordEventV1) {}

    fn on_audit(&mut self, record: &AuditGroundTruthRecord) {
        self.shot_records += record.shots.len();
        self.pnr_records += record.pnr_events.len();
    }

    fn on_anchored_command(&mut self, _cmd: &AnchoredCommand) {}

    fn on_tick_hashes(
        &mut self,
        _tick: u32,
        _state_hash: [u8; 32],
        _event_hash: [u8; 32],
        _rolling_hash: [u8; 32],
    ) {
    }
}

#[test]
fn engine_rejects_unsafe_revision_two_physics_tunables() {
    let mut spec = common::make_init_spec(0xB0D6E7);
    spec.tunables.physics.ball_ground_params[0] = 1.01;
    let mut sink = NullSimSink;
    assert!(matches!(
        SimulationEngine::new(&spec, &mut sink),
        Err(hoops_core::EngineInitError::InvalidPhysicsTunables)
    ));
}

#[test]
fn representative_engine_steps_allocation_probe() {
    // Preserve the original timed slice and add a second, fixed audit-covering slice.
    let primary = measure_engine_steps(0xB0D6E7);
    let additional = measure_engine_steps(217);
    let pnr_slice = measure_engine_steps(7);
    assert!(
        primary.shot_records + additional.shot_records + pnr_slice.shot_records > 0,
        "probe must exercise shot audit growth"
    );
    assert!(
        primary.pnr_records + additional.pnr_records + pnr_slice.pnr_records > 0,
        "probe must exercise PnR audit growth"
    );
}

fn measure_engine_steps(seed: u64) -> AuditCountingSink {
    let mut spec = common::make_init_spec(seed);
    if let Some(pb) = spec.playbooks.first_mut() {
        if let Some(phase) = pb.phases.first_mut() {
            // Role 3's SetScreen in the synthetic fixture defaults to target_role=3 (self);
            // target role 0 (ball handler) so the probe exercises genuine PnR audit growth.
            phase.actions[3].3 = 0;
        }
    }
    let mut sink = AuditCountingSink::default();
    let mut engine = SimulationEngine::new(&spec, &mut sink).unwrap();
    // Scope the allocator probe to this test thread and to engine stepping only.
    let mut completed = 0usize;
    let mut allocations = 0usize;
    let mut step_times = [Duration::ZERO; 1536];
    let mut step_samples = 0usize;
    while completed < 1200 {
        let started = Instant::now();
        begin_allocation_tracking();
        let status = engine.step(&mut sink);
        allocations += end_allocation_tracking();
        assert!(
            step_samples < step_times.len(),
            "step timing scratch capacity exceeded"
        );
        step_times[step_samples] = started.elapsed();
        step_samples += 1;
        match status {
            StepStatus::TickCompleted { .. } => completed += 1,
            StepStatus::AwaitingPostWhistle { .. } => {
                engine
                    .state
                    .active_pending_ruling
                    .as_mut()
                    .expect("awaiting whistle must have a pending ruling")
                    .window_state = hoops_core::ChallengeWindowState::ClosedCommitted;
            }
            StepStatus::Finished { .. } | StepStatus::Aborted { .. } => break,
        }
    }
    step_times[..step_samples].sort_unstable();
    let p99_index = (step_samples - 1) * 99 / 100;
    let p99_step = step_times[p99_index];
    let max_step = step_times[step_samples - 1];
    println!(
        "engine_probe seed={seed} ticks={completed} step_calls={step_samples} allocations={allocations} shot={} pnr={} p99_us={:.3} max_us={:.3}",
        sink.shot_records,
        sink.pnr_records,
        p99_step.as_secs_f64() * 1.0e6,
        max_step.as_secs_f64() * 1.0e6,
    );
    assert_eq!(completed, 1200, "fixed-tick probe must not terminate early");
    if enforce_wall_time() {
        assert!(
            max_step < Duration::from_millis(100),
            "observed engine step exceeded the 10 Hz frame budget: {max_step:?}"
        );
    }
    assert_eq!(allocations, 0, "representative engine steps allocated");
    sink
}

#[test]
fn bounded_projectile_parameter_sweep_stays_within_fifty_arithmetic_steps() {
    let ground = BallGroundParams {
        restitution: 1.0,
        tangential_keep: 1.0,
        roll_decel_m_s2: 20.0,
    };
    let heights = [0.1213, 0.1223, 0.2213, 1.1213, 5.1213];
    let vertical_speeds = [-25.0, -5.0, -1.0, -0.5, -0.36, -0.35, 0.0, 1.0, 10.0, 25.0];
    let mut max_substeps = 0u32;
    for height in heights {
        for vertical_speed in vertical_speeds {
            let mut position = [0.0, 0.0, height];
            let mut velocity = [12.0, -8.0, vertical_speed];
            let result = advance_ball(&mut position, &mut velocity, 0.1, 0.1213, 9.80665, ground);
            max_substeps = max_substeps.max(result.substeps);
            assert!(result.substeps <= MAX_SUBSTEPS_PER_TICK);
            assert!(position.into_iter().chain(velocity).all(f64::is_finite));
        }
    }
    println!(
        "projectile_extreme_sweep cases={} max_substeps={max_substeps}",
        heights.len() * vertical_speeds.len()
    );
}

#[test]
fn normal_ten_actor_ccd_tick_has_no_heap_allocations() {
    let geometry = CourtGeometry::from_rules(&RuleSet::nba_default().court);
    let radius = 0.28;
    let bounds = geometry.playable_bounds(radius);
    let mut actors = [CcdActor::placeholder(bounds); 10];
    for pair in 0..5 {
        let y = (pair as f64 - 2.0) * 1.5;
        actors[pair] = CcdActor {
            slot: pair,
            canonical_actor_id: pair as u8,
            x: -0.5,
            y,
            vx: 8.4,
            vy: 0.0,
            radius,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: radius,
            side_half_m: radius,
            inv_mass: 1.0 / 95.0,
            bounds,
        };
        actors[pair + 5] = CcdActor {
            slot: pair + 5,
            canonical_actor_id: (pair + 5) as u8,
            x: 0.5,
            y,
            vx: -8.4,
            vy: 0.0,
            radius,
            facing_x: 1.0,
            facing_y: 0.0,
            front_half_m: radius,
            side_half_m: radius,
            inv_mass: 1.0 / 95.0,
            bounds,
        };
    }
    let mut audit = AuditGroundTruthRecord::default();
    let hooks = CcdDebugHooks::default();
    begin_allocation_tracking();
    let pairs = black_box(run_swept_ccd_step(
        black_box(&mut actors),
        0.1,
        7,
        hooks,
        &mut audit,
        &mut [0.0; 10],
    ));
    let allocations = end_allocation_tracking();

    assert_eq!(pairs.len(), 5);
    assert_eq!(MAX_PLAYER_CIRCLE_PAIRS, 45);
    assert_eq!(MAX_DEPN_SWEEPS, 128);
    assert_eq!(MAX_DYKSTRA_INNER, 128);
    assert_eq!(MAX_CCD_TOI_PASSES, 32);
    assert_eq!(MAX_SURFACE_LOCK_ITERS, 64);
    assert_eq!(MAX_CONTACT_PAIRS_PER_TICK, 25);
    assert!(pairs.len() <= MAX_CONTACT_PAIRS_PER_TICK);
    assert_eq!(
        allocations, 0,
        "normal CCD path allocated {allocations} times"
    );
    assert!(
        audit.ccd_sub_segments.is_empty(),
        "trajectory capture is opt-in"
    );
    assert!(audit.warnings.is_empty());
    black_box(actors);

    let ground = BallGroundParams {
        restitution: 0.6,
        tangential_keep: 0.8,
        roll_decel_m_s2: 4.0,
    };
    let mut projectile_pos = [0.0, 0.0, 0.1213];
    let mut projectile_vel = [6.0, 0.0, 3.0];
    let projectile = advance_ball(
        &mut projectile_pos,
        &mut projectile_vel,
        0.1,
        0.1213,
        9.80665,
        ground,
    );
    assert!(projectile.substeps <= MAX_SUBSTEPS_PER_TICK);

    let basket = ShotBasket {
        rim_xy: (12.7, 0.0),
        rim_z: 3.048,
        attack_dir: 1.0,
    };
    let timed = enforce_wall_time();
    let samples = if timed { 2_000u32 } else { 1 };
    let mut worst = Duration::ZERO;
    let mut total = Duration::ZERO;
    begin_allocation_tracking();
    for _ in 0..samples {
        let mut position = [11.9, 0.05, 3.8];
        let mut velocity = [8.0, -0.1, -2.0];
        let start = Instant::now();
        let result = black_box(basket.advance(&mut position, &mut velocity, false));
        let elapsed = start.elapsed();
        worst = worst.max(elapsed);
        total += elapsed;
        assert!(result.substeps > 0 && result.substeps <= MAX_SUBSTEPS_PER_TICK as u8);
        assert!(result.max_substep_s <= 0.002 + 1.0e-12);
        black_box((position, velocity, result.terminal));
    }
    let terminal_allocations = end_allocation_tracking();
    println!(
        "terminal_shot_sweep samples={samples} worst_us={:.3} avg_us={:.3} allocations={terminal_allocations}",
        worst.as_secs_f64() * 1.0e6,
        total.as_secs_f64() * 1.0e6 / f64::from(samples),
    );
    if timed {
        assert!(
            worst < Duration::from_millis(2),
            "terminal shot collision exceeded 2 ms: {worst:?}"
        );
    }
    assert_eq!(terminal_allocations, 0, "terminal shot sweep allocated");
}
