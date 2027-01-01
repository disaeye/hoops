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
                "hoops-cli-lab-run-{tag}-{}-{n}",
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

fn run_lab_json(args: &[&str]) -> serde_json::Value {
    let out = cli(args);
    assert!(
        out.status.success(),
        "lab-run failed ({:?}): {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn lab_run_executes_1v1_2v2_3v3_5v5_and_exports_decodable_hframes() {
    let scratch = Scratch::new("cases");
    let cases = [
        ("configs/lab/cases/1v1_iso_top.json", "1v1_iso_top", 1, 1),
        ("configs/lab/cases/2v2_high_pnr.json", "2v2_high_pnr", 2, 2),
        (
            "configs/lab/cases/3v3_slot_drive_kick.json",
            "3v3_slot_drive_kick",
            3,
            3,
        ),
        (
            "configs/lab/cases/5v5_halfcourt_set.json",
            "5v5_halfcourt_set",
            5,
            5,
        ),
    ];

    for (case_path, expected_id, exp_home, exp_away) in cases {
        let out_dir = scratch.0.join(expected_id);
        let res = run_lab_json(&[
            "lab-run",
            case_path,
            "--ticks",
            "120",
            "--seed",
            "42",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ]);
        assert_eq!(res["schema"], "hoops_lab_run_v1");
        assert_eq!(res["id"], expected_id);
        assert_eq!(res["active_home"], exp_home);
        assert_eq!(res["active_away"], exp_away);
        assert_eq!(res["ticks_executed"], 120);
        assert_eq!(res["state_hash"].as_str().unwrap().len(), 64);

        let frames_path = out_dir.join("frames.hframes.zst");
        assert!(frames_path.exists(), "missing {}", frames_path.display());
        let bytes = fs::read(&frames_path).unwrap();
        let decoded =
            decode_soa_zstd_archive(&bytes).expect("frames.hframes.zst must decode cleanly");
        assert!(
            decoded.frames.len() >= 120,
            "expected >= 120 decoded frames for {expected_id}, got {}",
            decoded.frames.len()
        );
    }
}
