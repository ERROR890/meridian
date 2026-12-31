//! Runs the real `meridian-audit` program: arguments, exit codes and objective measurement JSON.
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Dir {
        let dir = std::env::temp_dir().join(format!("meridian-audit-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    fn write(&self, name: &str, text: &str) -> String {
        let path = self.0.join(name);
        fs::write(&path, text).unwrap();
        path.to_string_lossy().into_owned()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn audit(args: &[&str]) -> (i32, Value, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_meridian-audit")).args(args).output().unwrap();
    let json = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    (out.status.code().unwrap(), json, String::from_utf8_lossy(&out.stderr).into_owned())
}

#[test]
fn freecam_and_run_take_presentmon_frames() {
    let dir = Dir::new("frames");
    let doc = dir.write("doc.json", r#"{"complete": true}"#);
    let frames = dir.write("other.csv", "Application,ProcessID,SwapChainAddress,PresentRuntime,CPUStartQPC,MsBetweenPresents,MsGPUBusy\n\
game.exe,42,0xABC,DXGI,9990000,16.0,8.0\n");
    let (code, json, _) = audit(&["--freecam", &doc, "--run", &doc, "--frames", &frames]);
    assert_eq!((code, &json["receipt"], &json["valid"]), (0, &json!("virage"), &json!(true)), "{json}");
    assert_eq!(json["checks"]["frames"]["format"], "presentmon", "{json}");
    assert_eq!(json["checks"]["frames"]["count"], 1, "{json}");
    assert!(json.get("gates").is_none(), "must not emit G0-G6 gates: {json}");
}

#[test]
fn freecam_and_run_validate_flight_runner_frames_against_summary() {
    let dir = Dir::new("flight-frames");
    let freecam = dir.write("freecam.json", r#"{"complete": true}"#);
    let run = dir.write("run.json", &json!({"summary": {"swap_chain": "00AB", "samples": 2, "fps_mean": 50.0}}).to_string());
    let frames = |second: &str| dir.write("frames.csv", &format!("elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\r\n\
0.0,1000000,10000000,00AB,,1,flight\r\n0.016,1160000,10000000,00AB,{second},1,flight\r\n0.04,1400000,10000000,00AB,24.0,1,quarter\r\n"));

    frames("16.0");
    let (code, json, _) = audit(&["--freecam", &freecam, "--run", &run]);
    assert_eq!((code, &json["valid"], &json["checks"]["frames"]["count"]), (0, &json!(true), &json!(2)), "{json}");

    let changed = frames("12.0");
    let (code, json, _) = audit(&["--freecam", &freecam, "--run", &run, "--frames", &changed]);
    assert_eq!((code, &json["valid"]), (1, &json!(false)), "{json}");
}

#[test]
fn runner_receipt_reports_objective_metadata_without_g6_hold() {
    let dir = Dir::new("runner-meta");
    let result = dir.write("result.json", &json!({"console": "series-x", "complete": true}).to_string());
    dir.write("frames.csv", "Application,ProcessID,SwapChainAddress,PresentRuntime,CPUStartQPC,MsBetweenPresents,MsGPUBusy\n\
game.exe,42,0xABC,DXGI,9990000,16.0,8.0\n");
    dir.write("pc-info.json", r#"{"gpus":[{"name":"NVIDIA GeForce RTX 5070","driver":"32.0.16.1742"}]}"#);
    let (code, json, _) = audit(&["--result", &result]);
    assert_eq!((code, &json["valid"]), (0, &json!(true)), "{json}");
    assert_eq!(json["checks"]["metadata"]["gpu"], "NVIDIA GeForce RTX 5070", "{json}");
    assert!(json.get("gates").is_none());
}

#[test]
fn runner_receipt_without_frames_or_completion_fails_closed() {
    let dir = Dir::new("runner-empty");
    let result = dir.write("result.json", "{}");
    let (code, json, _) = audit(&["--result", &result]);
    assert_eq!((code, &json["valid"]), (1, &json!(false)), "{json}");
}

#[test]
fn legacy_kit_receipt_parses_tolerantly_without_g0_g6_reject() {
    let dir = Dir::new("kit");
    let gate = json!({"status": "FAIL", "detail": "legacy gate"});
    let receipt = dir.write("gate_receipt.json", &json!({
        "overall": "REJECT",
        "runStatus": "COMPLETED",
        "gates": {"G1": gate}
    }).to_string());
    let fair = dir.write("fair.json", &json!({"console": "series-x", "consoleValuesHeld": true}).to_string());
    let (code, json, _) = audit(&["--receipt", &receipt, "--fair", &fair]);
    assert_eq!((code, &json["valid"]), (0, &json!(true)), "{json}");
    assert_eq!(json["checks"]["metadata"]["console"], "series-x");
    assert!(json.get("verdict").is_none());
}

#[test]
fn wrong_arguments_exit_with_4_and_help_names_every_form() {
    for args in [&["--receipt", "x"][..], &["--fair", "x"], &["--receipt", "x", "--fair", "x", "--frames", "x"], &["--freecam", "x", "--result", "x"], &["--no"], &[]] {
        let (code, json, _) = audit(args);
        assert_eq!((code, &json["error"]["code"]), (4, &json!("invalid_input")), "{args:?}");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_meridian-audit")).arg("--help").output().unwrap();
    let help = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(out.status.code(), Some(0));
    for word in ["--freecam <freecam.json> --run <run.json> [--frames <frames.csv>]", "--receipt <gate_receipt.json> --fair <fair.json>", "INVALID/INCOMPLETE"] {
        assert!(help.contains(word), "{word}: {help}");
    }
}

/// PresentMon records the way to each route too. The summary of a flight counts only the routes.
#[test]
fn a_flight_is_checked_against_the_frames_of_its_routes() {
    let dir = Dir::new("route-window");
    let row = |chain: &str, at: i64, ms: f64| format!("game.exe,42,{chain},DXGI,{at},{ms},8.0\n");
    let mut csv = "Application,ProcessID,SwapChainAddress,PresentRuntime,CPUStartQPC,MsBetweenPresents,MsGPUBusy\n".to_string();
    for at in 0..40 { csv += &row("0xA", 1000 + at * 100, if at < 20 { 100.0 } else { 10.0 }); }
    csv += &row("0xB", 3050, 5.0);
    dir.write("frames.csv", &csv);
    dir.write("camera.log", "H 2 10000 20 1 10\nU 1 21 2 6 1\nP 3 2000\nP 4 3000\nP 5 3950\nU 2 21 2 6 1\nP 4 4000\nP 5 4950\n");
    let freecam = dir.write("freecam.json", r#"{"complete": true, "measured": {"frames": 20, "fps": 100.0}}"#);
    let run = dir.write("result.json", r#"{"status": "ok"}"#);
    let (code, json, _) = audit(&["--freecam", &freecam, "--run", &run]);
    assert_eq!((code, &json["checks"]["frames"]["count"]), (0, &json!(20)), "{json}");

    let wrong = dir.write("freecam.json", r#"{"complete": true, "measured": {"frames": 41, "fps": 100.0}}"#);
    let (code, json, _) = audit(&["--freecam", &wrong, "--run", &run]);
    assert_eq!((code, &json["valid"]), (1, &json!(false)), "{json}");
}
