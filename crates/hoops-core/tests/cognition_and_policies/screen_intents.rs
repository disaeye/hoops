use crate::common;
use common::make_init_spec;
use hoops_core::intent::{InteractionIntent, OffBallRoute};
use hoops_core::perception::{
    project_player_observation, AssignedRole, CoachInstruction, Perceived, PlayerMemory,
    PlayerObservation,
};
use hoops_core::screen_intent::{OwnScreenFacts, ScreenDirective, ScreenProgress, ScreenStage};
use hoops_core::{GameState, NullSimSink, SimulationEngine};

struct Scene {
    state: GameState,
    memory: PlayerMemory,
    progress: ScreenProgress,
    instruction_sent_tick: u32,
    instruction_anchor_m: [f64; 2],
}

impl Scene {
    fn new() -> Self {
        let mut state = SimulationEngine::new(&make_init_spec(42), &mut NullSimSink)
            .unwrap()
            .state;
        state.sim_tick = 10;
        for p in &mut state.players {
            p.x_m = -10.0;
            p.y_m = 0.0;
            p.vx_m_s = 0.0;
        }
        state.players[0].x_m = 0.0;
        state.players[0].facing_rad = 0.0;
        state.players[1].x_m = 2.3;
        Self {
            state,
            memory: PlayerMemory::default(),
            progress: ScreenProgress::default(),
            instruction_sent_tick: 10,
            instruction_anchor_m: [2.0, 0.0],
        }
    }

    fn observe(&mut self) -> PlayerObservation {
        project_player_observation(
            &self.state,
            0,
            &mut self.memory,
            Some(CoachInstruction {
                recipient: 0,
                sent_tick: self.instruction_sent_tick,
                expires_at_tick: self.instruction_sent_tick + 30,
                role: AssignedRole::Screen {
                    anchor_m: self.instruction_anchor_m,
                    beneficiary: 1,
                },
            }),
        )
        .unwrap()
    }

    fn tick(&mut self, facts: OwnScreenFacts) -> Option<ScreenDirective> {
        let view = self.observe();
        let output = self.progress.advance(&view, facts);
        self.state.sim_tick += 1;
        output
    }
}

fn planted() -> OwnScreenFacts {
    OwnScreenFacts {
        planted: true,
        felt_contact: false,
        forced_exit: false,
    }
}

#[test]
fn four_states_require_confirmation_engagement_and_separate_clearance() {
    let mut scene = Scene::new();
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Move(OffBallRoute::ApproachScreen {
            anchor_m: [2.0, 0.0]
        }))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));
    scene.state.players[0].x_m = 2.0;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));
    scene.state.players[1].x_m = 3.6;
    assert_eq!(scene.tick(planted()), Some(ScreenDirective::Hold));
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Planted));
    scene.state.players[1].x_m = 4.5;
    assert_eq!(
        scene.tick(OwnScreenFacts {
            felt_contact: true,
            ..planted()
        }),
        Some(ScreenDirective::Hold)
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Engaged));
    let next = scene.observe();
    let mut same_tick = next.clone();
    same_tick.tick -= 1;
    assert_eq!(scene.progress.advance(&same_tick, planted()), None);
    scene.state.players[1].x_m = 4.8;
    scene.state.players[1].vx_m_s = 2.0;
    assert_eq!(
        scene.tick(planted()),
        Some(ScreenDirective::Released(OffBallRoute::RollToRim))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Released));
    assert_eq!(
        scene.tick(planted()),
        None,
        "a persistent instruction does not emit the same release twice"
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Released));
}

#[test]
fn a_new_screen_instruction_generation_reopens_the_lifecycle() {
    let mut scene = Scene::new();
    scene.state.players[0].x_m = 2.0;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
    );
    assert_eq!(
        scene.tick(OwnScreenFacts {
            felt_contact: true,
            ..planted()
        }),
        Some(ScreenDirective::Hold)
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Engaged));

    // A newer delivered task, not expiry or re-reading the same release, starts
    // a distinct progress generation. Keep the same actor/beneficiary identity.
    scene.instruction_sent_tick = scene.state.sim_tick;
    scene.instruction_anchor_m = [2.0, 0.0];
    scene.state.players[0].x_m = 0.0;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Move(OffBallRoute::ApproachScreen {
            anchor_m: [2.0, 0.0]
        }))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));
    scene.state.players[0].x_m = 2.0;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));
    assert_eq!(scene.tick(planted()), Some(ScreenDirective::Hold));
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Planted));
}

#[test]
fn first_contact_on_the_initial_planted_tick_is_consumed() {
    let mut scene = Scene::new();
    scene.state.players[0].x_m = 2.0;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));

    assert_eq!(
        scene.tick(OwnScreenFacts {
            planted: true,
            felt_contact: true,
            forced_exit: false,
        }),
        Some(ScreenDirective::Hold)
    );
    assert_eq!(
        scene.progress.stage(),
        Some(ScreenStage::Engaged),
        "contact on the first confirmed planted tick must not be dropped"
    );
}

#[test]
fn losing_plant_or_forced_exit_reopens_the_same_screen_assignment() {
    for forced_exit in [false, true] {
        let mut scene = Scene::new();
        scene.state.players[0].x_m = 2.0;
        assert_eq!(
            scene.tick(OwnScreenFacts::default()),
            Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
        );
        scene.tick(planted());
        assert_eq!(scene.progress.stage(), Some(ScreenStage::Planted));
        scene.tick(OwnScreenFacts {
            planted: true,
            felt_contact: true,
            forced_exit: false,
        });
        assert_eq!(scene.progress.stage(), Some(ScreenStage::Engaged));

        if !forced_exit {
            scene.state.players[0].x_m = 3.2;
        }
        assert_eq!(
            scene.tick(OwnScreenFacts {
                planted: forced_exit,
                felt_contact: false,
                forced_exit,
            }),
            Some(ScreenDirective::Move(OffBallRoute::ApproachScreen {
                anchor_m: [2.0, 0.0],
            }))
        );
        assert_eq!(scene.progress.stage(), Some(ScreenStage::Approaching));

        scene.state.players[0].x_m = 2.0;
        assert_eq!(
            scene.tick(OwnScreenFacts::default()),
            Some(ScreenDirective::Plant(InteractionIntent::SetScreen))
        );
        scene.tick(planted());
        assert_eq!(
            scene.progress.stage(),
            Some(ScreenStage::Planted),
            "the unchanged personal assignment can be planted again after the exit"
        );
    }
}

#[test]
fn visible_pressure_enables_slip_before_planting() {
    let mut scene = Scene::new();
    scene.state.players[15].x_m = 2.0;
    scene.state.players[16].x_m = 2.3;
    assert_eq!(
        scene.tick(OwnScreenFacts::default()),
        Some(ScreenDirective::Released(OffBallRoute::Slip))
    );
    assert_eq!(scene.progress.stage(), Some(ScreenStage::Released));
}

#[test]
fn stale_sight_does_not_clear_screen_and_routes_follow_current_observation() {
    for (pressure, route) in [
        (true, OffBallRoute::ShortRoll),
        (false, OffBallRoute::PopOut),
    ] {
        let mut scene = Scene::new();
        scene.state.players[0].x_m = 2.0;
        scene.state.players[1].x_m = 3.8;
        scene.tick(planted());
        scene.state.players[1].x_m = 3.6;
        scene.tick(planted()); // Visible approach can establish use without contact.
        assert_eq!(scene.progress.stage(), Some(ScreenStage::Engaged));
        scene.state.players[0].facing_rad = core::f64::consts::PI;
        let view = scene.observe();
        assert!(matches!(view.players[1], Perceived::Stale { .. }));
        assert_eq!(scene.tick(planted()), Some(ScreenDirective::Hold));
        scene.state.players[0].facing_rad = 0.0;
        scene.state.players[1].x_m = 4.5;
        assert_eq!(scene.tick(planted()), Some(ScreenDirective::Hold));
        scene.state.players[1].x_m = 4.8;
        if pressure {
            scene.state.players[15].x_m = 4.6;
            scene.state.players[16].x_m = 5.0;
        }
        assert_eq!(
            scene.tick(planted()),
            Some(ScreenDirective::Released(route))
        );
    }
}
