// SPDX-License-Identifier: GPL-3.0-only
//! Integration tests for tracks, player teleport, clock changes, and multi-zone
//! failure/stop handling against the stand-in game.

use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use runner_camera::flight::Phase;
use runner_camera::log::MAP_CELL_M;
use runner_camera::starter::result::Status;
use runner_camera::track::Track;
use serde_json::Value;

use crate::bench::{Flown, ROUTE, Test};

const ZONE1_ROUTE: &str = r#"{
    "schema": 1, "name": "alpha", "origin": "made up for track test",
    "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": 50.0,
    "clock_changes": [{"t": 1.5, "time_of_day": "22:00"}],
    "samples": [
        {"t": 0.0, "x": 100.0, "y": 200.0, "z": 25.0, "yaw": 0.0, "pitch": -10.0},
        {"t": 3.0, "x": 106.0, "y": 200.0, "z": 25.0, "yaw": 20.0, "pitch": -10.0}
    ]}"#;

pub const ZONE2_ROUTE: &str = r#"{
    "schema": 1, "name": "beta", "origin": "made up for track test",
    "time_of_day": "08:00", "weather": "RAIN", "fov_deg": 55.0,
    "samples": [
        {"t": 0.0, "x": -300.0, "y": -400.0, "z": 30.0, "yaw": -90.0, "pitch": -5.0},
        {"t": 3.0, "x": -300.0, "y": -394.0, "z": 30.0, "yaw": -70.0, "pitch": -5.0}
    ]}"#;

pub fn write_track(dir: &Path, r1: &str, r2: &str, track_json: &str) -> Track {
    let folder = dir.join("track-files");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("alpha.json"), r1).unwrap();
    std::fs::write(folder.join("beta.json"), r2).unwrap();
    let tp = folder.join("track.json");
    std::fs::write(&tp, track_json).unwrap();
    Track::load(&tp).unwrap()
}

const TWO_ZONE_TRACK: &str = r#"{
    "schema": 1,
    "name": "two-zone-test",
    "origin": "made up for integration test",
    "zones": [
        {
            "name": "alpha",
            "route": "alpha.json",
            "place": {"x": 100.0, "y": 200.0, "z": 10.0},
            "settle_s": 0.8
        },
        {
            "name": "beta",
            "route": "beta.json",
            "place": {"x": -300.0, "y": -400.0, "z": 12.0}
        }
    ]
}"#;

#[test]
fn a_track_with_two_zones_and_a_clock_change_passes() {
    let t = Test::new("track-two", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, TWO_ZONE_TRACK);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();

    // Track metadata and both zones are in result.json.
    let info = f.report.track.as_ref().unwrap();
    assert_eq!(
        (info.name.as_str(), info.sha256.as_str()),
        ("two-zone-test", track.sha256.as_str())
    );
    let zones = f.report.zones.as_ref().unwrap();
    assert_eq!(zones.len(), 2);
    for (i, name) in [(0, "alpha"), (1, "beta")] {
        let z = &zones[i];
        assert_eq!((z.name.as_str(), z.status, &z.reason), (name, Some(Status::Ok), &None));
        assert_eq!(z.camera.lag_frames, Some(1));
        assert_eq!(z.camera.samples, Some(3));
        assert!(z.capture.frames.unwrap() >= 165, "{:?}", z.capture);
    }
    // Pooled capture covers both zones together.
    let z_sum = zones[0].capture.frames.unwrap() + zones[1].capture.frames.unwrap();
    assert_eq!(f.report.capture.frames, Some(z_sum));
    assert!((f.report.capture.fps.unwrap() - 60.0).abs() < 0.5);
    assert_eq!(f.report.camera.samples, Some(6));

    // Verify the clock change happened in zone 1 (12:00 -> 22:00) and both teleports occurred.
    let tlog = f.track_log();
    assert_eq!(tlog.zones.len(), 2);
    assert!(tlog.zones[0].log.teleport.is_some());
    assert!(tlog.zones[1].log.teleport.is_some());
    let z1 = &tlog.zones[0].log;
    let route_start = z1.start_of(Phase::Route).unwrap();
    let route_end = z1.start_of(Phase::Done).unwrap();
    let saw_noon =
        z1.skies.iter().any(|s| s.at >= route_start && s.at <= route_end && s.hour == 12);
    let saw_night =
        z1.skies.iter().any(|s| s.at >= route_start && s.at <= route_end && s.hour == 22);
    assert!(saw_noon && saw_night, "zone 1 skies: {:?}", z1.skies);

    // Progress lines carry zone (1-based), zones, and zone_name.
    let saw_z1 = f.progress.iter().any(|p| {
        p["zone"] == 1 && p["zones"] == 2 && p["zone_name"] == "alpha" && p["phase"] == "route"
    });
    let saw_z2 = f.progress.iter().any(|p| {
        p["zone"] == 2 && p["zones"] == 2 && p["zone_name"] == "beta" && p["phase"] == "route"
    });
    assert!(saw_z1 && saw_z2, "progress: {:?}", f.progress);
}

/// The game can stop its scripts for some seconds and go on, as after a pause.
#[test]
fn scripts_that_stop_for_a_while_are_told_once_and_the_track_goes_on() {
    const STOP: &str = "the game runs none of its scripts";
    const AGAIN: &str = "the game runs its scripts again, after ";
    let told = |f: &Flown| {
        assert_eq!((f.notes.matches(STOP).count(), f.notes.matches(AGAIN).count()), (1, 1));
        let is_stop = |p: &&Value| p["text"].as_str().is_some_and(|s| s.starts_with(STOP));
        let line = f.progress.iter().find(is_stop).unwrap();
        (line["phase"].as_str().unwrap().to_string(), line["zone"].as_u64())
    };
    std::thread::scope(|s| {
        // About 390 puts come in the first zone. In the second one the camera
        // then stands at the start of the route for 3 s.
        s.spawn(|| {
            let t = Test::new("track-pause-z2", &["pause=500", "resume=4000"]);
            let place = r#""z": 12.0}"#;
            let json = TWO_ZONE_TRACK.replace(place, &format!(r#"{place}, "settle_s": 3.0"#));
            let f = t.fly_track(&write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, &json));
            f.ends(0, Status::Ok, "");
            f.track_all_given_back();
            f.says(&["zone 2 (beta): moving player", STOP, AGAIN, "flying beta"]);
            assert_eq!(told(&f), ("moving".into(), Some(2)));
        });
        // On a route of 8 s. That such a flight fails is up to the judge.
        s.spawn(|| {
            let mut t = Test::new("pause-route", &["pause=200", "resume=4000"]);
            t.route = ROUTE.replace("\"t\": 3.0", "\"t\": 8.0");
            let f = t.fly();
            f.ends(1, Status::Failed, "");
            f.all_given_back();
            f.says(&["flying short", STOP, AGAIN, "the route is flown", "one-second samples"]);
            assert_eq!(told(&f), ("route".into(), None));
            assert_eq!(f.phases(), ["starting", "loading", "moving", "route", "closing"]);
        });
    });
}

#[test]
fn a_clock_change_works_in_a_single_route_too() {
    let mut t = Test::new("route-clock", &[]);
    t.route = ROUTE.replace(
        "\"fov_deg\": null,",
        "\"fov_deg\": null, \"clock_changes\": [{\"t\": 1.5, \"time_of_day\": \"22:00\"}],",
    );
    let f = t.fly();
    f.ends(0, Status::Ok, "");
    f.all_given_back();
    let log = f.log();
    let from = log.start_of(Phase::Route).unwrap();
    let to = log.start_of(Phase::Done).unwrap();
    assert!(log.skies.iter().any(|s| s.at >= from && s.at <= to && s.hour == 12));
    assert!(log.skies.iter().any(|s| s.at >= from && s.at <= to && s.hour == 22));
}

#[test]
fn a_failed_second_zone_keeps_the_first_and_names_the_second() {
    let t = Test::new("track-fail-z2", &[]);
    let bad_z2 = ZONE2_ROUTE.replace("RAIN", "NO_SUCH_SKY");
    let track = write_track(&t.out, ZONE1_ROUTE, &bad_z2, TWO_ZONE_TRACK);
    let f = t.fly_track(&track);
    f.ends(1, Status::Failed, "zone 2 (beta)");
    f.ends(1, Status::Failed, "no such weather");
    f.track_all_given_back();

    let zones = f.report.zones.as_ref().unwrap();
    assert_eq!(zones[0].status, Some(Status::Ok));
    assert!(zones[0].capture.frames.unwrap() >= 165);
    assert_eq!(zones[1].status, Some(Status::Failed));
    assert!(zones[1].reason.as_deref().unwrap().contains("no such weather"));
    assert_eq!(zones[1].capture.frames, None);
    // Top-level capture still keeps already measured zone 1.
    assert_eq!(f.report.capture.frames, zones[0].capture.frames);
}

#[test]
fn a_stop_in_the_second_zone_gives_everything_back_and_keeps_the_first() {
    let t = Test::new("track-stop-z2", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, TWO_ZONE_TRACK);
    let f = std::thread::scope(|s| {
        s.spawn(|| {
            let from = Instant::now();
            // Wait until zone 2 enters its route phase (`U 2 ` followed later by `P 4 `).
            let in_z2_route = || {
                let text = std::fs::read_to_string(t.out.join("camera.log")).unwrap_or_default();
                text.split_once("\nU 2 ").is_some_and(|(_, tail)| tail.contains("\nP 4 "))
            };
            while !in_z2_route() && from.elapsed() < Duration::from_secs(45) {
                std::thread::sleep(Duration::from_millis(50));
            }
            t.stop.store(true, SeqCst);
        });
        t.fly_track(&track)
    });
    f.ends(3, Status::Stopped, "stopped by the caller");
    f.track_all_given_back();
    let zones = f.report.zones.as_ref().unwrap();
    assert_eq!(zones[0].status, Some(Status::Ok));
    assert!(zones[0].capture.frames.unwrap() >= 165);
    assert_eq!(zones[1].status, Some(Status::Stopped));
    assert_eq!(zones[1].capture.frames, None);
}

#[test]
fn a_broken_track_is_refused_before_the_game_starts() {
    let out = Test::new("track-refused", &[]).out;
    let bad_dir = out.parent().unwrap().join(format!(
        "bad-track-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&bad_dir).unwrap();
    let bad_track = bad_dir.join("broken.json");
    std::fs::write(
        &bad_track,
        r#"{"schema":1,"name":"broken","origin":"test","zones":[{"route":"missing.json"}]}"#,
    )
    .unwrap();
    let line = "fly --build none.exe --game none.exe --console series-s --prefix VICTORY_ \
                --cache none --data none --track";
    let done = std::process::Command::new(env!("CARGO_BIN_EXE_meridian-runner"))
        .args(line.split_whitespace())
        .args([bad_track.to_str().unwrap(), "--out", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(2));
    let result: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["status"], "failed");
    assert!(result["reason"].as_str().unwrap().starts_with("--track: "));
    assert!(result["game_exit_code"].is_null());
}

#[test]
fn scene_controls_are_applied_and_given_back() {
    let scene_track = r#"{
        "schema": 1,
        "name": "scene-test",
        "origin": "made up for scene test",
        "zones": [
            {
                "name": "alpha",
                "route": "alpha.json",
                "place": {"x": 100.0, "y": 200.0, "z": 10.0},
                "scene": {
                    "invincible": true,
                    "no_wanted": true,
                    "traffic": 0.5
                }
            },
            {
                "name": "beta",
                "route": "beta.json",
                "scene": {
                    "invincible": false,
                    "no_wanted": false,
                    "traffic": "natural"
                }
            }
        ]
    }"#;
    let t = Test::new("track-scene", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, scene_track);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let stdout = std::fs::read_to_string(f.out.join("game-stdout.txt")).unwrap();
    let line = stdout.lines().find(|l| l.starts_with("scene_summary ")).unwrap_or("");
    assert!(line.contains("invincible_calls=") && !line.contains("invincible_calls=0"), "{line}");
    assert!(line.contains("wanted_cleared=") && !line.contains("wanted_cleared=0"), "{line}");
    assert!(line.contains("traffic_calls=") && !line.contains("traffic_calls=0"), "{line}");
}

const BLAST_TRACK: &str = r#"{
    "schema": 1,
    "name": "blast-test",
    "origin": "made up for explosion test",
    "zones": [
        {
            "name": "alpha",
            "route": "alpha.json",
            "place": {"x": 100.0, "y": 200.0, "z": 10.0},
            "scene": {
                "invincible": true,
                "explosions": [
                    {"t": 0.0, "east_m": 15.0, "north_m": 0.0},
                    {"t": 1.0, "east_m": -12.0, "north_m": 9.5, "up_m": 1.0, "kind": 2},
                    {"t": 1.0, "east_m": 20.0, "north_m": -20.0, "up_m": 1.0},
                    {"t": 3.0, "east_m": 0.0, "north_m": 30.0}
                ]
            }
        },
        {"name": "beta", "route": "beta.json"}
    ]
}"#;

#[test]
fn the_explosions_of_a_scene_are_set_off_on_the_route() {
    let t = Test::new("track-blast", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, BLAST_TRACK);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let tlog = f.track_log();
    let set_off = &tlog.zones[0].log.explosions;
    let places: Vec<_> = set_off.iter().map(|e| (e.pos, e.kind)).collect();
    assert_eq!(
        places,
        [
            ([115.0, 200.0, 10.0], 0),
            ([88.0, 209.5, 11.0], 2),
            ([120.0, 180.0, 11.0], 0),
            ([100.0, 230.0, 10.0], 0)
        ]
    );
    // Each with the first frame from its time on; the last one is at the end of the route.
    for (e, from) in set_off.iter().zip([0.0, 1.0, 1.0, 3.0]) {
        assert!((from..from + 0.1).contains(&e.t), "{set_off:?}");
    }
    assert_eq!(set_off[1].t, set_off[2].t);
    assert!(tlog.zones[1].log.explosions.is_empty());
    // The game got each of them once, with the cells it knows, while the player could not die.
    let stdout = std::fs::read_to_string(f.out.join("game-stdout.txt")).unwrap();
    let line = stdout.lines().find(|l| l.starts_with("scene_summary ")).unwrap_or("");
    assert!(line.contains(" explosions=4 "), "{line}");
}

/// The files that ship, not ones made up for a test: every sample of the fast
/// flight and every explosion of the plaza goes through the DLL and the judge.
#[test]
#[ignore = "five minutes: flies all of meridian-heavy in the stand-in game"]
fn the_shipped_heavy_track_passes_in_the_stand_in_game() {
    let routes = Path::new(env!("CARGO_MANIFEST_DIR")).join("routes");
    let track = Track::load(&routes.join("meridian-heavy.json")).unwrap();
    let f = Test::new("track-heavy", &["life=600"]).fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let zones = f.report.zones.as_ref().unwrap();
    assert!(zones.iter().all(|z| z.status == Some(Status::Ok)), "{zones:?}");
    let tlog = f.track_log();
    let set_off: Vec<usize> = tlog.zones.iter().map(|z| z.log.explosions.len()).collect();
    assert_eq!(set_off, [0, 76, 0]);
    let stdout = std::fs::read_to_string(f.out.join("game-stdout.txt")).unwrap();
    let line = stdout.lines().find(|l| l.starts_with("scene_summary ")).unwrap_or("");
    assert!(line.contains(" explosions=76 "), "{line}");
}

#[test]
fn a_game_without_the_explosion_command_fails_the_zone() {
    let t = Test::new("track-blast-none", &["noscene=1"]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, BLAST_TRACK);
    let f = t.fly_track(&track);
    let zones = f.report.zones.as_ref().unwrap();
    assert_eq!(zones[0].status, Some(Status::Failed), "{:?}", zones[0].reason);
    let why = zones[0].reason.as_deref().unwrap_or("");
    assert!(why.contains("a scene control command was not found"), "{why}");
    assert!(f.track_log().zones[0].log.explosions.is_empty());
}

#[test]
fn a_scouting_track_logs_ground_and_water() {
    let scout_track = r#"{
        "schema": 1,
        "name": "scout-test",
        "origin": "made up for scouting test",
        "zones": [
            {"name": "alpha", "route": "alpha.json", "scene": {"probe_ground": true}},
            {"name": "beta", "route": "beta.json", "scene": {"probe_ground": true}}
        ]
    }"#;
    let t = Test::new("track-scout", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, scout_track);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let tlog = f.track_log();
    for (zone, found) in tlog.zones.iter().zip([(Some(5.0), None), (None, Some(0.5))]) {
        let probes = &zone.log.probes;
        // 10 a second for 3 s, less the frames that do not fit.
        assert!((20..=31).contains(&probes.len()), "{probes:?}");
        assert!(probes.iter().all(|p| (p.ground, p.water) == found), "{probes:?}");
    }
}

#[test]
fn a_mapping_track_logs_heights_and_roads_once_per_cell() {
    let map_track = r#"{
        "schema": 1,
        "name": "map-test",
        "origin": "made up for mapping test",
        "zones": [{"name": "alpha", "route": "alpha.json", "scene": {"map_ground": true}}]
    }"#;
    let t = Test::new("track-map", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, map_track);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let map = &f.track_log().zones[0].log.map;
    let cells: std::collections::HashSet<_> = map.iter().map(|c| c.cell).collect();
    assert!(map.len() > 5000 && cells.len() == map.len(), "{} cells", map.len());
    for c in map {
        let x = c.cell[0] as f32 * MAP_CELL_M;
        let is = if x < 0.0 {
            (None, Some(0.5), None)
        } else {
            (Some(5.0), None, Some((90.0..=110.0).contains(&x)))
        };
        assert_eq!((c.ground, c.water, c.road), is, "{c:?}");
    }
}

#[test]
fn scene_controls_are_given_back_after_a_stop() {
    let scene_track = r#"{
        "schema": 1,
        "name": "scene-stop",
        "origin": "made up for scene stop test",
        "zones": [
            {
                "name": "alpha",
                "route": "alpha.json",
                "scene": {
                    "invincible": true,
                    "no_wanted": true,
                    "traffic": 0.25
                }
            }
        ]
    }"#;
    let t = Test::new("track-scene-stop", &[]);
    let track = write_track(&t.out, ZONE1_ROUTE, ZONE2_ROUTE, scene_track);
    let f = std::thread::scope(|s| {
        s.spawn(|| {
            let from = Instant::now();
            let in_route = || {
                let text = std::fs::read_to_string(t.out.join("camera.log")).unwrap_or_default();
                text.contains("\nP 4 ")
            };
            while !in_route() && from.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(50));
            }
            t.stop.store(true, SeqCst);
        });
        t.fly_track(&track)
    });
    f.ends(3, Status::Stopped, "stopped by the caller");
    f.track_all_given_back();
}

#[test]
fn unsupported_scene_controls_are_refused_before_the_game_starts() {
    let out = Test::new("track-unsupported-scene", &[]).out;
    let dir = out.parent().unwrap().join(format!(
        "unsupported-scene-{}",
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("alpha.json"), ZONE1_ROUTE).unwrap();
    let tp = dir.join("riot.json");
    std::fs::write(
        &tp,
        r#"{
            "schema": 1,
            "name": "riot-test",
            "origin": "test",
            "zones": [
                {
                    "name": "alpha",
                    "route": "alpha.json",
                    "scene": {
                        "invincible": true,
                        "no_wanted": true,
                        "traffic": 1.0,
                        "riot": true,
                        "gang_war": true,
                        "enemies": [
                            {"t": 1.0, "model": "0xf409f72cee49ede6", "east_m": -5.0, "north_m": 2.0}
                        ]
                    }
                }
            ]
        }"#,
    )
    .unwrap();
    let line = "fly --build none.exe --game none.exe --console series-s --prefix VICTORY_ \
                --cache none --data none --track";
    let done = std::process::Command::new(env!("CARGO_BIN_EXE_meridian-runner"))
        .args(line.split_whitespace())
        .args([tp.to_str().unwrap(), "--out", out.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(done.status.code(), Some(2));
    let result: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(out.join("result.json")).unwrap()).unwrap();
    assert_eq!(result["status"], "failed");
    let reason = result["reason"].as_str().unwrap();
    assert!(
        reason.contains("riot") && reason.contains("gang_war") && reason.contains("enemies"),
        "{reason}"
    );
    assert!(result["game_exit_code"].is_null());
}
