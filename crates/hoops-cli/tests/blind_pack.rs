use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use hoops_output::decode_soa_zstd_archive;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir();
        for n in 0..100 {
            let path = base.join(format!(
                "hoops-cli-blind-pack-{tag}-{}-{n}",
                std::process::id()
            ));
            match fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(err) => panic!("create {}: {err}", path.display()),
            }
        }
        panic!("could not reserve a temporary directory");
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_hoops-cli"))
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
        .args(args)
        .output()
        .unwrap()
}

fn run_json(args: &[&str]) -> serde_json::Value {
    let out = cli(args);
    assert!(
        out.status.success(),
        "command failed ({:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn blind_pack_full_match_generates_valid_manifest_and_decodable_archives() {
    let scratch = Scratch::new("full");
    let pack_dir = scratch.0.join("pack");
    let res = run_json(&[
        "blind-pack",
        "--rule",
        "nba",
        "--home",
        "boston_five_out",
        "--away",
        "mile_high_hub",
        "--seed",
        "42",
        "--baseline-label",
        "legacy_base",
        "--candidate-label",
        "scripted_cand",
        "--baseline-policy",
        "configs/policies/legacy.toml",
        "--candidate-policy",
        "configs/policies/scripted_on_ball.toml",
        "--from-tick",
        "0",
        "--to-tick",
        "300",
        "--out-dir",
        pack_dir.to_str().unwrap(),
    ]);
    assert_eq!(res["schema"], "hoops_blind_pack_v1");

    let manifest_bytes = fs::read(pack_dir.join("manifest.json")).unwrap();
    let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes).unwrap();
    assert_eq!(manifest["schema"], "hoops_blind_pack_v1");
    assert_eq!(manifest["pack_id"].as_str().unwrap().len(), 16);
    assert_eq!(manifest["match"]["rule"], "nba");
    assert_eq!(manifest["match"]["home"], "boston_five_out");
    assert_eq!(manifest["match"]["away"], "mile_high_hub");
    assert_eq!(manifest["match"]["seed"], 42);
    assert_eq!(manifest["default_window"]["start_tick"], 0);
    assert_eq!(manifest["default_window"]["end_tick"], 300);

    let entries = manifest["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["slot_id"], "slot_0");
    assert_eq!(entries[0]["file"], "slot_0.hframes.zst");
    assert_eq!(entries[1]["slot_id"], "slot_1");
    assert_eq!(entries[1]["file"], "slot_1.hframes.zst");

    let labels: BTreeSet<&str> = entries
        .iter()
        .map(|e| e["reveal_label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, BTreeSet::from(["legacy_base", "scripted_cand"]));

    for entry in entries {
        assert!(!entry["git_rev"].as_str().unwrap().is_empty());
        assert_eq!(entry["output_sha256"].as_str().unwrap().len(), 64);
        assert!(entry["policy_override"].as_str().is_some());
        let file = entry["file"].as_str().unwrap();
        assert!(!file.contains("baseline") && !file.contains("candidate"));
        let bytes = fs::read(pack_dir.join(file)).unwrap();
        assert_eq!(&bytes[..4], b"HSAD");
        let decoded = decode_soa_zstd_archive(&bytes).expect("decode slot archive");
        assert!(!decoded.frames.is_empty());
        assert_eq!(decoded.frames.first().unwrap().tick, 0);
        assert!(decoded.frames.last().unwrap().tick <= 300);
    }
}

#[test]
fn slice_diff_export_blind_pack_and_slice_mode_blind_pack_decode_cleanly() {
    let scratch = Scratch::new("slice");
    let hpsx = scratch.0.join("match.hpsx");
    let diff_pack = scratch.0.join("diff_pack");
    let slice_pack = scratch.0.join("slice_pack");

    let exported = run_json(&[
        "slice-export",
        "--out",
        hpsx.to_str().unwrap(),
        "--forfeit-at",
        "600",
    ]);
    assert!(exported["slices"].as_u64().unwrap() >= 2);

    let diff = run_json(&[
        "slice-diff",
        "--input",
        hpsx.to_str().unwrap(),
        "--possession",
        "1",
        "--policy",
        "configs/policies/scripted_on_ball.toml",
        "--right",
        "home:OnBallAction:heuristic_v1",
        "--left-label",
        "orig_left",
        "--right-label",
        "alt_right",
        "--export-blind-pack",
        diff_pack.to_str().unwrap(),
    ]);
    assert_eq!(diff["blind_pack"]["schema"], "hoops_blind_pack_v1");

    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(diff_pack.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["schema"], "hoops_blind_pack_v1");
    assert_eq!(manifest["match"]["possession"], 1);
    let entries = manifest["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    let labels: BTreeSet<&str> = entries
        .iter()
        .map(|e| e["reveal_label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, BTreeSet::from(["orig_left", "alt_right"]));

    for entry in entries {
        let bytes = fs::read(diff_pack.join(entry["file"].as_str().unwrap())).unwrap();
        let decoded = decode_soa_zstd_archive(&bytes).expect("decode slice-diff blind pack slot");
        assert!(!decoded.frames.is_empty());
        assert_eq!(
            decoded.frames.first().unwrap().tick,
            diff["left"]["first_tick"].as_u64().unwrap() as u32
        );
    }

    // Also test `blind-pack --slice-input` mode directly.
    let sp = run_json(&[
        "blind-pack",
        "--slice-input",
        hpsx.to_str().unwrap(),
        "--possession",
        "1",
        "--baseline-policy",
        "configs/policies/scripted_on_ball.toml",
        "--candidate-override",
        "home:OnBallAction:heuristic_v1",
        "--out-dir",
        slice_pack.to_str().unwrap(),
    ]);
    assert_eq!(sp["schema"], "hoops_blind_pack_v1");
    for slot in ["slot_0.hframes.zst", "slot_1.hframes.zst"] {
        let bytes = fs::read(slice_pack.join(slot)).unwrap();
        let decoded = decode_soa_zstd_archive(&bytes).expect("decode slice blind-pack slot");
        assert!(!decoded.frames.is_empty());
    }
}
