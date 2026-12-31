//! Offline measurement & receipt verification (`meridian-audit`).
//!
//! Validates pure measurement integrity (run completion, `frames.csv` / PresentMon
//! capture checks, raw vs. generated frame separation) and reports objective
//! environment & receipt metadata. Gate Rubric v3 (G0–G6) verdicts are not scored here.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const USAGE: &str = "Usage:
  meridian-audit --result <result.json> [--frames <frames.csv>]
  meridian-audit --freecam <freecam.json> --run <run.json> [--frames <frames.csv>]
  meridian-audit --receipt <gate_receipt.json> --fair <fair.json>

The first form verifies a meridian-runner flight (`result.json` + PresentMon `frames.csv`).
The second verifies a Freecam flight (`freecam.json` + `run.json` + `frames.csv`).
The third verifies an Activity Kit run (`gate_receipt.json` + `fair.json`) tolerantly.
Without --frames, `frames.csv` is looked for beside the supplied receipt files.
Prints structured JSON on stdout and a readable summary on stderr.
Exit codes: 0 VALID, 1 INVALID/INCOMPLETE, 4 wrong arguments.";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReceiptPaths {
    pub result: Option<PathBuf>,
    pub frames: Option<PathBuf>,
    pub freecam: Option<PathBuf>,
    pub run: Option<PathBuf>,
    pub receipt: Option<PathBuf>,
    pub fair: Option<PathBuf>,
}

#[derive(Debug, Clone)]
struct FramesInfo {
    format: &'static str,
    count: usize,
    fps_mean: Option<f64>,
    consistent_with_summary: bool,
    detail: String,
}

#[derive(Debug, Clone)]
pub struct AuditReport {
    pub kind: &'static str,
    pub valid: bool,
    pub summary: String,
    pub checks: Value,
    pub issues: Vec<String>,
}

impl AuditReport {
    pub fn to_json(&self) -> Value {
        json!({
            "schema": 1,
            "tool": "meridian-audit",
            "receipt": self.kind,
            "valid": self.valid,
            "status": if self.valid { "VALID" } else { "INVALID" },
            "summary": self.summary,
            "checks": self.checks,
            "issues": self.issues,
        })
    }

    pub fn human_summary(&self) -> String {
        let status = if self.valid { "VALID" } else { "INVALID" };
        let mut out = format!("meridian-audit: {status} ({})\n  {}\n", self.kind, self.summary);
        for issue in &self.issues {
            out.push_str(&format!("  - {issue}\n"));
        }
        out
    }
}

fn read_json_file(path: &Path) -> Result<Value, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    serde_json::from_str(trimmed).map_err(|e| format!("invalid JSON in {}: {e}", path.display()))
}

fn find_beside(base: &Path, name: &str) -> Option<PathBuf> {
    let dir = base.parent()?;
    let candidate = dir.join(name);
    candidate.is_file().then_some(candidate)
}

/// The frame times within the routes, by the `camera.log` beside `frames.csv`. None without a usable log.
fn route_frame_times(frames_csv: &Path, text: &str) -> Option<Vec<f64>> {
    let log = fs::read_to_string(find_beside(frames_csv, "camera.log")?).ok()?;
    let (_, windows) = crate::route_frames::windows(&log);
    if windows.is_empty() {
        return None;
    }
    let frames = crate::route_frames::parse_frames(text)?;
    Some(windows.values().flat_map(|window| crate::route_frames::frames_in(&frames, *window)).map(|frame| frame.ms).collect())
}

fn parse_frames_csv(path: &Path, expected_fps: Option<f64>, expected_samples: Option<u64>) -> Result<FramesInfo, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let mut lines = text.trim_start_matches('\u{feff}').lines().filter(|l| !l.trim().is_empty());
    let header_line = lines.next().ok_or_else(|| "frames.csv is empty".to_string())?;
    let headers: Vec<String> = header_line.split(',').map(|h| h.trim().to_ascii_lowercase()).collect();

    let (format, ft_idx, phase_idx) = if let Some(idx) = headers.iter().position(|h| h == "msbetweenpresents") {
        ("presentmon", idx, None)
    } else if let Some(idx) = headers.iter().position(|h| h == "frametime_ms") {
        ("flight-runner", idx, headers.iter().position(|h| h == "phase"))
    } else {
        return Err("frames.csv has neither MsBetweenPresents nor frametime_ms column".to_string());
    };

    // A flight's summary counts only the frames of its routes. The file also has those before, between and after them.
    let on_route = if format == "presentmon" { route_frame_times(path, &text) } else { None };
    let mut frame_times: Vec<f64> = Vec::new();
    for line in lines.filter(|_| on_route.is_none()) {
        let cols: Vec<&str> = line.split(',').collect();
        if let Some(p_idx) = phase_idx {
            if let Some(phase) = cols.get(p_idx).map(|s| s.trim()) {
                if !phase.is_empty() && !phase.eq_ignore_ascii_case("flight") && !phase.eq_ignore_ascii_case("quarter") {
                    continue;
                }
            }
        }
        let Some(raw) = cols.get(ft_idx).map(|s| s.trim()).filter(|s| !s.is_empty()) else {
            continue;
        };
        if let Ok(ms) = raw.parse::<f64>() {
            if ms.is_finite() && ms > 0.0 {
                frame_times.push(ms);
            }
        }
    }

    if let Some(times) = on_route {
        frame_times = times;
    }

    if frame_times.is_empty() {
        return Ok(FramesInfo {
            format,
            count: 0,
            fps_mean: None,
            consistent_with_summary: false,
            detail: "frames.csv contains 0 valid frame times".to_string(),
        });
    }

    let mean_ms = frame_times.iter().sum::<f64>() / frame_times.len() as f64;
    let fps_mean = 1000.0 / mean_ms;
    let mut consistent = true;
    let mut detail = format!("{} frame times ({format}, mean {:.1} FPS)", frame_times.len(), fps_mean);

    if let Some(want_samples) = expected_samples {
        if (frame_times.len() as i64 - want_samples as i64).abs() > 2 {
            consistent = false;
            detail = format!("frames.csv count {} does not match summary samples {}", frame_times.len(), want_samples);
        }
    }
    if consistent {
        if let Some(want_fps) = expected_fps {
            if want_fps > 0.0 && (fps_mean - want_fps).abs() > (want_fps * 0.05).max(1.5) {
                consistent = false;
                detail = format!("frames.csv mean FPS {:.1} differs from summary FPS {:.1}", fps_mean, want_fps);
            }
        }
    }

    Ok(FramesInfo {
        format,
        count: frame_times.len(),
        fps_mean: Some(fps_mean),
        consistent_with_summary: consistent,
        detail,
    })
}

fn read_pc_gpu(base: &Path) -> Option<String> {
    let pc_path = find_beside(base, "pc-info.json")?;
    let doc = read_json_file(&pc_path).ok()?;
    doc.pointer("/gpus/0/name")
        .and_then(Value::as_str)
        .or_else(|| doc.get("gpu_name").and_then(Value::as_str))
        .map(str::to_string)
}

fn audit_runner(result_path: &Path, frames_opt: Option<&Path>) -> AuditReport {
    let doc = match read_json_file(result_path) {
        Ok(v) => v,
        Err(err) => {
            return AuditReport {
                kind: "runner",
                valid: false,
                summary: err.clone(),
                checks: json!({}),
                issues: vec![err],
            };
        }
    };
    let mut issues = Vec::new();
    let completed = doc
        .get("complete")
        .and_then(Value::as_bool)
        .or_else(|| {
            doc.get("status").and_then(Value::as_str).map(|s| {
                s.eq_ignore_ascii_case("ok")
                    || s.eq_ignore_ascii_case("complete")
                    || s.eq_ignore_ascii_case("completed")
            })
        })
        .unwrap_or(false);
    if !completed {
        issues.push("run did not complete".to_string());
    }
    let expected_fps = doc.pointer("/capture/fps_mean").and_then(Value::as_f64)
        .or_else(|| doc.pointer("/summary/fps_mean").and_then(Value::as_f64));
    let expected_samples = doc.pointer("/capture/frames").and_then(Value::as_u64)
        .or_else(|| doc.pointer("/summary/samples").and_then(Value::as_u64));

    let frames_path = frames_opt.map(PathBuf::from).or_else(|| find_beside(result_path, "frames.csv"));
    let frames_json = match frames_path {
        Some(p) => match parse_frames_csv(&p, expected_fps, expected_samples) {
            Ok(info) => {
                if info.count == 0 || !info.consistent_with_summary {
                    issues.push(info.detail.clone());
                }
                json!({
                    "present": true,
                    "format": info.format,
                    "count": info.count,
                    "fps_mean": info.fps_mean,
                    "consistent": info.consistent_with_summary,
                    "detail": info.detail,
                })
            }
            Err(err) => {
                issues.push(err.clone());
                json!({"present": false, "detail": err})
            }
        },
        None => {
            issues.push("frames.csv not found".to_string());
            json!({"present": false, "detail": "frames.csv not found"})
        }
    };

    let metadata = json!({
        "console": doc.get("console").and_then(Value::as_str),
        "gpu": doc.pointer("/hardware/gpu").and_then(Value::as_str).map(str::to_string).or_else(|| read_pc_gpu(result_path)),
        "resolution": doc.get("resolution").or_else(|| doc.pointer("/picture/resolution")),
        "upscaler": doc.get("upscaler").or_else(|| doc.pointer("/picture/upscaler")),
        "frame_generation_off": doc.get("frame_generation_off"),
    });

    let valid = issues.is_empty();
    let summary = if valid {
        "Measurement receipt is valid.".to_string()
    } else {
        issues.join("; ")
    };
    AuditReport {
        kind: "runner",
        valid,
        summary,
        checks: json!({"completed": completed, "frames": frames_json, "metadata": metadata}),
        issues,
    }
}

fn audit_freecam(freecam_path: &Path, run_path: &Path, frames_opt: Option<&Path>) -> AuditReport {
    let freecam = match read_json_file(freecam_path) {
        Ok(v) => v,
        Err(err) => {
            return AuditReport {
                kind: "virage",
                valid: false,
                summary: err.clone(),
                checks: json!({}),
                issues: vec![err],
            };
        }
    };
    let run = match read_json_file(run_path) {
        Ok(v) => v,
        Err(err) => {
            return AuditReport {
                kind: "virage",
                valid: false,
                summary: err.clone(),
                checks: json!({}),
                issues: vec![err],
            };
        }
    };
    let mut issues = Vec::new();
    let completed = freecam
        .get("complete")
        .and_then(Value::as_bool)
        .or_else(|| freecam.pointer("/measured/complete").and_then(Value::as_bool))
        .or_else(|| {
            freecam.get("status").and_then(Value::as_str).map(|s| {
                s.eq_ignore_ascii_case("complete") || s.eq_ignore_ascii_case("completed")
            })
        })
        .unwrap_or(false);
    if !completed {
        issues.push("flight did not complete".to_string());
    }
    let expected_fps = run.pointer("/summary/fps_mean").and_then(Value::as_f64)
        .or_else(|| freecam.pointer("/measured/fps").and_then(Value::as_f64));
    let expected_samples = run.pointer("/summary/samples").and_then(Value::as_u64)
        .or_else(|| freecam.pointer("/measured/frames").and_then(Value::as_u64));

    let frames_path = frames_opt
        .map(PathBuf::from)
        .or_else(|| find_beside(run_path, "frames.csv"))
        .or_else(|| find_beside(freecam_path, "frames.csv"));
    let frames_json = match frames_path {
        Some(p) => match parse_frames_csv(&p, expected_fps, expected_samples) {
            Ok(info) => {
                if info.count == 0 || !info.consistent_with_summary {
                    issues.push(info.detail.clone());
                }
                json!({
                    "present": true,
                    "format": info.format,
                    "count": info.count,
                    "fps_mean": info.fps_mean,
                    "consistent": info.consistent_with_summary,
                    "detail": info.detail,
                })
            }
            Err(err) => {
                issues.push(err.clone());
                json!({"present": false, "detail": err})
            }
        },
        None => {
            issues.push("frames.csv not found".to_string());
            json!({"present": false, "detail": "frames.csv not found"})
        }
    };

    let metadata = json!({
        "console": freecam.get("console").and_then(Value::as_str).or_else(|| run.get("console").and_then(Value::as_str)),
        "gpu": freecam.pointer("/hardware/gpu").and_then(Value::as_str).map(str::to_string).or_else(|| read_pc_gpu(freecam_path)),
        "engine_frames": freecam.pointer("/quality/engine"),
        "kv_receipt": freecam.pointer("/check/kv_receipt"),
    });

    let valid = issues.is_empty();
    let summary = if valid {
        "Freecam flight measurement is valid.".to_string()
    } else {
        issues.join("; ")
    };
    AuditReport {
        kind: "virage",
        valid,
        summary,
        checks: json!({"completed": completed, "frames": frames_json, "metadata": metadata}),
        issues,
    }
}

fn audit_kit(receipt_path: &Path, fair_path: &Path) -> AuditReport {
    let receipt_doc = match read_json_file(receipt_path) {
        Ok(v) => v,
        Err(err) => {
            return AuditReport {
                kind: "kit",
                valid: false,
                summary: err.clone(),
                checks: json!({}),
                issues: vec![err],
            };
        }
    };
    let fair_doc = match read_json_file(fair_path) {
        Ok(v) => v,
        Err(err) => {
            return AuditReport {
                kind: "kit",
                valid: false,
                summary: err.clone(),
                checks: json!({}),
                issues: vec![err],
            };
        }
    };
    let parsed = crate::receipt::parse_gate_receipt(&receipt_doc);
    let mut issues = Vec::new();
    let completed = parsed
        .as_ref()
        .is_some_and(|r| r.valid && r.run_status.as_deref().is_none_or(|s| s.eq_ignore_ascii_case("COMPLETED")));
    if !completed {
        issues.push("kit run did not report COMPLETED status".to_string());
    }
    let metadata = json!({
        "console": fair_doc.get("console").and_then(Value::as_str).or_else(|| parsed.as_ref().and_then(|r| r.console.as_deref())),
        "consoleValuesHeld": crate::receipt::console_values_held(&receipt_doc, &fair_doc),
        "runStatus": parsed.as_ref().and_then(|r| r.run_status.as_deref()),
        "kv_receipt": parsed.as_ref().and_then(|r| r.kv_receipt.as_ref()),
    });
    let valid = issues.is_empty();
    let summary = if valid {
        "Activity Kit receipt is valid.".to_string()
    } else {
        issues.join("; ")
    };
    AuditReport {
        kind: "kit",
        valid,
        summary,
        checks: json!({"completed": completed, "metadata": metadata}),
        issues,
    }
}

fn parse_args(args: &[String]) -> Result<ReceiptPaths, String> {
    let mut paths = ReceiptPaths::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let slot = match arg.as_str() {
            "--result" => &mut paths.result,
            "--frames" => &mut paths.frames,
            "--freecam" => &mut paths.freecam,
            "--run" => &mut paths.run,
            "--receipt" => &mut paths.receipt,
            "--fair" => &mut paths.fair,
            other => return Err(format!("Unknown argument: {other}")),
        };
        let value = iter
            .next()
            .map(|v| v.trim())
            .filter(|v| !v.is_empty())
            .ok_or_else(|| format!("{arg} needs a value."))?;
        if slot.replace(PathBuf::from(value)).is_some() {
            return Err(format!("{arg} was passed twice."));
        }
    }
    let has_runner = paths.result.is_some();
    let has_freecam = paths.freecam.is_some() || paths.run.is_some();
    let has_kit = paths.receipt.is_some() || paths.fair.is_some();
    let modes = usize::from(has_runner) + usize::from(has_freecam) + usize::from(has_kit);
    if modes != 1 {
        return Err("Provide exactly one receipt form: --result, --freecam + --run, or --receipt + --fair.".into());
    }
    if has_freecam && (paths.freecam.is_none() || paths.run.is_none()) {
        return Err("--freecam and --run must be passed together.".into());
    }
    if has_kit && (paths.receipt.is_none() || paths.fair.is_none() || paths.frames.is_some()) {
        return Err("--receipt and --fair must be passed together without --frames.".into());
    }
    Ok(paths)
}

/// Entrypoint for `meridian-audit`. Exit codes: 0 VALID, 1 INVALID/INCOMPLETE, 4 wrong arguments.
pub fn audit_cli_main(args: Vec<String>) -> i32 {
    if matches!(args.first().map(String::as_str), Some("--help" | "-h" | "help")) && args.len() == 1 {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{USAGE}").and_then(|_| out.flush());
        return 0;
    }
    let paths = match parse_args(&args) {
        Ok(p) => p,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{}", json!({"schema": 1, "error": {"code": "invalid_input", "message": message}}));
            return 4;
        }
    };
    let report = if let Some(result) = &paths.result {
        audit_runner(result, paths.frames.as_deref())
    } else if let (Some(freecam), Some(run)) = (&paths.freecam, &paths.run) {
        audit_freecam(freecam, run, paths.frames.as_deref())
    } else if let (Some(receipt), Some(fair)) = (&paths.receipt, &paths.fair) {
        audit_kit(receipt, fair)
    } else {
        return 4;
    };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", report.to_json()).and_then(|_| out.flush());
    let _ = write!(std::io::stderr(), "{}", report.human_summary());
    if report.valid { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_accepts_three_forms_and_rejects_mixed() {
        let v = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
        assert!(parse_args(&v("--result r.json")).is_ok());
        assert!(parse_args(&v("--freecam f.json --run r.json --frames c.csv")).is_ok());
        assert!(parse_args(&v("--receipt g.json --fair f.json")).is_ok());
        assert!(parse_args(&v("--receipt g.json")).is_err());
        assert!(parse_args(&v("--receipt g.json --fair f.json --frames c.csv")).is_err());
        assert!(parse_args(&v("--result r.json --freecam f.json --run x.json")).is_err());
    }

    #[test]
    fn audit_runner_fails_closed_on_empty_json_without_frames() {
        let dir = std::env::temp_dir().join(format!("meridian-audit-runner-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let result = dir.join("result.json");
        std::fs::write(&result, "{}").unwrap();
        let report = audit_runner(&result, None);
        assert!(!report.valid, "empty result.json without frames.csv must fail: {report:?}");
        assert!(report.issues.iter().any(|i| i.contains("did not complete")));
        assert!(report.issues.iter().any(|i| i.contains("frames.csv")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_runner_accepts_status_ok_with_matching_frames() {
        let dir = std::env::temp_dir().join(format!("meridian-audit-runner-ok-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let result = dir.join("result.json");
        let frames = dir.join("frames.csv");
        let csv = (0..10).fold(
            "Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string(),
            |text, at| text + &format!("demo.exe,42,0xA,100,{}\n", 10_001 + at * 100),
        );
        std::fs::write(&frames, csv).unwrap();
        std::fs::write(
            &result,
            json!({
                "status": "ok",
                "summary": {"fps_mean": 10.0, "samples": 10}
            })
            .to_string(),
        )
        .unwrap();
        let report = audit_runner(&result, Some(&frames));
        assert!(report.valid, "status=ok with matching frames.csv should pass: {report:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audit_freecam_fails_closed_when_completion_fields_omitted() {
        let dir = std::env::temp_dir().join(format!("meridian-audit-freecam-incomplete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let freecam = dir.join("freecam.json");
        let run = dir.join("run.json");
        let frames = dir.join("frames.csv");
        let csv = (0..10).fold(
            "Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC\n".to_string(),
            |text, at| text + &format!("demo.exe,42,0xA,100,{}\n", 10_001 + at * 100),
        );
        std::fs::write(&frames, csv).unwrap();
        std::fs::write(&freecam, "{}").unwrap();
        std::fs::write(&run, json!({"summary": {"fps_mean": 10.0, "samples": 10}}).to_string()).unwrap();
        let report = audit_freecam(&freecam, &run, Some(&frames));
        assert!(!report.valid, "missing completion fields must fail closed: {report:?}");
        assert!(report.issues.iter().any(|i| i.contains("did not complete")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
