//! Checks the actual configured Boston play weights and selection CDF inputs.
use std::path::PathBuf;

use hoops_config::ConfigBundle;
use hoops_core::engine::offense::select_offensive_play;
use hoops_core::{PlayId, StateHashMode};

#[test]
fn boston_five_out_compiled_weights_match_selection_mass() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../configs")
        .canonicalize()
        .unwrap();
    let bundle = ConfigBundle::load_from_dir(&root).unwrap();
    let spec = bundle
        .build_match_init_spec(
            "nba",
            "boston_five_out",
            "mile_high_hub",
            42,
            StateHashMode::Disabled,
        )
        .unwrap();
    let plays = &spec.playbooks;
    let weights = &spec.home_team.tactics.play_weights;
    let expected = [
        ("spread_pnr", 0.35_f64),
        ("five_out_delay", 0.30),
        ("horns_flare", 0.20),
        ("spain_pnr", 0.10),
        ("ato_quick_three", 0.05),
    ];
    for (id, weight) in expected {
        assert_eq!(
            weights.iter().find(|(key, _)| key == id).map(|(_, w)| *w),
            Some(weight)
        );
        assert!(plays.iter().any(|play| play.play_id.as_str() == id));
    }

    // Previous play spread_pnr is discounted by 0.35. Every configured play remains
    // eligible at this shot clock and no ATO multiplier applies.
    let previous = PlayId::new("spread_pnr").unwrap();
    let effective = plays
        .iter()
        .map(|play| {
            let configured = weights
                .iter()
                .find(|(id, _)| id == play.play_id.as_str())
                .map_or(0.0, |(_, weight)| *weight);
            let mass = if play.play_id == previous {
                configured * 0.35
            } else {
                configured
            };
            (play.play_id.as_str().to_owned(), mass)
        })
        .collect::<Vec<_>>();
    let total: f64 = effective.iter().map(|(_, mass)| mass).sum();
    for (idx, (id, mass)) in effective.iter().enumerate() {
        if *mass <= 0.0 {
            continue;
        }
        let sample =
            (effective[..idx].iter().map(|(_, value)| value).sum::<f64>() + mass * 0.5) / total;
        assert_eq!(
            select_offensive_play(plays, weights, previous, 200, false, sample).as_str(),
            id
        );
    }
}
