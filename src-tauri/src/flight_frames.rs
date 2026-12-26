//! The frames of a saved flight for the graph on the Results page, and what limited each zone's frame rate. It only reads
//! what the flight left behind. No score, check or comparison uses any of it.
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::{json, Value};

use crate::flight_points::{frames_in, parse_frames, windows};
use crate::{active_project, freecam, freecam_run, read_state};

/// The GPU limits the frame rate where it is busy for at least this part of the time.
const GPU_LIMITED: f64 = 0.90;
/// Frames before and after a frame that are judged with it: the GPU finishes a frame a little earlier or later than the
/// next one is shown, so that a single frame says little.
const AROUND: usize = 5;
/// The frame rate cap is the limit from this part of it on.
const AT_CAP: f64 = 0.98;

struct Frame {
    /// Second of the zone at which the frame began.
    at: f64,
    ms: f64,
    gpu_busy: Option<f64>,
}

struct Zone {
    index: usize,
    seconds: f64,
    frames: Vec<Frame>,
}

/// The zones from PresentMon's `frames.csv` and the runner's `camera.log`. None when it is not PresentMon's file.
fn of_presentmon(camera: &str, frames: &str) -> Option<Vec<Zone>> {
    let frames = parse_frames(frames)?;
    let (ticks, windows) = windows(camera);
    let seconds = |ticks_between: i64| ticks_between as f64 / ticks as f64;
    Some(windows.into_iter().map(|(index, (from, to))| Zone {
        index, seconds: seconds(to - from),
        frames: frames_in(&frames, (from, to)).into_iter().map(|frame| Frame { at: seconds(frame.start - from), ms: frame.ms, gpu_busy: frame.gpu_busy }).collect(),
    }).collect())
}

/// The zones from the `frames.csv` that flights up to v0.3 wrote: one row for each shown frame, without GPU times.
fn of_native(text: &str) -> Vec<Zone> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let names: Vec<&str> = lines.next().unwrap_or("").split(',').map(str::trim).collect();
    let column = |name: &str| names.iter().position(|known| *known == name);
    let (Some(elapsed), Some(chain), Some(ms), Some(pass)) = (column("elapsed_seconds"), column("swap_chain"), column("frametime_ms"), column("pass")) else { return Vec::new() };
    // Pass, second at which the frame was shown, and its time. The first frame of a pass has none.
    let mut chains: BTreeMap<&str, Vec<(usize, f64, Option<f64>)>> = BTreeMap::new();
    for line in lines {
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        if cells.len() != names.len() { continue; }
        let (Ok(pass), Ok(shown)) = (cells[pass].parse(), cells[elapsed].parse()) else { continue };
        chains.entry(cells[chain]).or_default().push((pass, shown, cells[ms].parse().ok().filter(|ms: &f64| ms.is_finite() && *ms > 0.0)));
    }
    // The swap chain with the most frame times, as for the 1% low.
    let Some(rows) = chains.into_values().max_by_key(|rows| rows.iter().filter(|(_, _, ms)| ms.is_some()).count()) else { return Vec::new() };
    let mut zones: BTreeMap<usize, (f64, Zone)> = BTreeMap::new();
    for (index, shown, ms) in rows {
        let (began, zone) = zones.entry(index).or_insert_with(|| (shown - ms.unwrap_or(0.0) / 1000.0, Zone { index, seconds: 0.0, frames: Vec::new() }));
        zone.seconds = shown - *began;
        if let Some(ms) = ms { zone.frames.push(Frame { at: (shown - ms / 1000.0 - *began).max(0.0), ms, gpu_busy: None }); }
    }
    zones.into_values().map(|(_, zone)| zone).collect()
}

fn round(value: f64, digits: i32) -> f64 { (value * 10f64.powi(digits)).round() / 10f64.powi(digits) }

/// The shares of a zone's time that the GPU, the frame rate cap and everything before the GPU (game, driver, processor)
/// set the frame rate. They add up to 100. Null without GPU times.
fn limited_by(frames: &[Frame], cap: Option<f64>) -> Value {
    // Frame time, GPU time and number of the measured frames before each position.
    let mut sums: Vec<(f64, f64, usize)> = vec![(0.0, 0.0, 0)];
    for frame in frames {
        let (ms, busy, count) = sums[sums.len() - 1];
        sums.push(frame.gpu_busy.map_or((ms, busy, count), |gpu| (ms + frame.ms, busy + gpu, count + 1)));
    }
    let (whole, busy, measured) = sums[frames.len()];
    // PresentMon writes zeros when it could not follow the GPU.
    if whole <= 0.0 || busy <= 0.0 { return Value::Null; }
    let (mut gpu, mut at_cap) = (0.0, 0.0);
    for (at, frame) in frames.iter().enumerate().filter(|(_, frame)| frame.gpu_busy.is_some()) {
        let (from, to) = (sums[at.saturating_sub(AROUND)], sums[(at + AROUND + 1).min(frames.len())]);
        let (ms, busy, count) = (to.0 - from.0, to.1 - from.1, (to.2 - from.2) as f64);
        if busy >= GPU_LIMITED * ms { gpu += frame.ms; }
        else if cap.is_some_and(|cap| 1000.0 * count >= AT_CAP * cap * ms) { at_cap += frame.ms; }
    }
    let (gpu, at_cap) = (round(gpu / whole * 100.0, 1), round(at_cap / whole * 100.0, 1));
    json!({"gpu_pct": gpu, "cap_pct": at_cap, "cpu_pct": round((100.0 - gpu - at_cap).max(0.0), 1), "unmeasured": frames.len() - measured})
}

/// The measured round of the flight in `folder`.
fn of(folder: &Path) -> Result<Value, String> {
    const NONE: &str = "This flight left no frame times.";
    let text = |path: &Path| fs::read(path).map(|raw| String::from_utf8_lossy(&raw).into_owned()).unwrap_or_default();
    let measured = folder.join("measured");
    let own = measured.join("run");
    let run = if own.join("frames.csv").is_file() { own } else { freecam::find_run(&measured).map_err(|_| NONE.to_string())? };
    let frames = text(&run.join("frames.csv"));
    let zones = of_presentmon(&text(&run.join("camera.log")), &frames).unwrap_or_else(|| of_native(&frames));
    let flight: Value = serde_json::from_str(&text(&folder.join("freecam.json"))).unwrap_or(Value::Null);
    let cap = flight["fps_cap"].as_f64().filter(|cap| *cap > 0.0);
    let zones: Vec<Value> = zones.iter().filter(|zone| !zone.frames.is_empty() && zone.seconds > 0.0).map(|zone| json!({
        "index": zone.index, "seconds": round(zone.seconds, 4),
        "at": zone.frames.iter().map(|frame| round(frame.at, 4)).collect::<Vec<_>>(), "ms": zone.frames.iter().map(|frame| round(frame.ms, 3)).collect::<Vec<_>>(),
        "limited": limited_by(&zone.frames, cap),
    })).collect();
    if zones.is_empty() { return Err(NONE.into()); }
    Ok(json!({"ok": true, "zones": zones, "gpu_limited_from_pct": (GPU_LIMITED * 100.0).round()}))
}

#[tauri::command]
pub(crate) async fn flight_frames(dir: String) -> Value {
    let root = freecam_run::flights_root(active_project(&read_state()));
    let read = tokio::task::spawn_blocking(move || of(&freecam_run::own_flight(&root, &dir)?)).await;
    read.unwrap_or_else(|err| Err(err.to_string())).unwrap_or_else(|message| json!({"ok": false, "message": message}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steady(count: usize, ms: f64, gpu_busy: Option<f64>) -> Vec<Frame> {
        (0..count).map(|at| Frame { at: at as f64 * ms / 1000.0, ms, gpu_busy }).collect()
    }

    #[test]
    fn the_shares_say_what_the_frames_waited_for() {
        assert_eq!(limited_by(&steady(100, 10.0, Some(9.8)), None), json!({"gpu_pct": 100.0, "cap_pct": 0.0, "cpu_pct": 0.0, "unmeasured": 0}));
        assert_eq!(limited_by(&steady(100, 10.0, Some(5.0)), None)["cpu_pct"], json!(100.0));
        // A slow half counts by its time, not by its frames. Around the change up to AROUND frames go to the other side.
        let mut mixed = steady(100, 10.0, Some(10.0));
        mixed.extend(steady(100, 30.0, Some(6.0)));
        let found = limited_by(&mixed, None);
        assert!((found["cpu_pct"].as_f64().unwrap() - 75.0).abs() < 2.0, "{found}");
        assert_eq!(round(found["cpu_pct"].as_f64().unwrap() + found["gpu_pct"].as_f64().unwrap(), 1), 100.0);
        // Single frames that finish early or late do not count.
        let uneven: Vec<Frame> = (0..200).map(|at| Frame { at: 0.0, ms: 10.0, gpu_busy: Some(if at % 2 == 0 { 7.0 } else { 13.0 }) }).collect();
        assert_eq!(limited_by(&uneven, None)["gpu_pct"], json!(100.0));
    }

    #[test]
    fn a_frame_rate_cap_is_no_slow_processor() {
        let capped = steady(100, 1000.0 / 60.0, Some(6.0));
        assert_eq!(limited_by(&capped, Some(60.0))["cap_pct"], json!(100.0));
        assert_eq!(limited_by(&capped, Some(240.0))["cpu_pct"], json!(100.0));
        assert_eq!(limited_by(&steady(100, 1000.0 / 60.0, Some(16.6)), Some(60.0))["gpu_pct"], json!(100.0), "the GPU just makes it");
    }

    #[test]
    fn without_gpu_times_there_is_no_claim() {
        assert!(limited_by(&steady(100, 10.0, None), None).is_null());
        assert!(limited_by(&steady(100, 10.0, Some(0.0)), None).is_null());
        assert!(limited_by(&[], None).is_null());
        let mut some = steady(100, 10.0, Some(9.9));
        some.extend(steady(7, 10.0, None));
        let found = limited_by(&some, None);
        assert_eq!((&found["gpu_pct"], &found["unmeasured"]), (&json!(100.0), &json!(7)));
    }

    #[test]
    fn frames_of_both_formats_are_read() {
        let dir = crate::build_repairs::ScratchFolder::new("flight-frames").unwrap();
        assert!(of(&dir.0).is_err());
        let native = dir.0.join("measured").join("20261225T000000Z-1");
        fs::create_dir_all(&native).unwrap();
        fs::write(dir.0.join("freecam.json"), r#"{"fps_cap": 240}"#).unwrap();
        fs::write(native.join("run.json"), "{}").unwrap();
        fs::write(native.join("frames.csv"), "elapsed_seconds,qpc_ticks,qpc_hz,swap_chain,frametime_ms,pass,phase\r\n\
            1.000,10000,10000,A,,1,flight\r\n1.010,10100,10000,A,10.0,1,flight\r\n1.015,10150,10000,B,,1,flight\r\n1.030,10300,10000,A,20.0,1,half\r\n\
            9.000,90000,10000,A,,2,flight\r\n9.040,90400,10000,A,40.0,2,flight\r\n").unwrap();
        let found = of(&dir.0).unwrap();
        assert_eq!(found["zones"], json!([
            {"index": 1, "seconds": 0.03, "at": [0.0, 0.01], "ms": [10.0, 20.0], "limited": null},
            {"index": 2, "seconds": 0.04, "at": [0.0], "ms": [40.0], "limited": null}]));

        let run = dir.0.join("measured").join("run");
        fs::create_dir_all(&run).unwrap();
        fs::write(run.join("camera.log"), "H 2 1000 20 1 10\nU 3 21 2 6 1\nP 4 10000\nP 5 10100\n").unwrap();
        fs::write(run.join("frames.csv"), "\u{feff}Application,ProcessID,SwapChainAddress,MsBetweenPresents,CPUStartQPC,MsGPUBusy\n\
            demo.exe,42,0xA,10,9990,9.9\ndemo.exe,42,0xA,50,10000,49.5\ndemo.exe,42,0xA,50,10050,NA\ndemo.exe,42,0xA,10,10200,9.9\n").unwrap();
        let found = of(&dir.0).unwrap();
        assert_eq!(found["zones"], json!([{"index": 3, "seconds": 0.1, "at": [0.0, 0.05], "ms": [50.0, 50.0],
            "limited": {"gpu_pct": 100.0, "cap_pct": 0.0, "cpu_pct": 0.0, "unmeasured": 1}}]));
    }
}
