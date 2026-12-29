// SPDX-License-Identifier: GPL-3.0-only
//! People and vehicles of a zone, changes of the weather and dense traffic,
//! against the stand-in game: it ends with 8 if anybody is left behind.

use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use runner_camera::flight::Phase;
use runner_camera::log::{ActorEvent, event};
use runner_camera::shared::does;
use runner_camera::starter::result::Status;
use runner_camera::title;
use runner_camera::track::Track;

use crate::bench::{Flown, Test};
use crate::tracks::{ZONE2_ROUTE, write_track};

const STREET: &str = r#"{
    "schema": 1, "name": "street", "origin": "made up for actor test",
    "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": 50.0,
    "samples": [
        {"t": 0.0, "x": 100.0, "y": 200.0, "z": 7.0, "yaw": 0.0, "pitch": 0.0},
        {"t": 4.0, "x": 106.0, "y": 200.0, "z": 7.0, "yaw": 20.0, "pitch": 0.0}
    ]}"#;

/// One of each kind, and one more person for whom the title takes the outfit
/// that is already there. All stand on the stand-in's ground at 5 m.
const EVERYBODY: &str = r#"
    {"t": 0.0, "does": "stand", "model": "0x1001", "east_m": 3.0, "north_m": 8.0},
    {"t": 0.0, "does": "wander", "model": "0x1001", "east_m": -3.0, "north_m": 8.0},
    {"t": 0.0, "does": "dance", "model": "0x1002", "east_m": 0.0, "north_m": 6.0},
    {"t": 0.5, "does": "gang_a", "model": "0x1003", "east_m": -9.0, "north_m": 20.0},
    {"t": 0.5, "does": "gang_b", "model": "0x1004", "east_m": 9.0, "north_m": 20.0},
    {"t": 0.5, "does": "park", "model": "0x2001", "east_m": 6.0, "north_m": 12.0,
     "heading_deg": 90.0},
    {"t": 0.5, "does": "drive", "model": "0x2002", "driver": "0x1005", "speed_mps": 12.0,
     "east_m": -6.0, "north_m": -30.0},
    {"t": 1.0, "does": "crash", "model": "0x2003", "east_m": -60.0, "north_m": 90.0, "up_m": 40.0,
     "to": {"east_m": 10.0, "north_m": 20.0}, "for_s": 1.5},
    {"t": 2.6, "does": "wander", "model": "0x1002", "east_m": 4.0, "north_m": 9.0}"#;

/// A track with one zone on `STREET`, and these actors in its scene.
fn street(t: &Test, actors: &str) -> Track {
    let json = format!(
        r#"{{
            "schema": 1, "name": "actor-test", "origin": "made up for actor test",
            "zones": [{{
                "name": "street", "route": "alpha.json",
                "place": {{"x": 100.0, "y": 200.0, "z": 5.0}},
                "scene": {{
                    "invincible": true,
                    "traffic": {{"vehicles": 2.5, "people": 3.0}},
                    "weather_changes": [
                        {{"t": 1.0, "weather": "RAIN"}}, {{"t": 2.5, "weather": "CLEAR"}}
                    ],
                    "actors": [{actors}]
                }}
            }}]
        }}"#
    );
    write_track(&t.out, STREET, ZONE2_ROUTE, &json)
}

/// The lines of the stand-in that begin with `kind`.
fn told(f: &Flown, kind: &str) -> Vec<String> {
    let all = std::fs::read_to_string(f.out.join("game-stdout.txt")).unwrap();
    all.lines().filter_map(|l| l.strip_prefix(kind)).map(String::from).collect()
}

fn summary(f: &Flown) -> String {
    told(f, "scene_summary ").pop().unwrap_or_default()
}

/// What the first zone's log says about one actor and one thing.
fn events(f: &Flown, actor: usize, what: u32) -> Vec<ActorEvent> {
    let is = |e: &&ActorEvent| (e.actor as usize, e.what) == (actor, what);
    f.track_log().zones[0].log.actors.iter().filter(is).copied().collect()
}

#[test]
fn a_plane_that_the_game_holds_still_comes_down_all_the_same() {
    let t = Test::new("held", &[]);
    let plane = r#"
    {"t": 1.0, "does": "crash", "model": "0x2002", "east_m": -150.0, "north_m": 60.0, "up_m": 90.0,
     "to": {"east_m": 10.0, "north_m": 20.0}, "for_s": 1.5}"#;
    let f = t.fly_track(&street(&t, plane));
    f.ends(0, Status::Ok, "");
    let ends = events(&f, 0, event::EXPLODED);
    let [end] = ends.as_slice() else { panic!("{ends:?}") };
    let off = end.pos.iter().zip([110.0f32, 220.0, 5.0]).map(|(v, to)| (v - to).abs());
    assert!((2.5..2.8).contains(&end.t) && off.fold(0.0, f32::max) < 6.0, "{end:?}");
}

#[test]
fn everybody_of_a_scene_comes_acts_and_goes() {
    let t = Test::new("actors", &[]);
    let track = street(&t, EVERYBODY);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();

    // Everybody is there once and begins in time.
    let asked = track.zones[0].actors();
    assert_eq!(asked.len(), 9);
    for (i, a) in asked.iter().enumerate() {
        let (made, acts) = (events(&f, i, event::MADE), events(&f, i, event::ACTS));
        assert_eq!((made.len(), acts.len()), (1, 1), "actor {i}");
        assert!(made[0].t <= a.t + 0.1, "{made:?}");
        assert!((a.t..a.t + 0.3).contains(&acts[0].t), "{acts:?}");
        let armed = matches!(a.does, does::GANG_A | does::GANG_B);
        assert_eq!(events(&f, i, event::ARMED).len(), usize::from(armed), "actor {i}");
        let dances = a.does == does::DANCE;
        assert_eq!(events(&f, i, event::AT_SPOT).len(), usize::from(dances), "actor {i}");
        assert!(events(&f, i, event::GONE).is_empty(), "actor {i}");
    }
    // The crash ends in time and in place, for the game too.
    let ends = events(&f, 7, event::EXPLODED);
    let [end] = ends.as_slice() else { panic!("{ends:?}") };
    let near = |p: &[f32]| p.iter().zip([110.0f32, 220.0, 5.0]).all(|(v, to)| (v - to).abs() < 4.0);
    assert!((2.5..3.0).contains(&end.t) && near(&end.pos), "{end:?}");
    let wrecks = told(&f, "wreck ");
    let at: Vec<f32> = wrecks[0].split(' ').map(|v| v.parse().unwrap()).collect();
    assert!(wrecks.len() == 1 && near(&at), "{wrecks:?}");

    // Both changes of the weather, by the title's own names for them.
    let log = &f.track_log().zones[0].log;
    let (rain, clear) = (title::hash("RAIN"), title::hash("CLEAR"));
    let changes: Vec<_> = log.weather_changes.iter().map(|c| (c.asked, c.meant)).collect();
    assert_eq!(changes, [(rain, rain), (clear, 0x1234_5678)]);
    for (c, from) in log.weather_changes.iter().zip([1.0, 2.5]) {
        assert!((from..from + 0.1).contains(&c.t), "{c:?}");
    }
    let (start, end) = (log.start_of(Phase::Route).unwrap(), log.start_of(Phase::Done).unwrap());
    let on_route: Vec<u32> =
        log.skies.iter().filter(|s| (start..=end).contains(&s.at)).map(|s| s.to).collect();
    assert!(on_route.contains(&rain) && on_route.last() == Some(&0x1234_5678), "{on_route:?}");
    assert!(!f.notes.contains("weather not held"), "{}", f.notes);

    // Six people and a driver; the car of the crash is one of the three.
    let line = summary(&f);
    let wanted = " people=7 vehicles=3 armed=2 fights=2 dances=1 drives=1 wrecks=1 \
                  top_traffic=2.5 top_people=3";
    assert!(line.ends_with(wanted), "{line}");
}

/// Also a vehicle's model for a person is none.
#[test]
fn an_unknown_model_fails_the_zone_and_leaves_nobody() {
    std::thread::scope(|s| {
        for (name, model) in [("actors-unknown", "0xdead"), ("actors-kind", "0x2001")] {
            s.spawn(move || {
                let t = Test::new(name, &[]);
                let bad = format!(
                    r#",{{"t": 3.0, "does": "stand", "model": "{model}",
                        "east_m": 1.0, "north_m": 1.0}}"#
                );
                let f = t.fly_track(&street(&t, &format!("{EVERYBODY}{bad}")));
                f.ends(1, Status::Failed, "no such person or vehicle model");
                f.track_all_given_back();
                assert!(f.track_log().zones[0].log.actors.is_empty());
                assert!(summary(&f).contains(" people=0 vehicles=0 "), "{}", summary(&f));
            });
        }
    });
}

#[test]
fn a_game_without_the_commands_for_actors_fails_the_zone() {
    let t = Test::new("actors-none", &["noscene=1"]);
    // Without `traffic`: its commands are missing first.
    let json = r#"{
        "schema": 1, "name": "actor-test", "origin": "made up for actor test",
        "zones": [{
            "name": "street", "route": "alpha.json",
            "place": {"x": 100.0, "y": 200.0, "z": 5.0},
            "scene": {"actors": [
                {"t": 0.0, "does": "stand", "model": "0x1001", "east_m": 3.0, "north_m": 8.0}
            ]}
        }]
    }"#;
    let f = t.fly_track(&write_track(&t.out, STREET, ZONE2_ROUTE, json));
    f.ends(1, Status::Failed, "a scene control command was not found");
    f.track_all_given_back();
    assert!(f.track_log().zones[0].log.actors.is_empty());
    assert!(summary(&f).contains(" people=0 vehicles=0 "), "{}", summary(&f));
}

/// The gangs still hate each other, the crash is in the air, and the title may
/// have a vehicle without physics.
#[test]
fn a_stop_on_the_route_takes_everybody_away() {
    let t = Test::new("actors-stop", &[]);
    let track = street(&t, EVERYBODY);
    let f = std::thread::scope(|s| {
        s.spawn(|| {
            let from = Instant::now();
            // Until the crash of actor 7 is on its way.
            let on_its_way = || {
                let text = std::fs::read_to_string(t.out.join("camera.log")).unwrap_or_default();
                text.contains("\nP 4 ") && text.contains("\nA 7 0 ")
            };
            while !on_its_way() && from.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(20));
            }
            t.stop.store(true, SeqCst);
        });
        t.fly_track(&track)
    });
    f.ends(3, Status::Stopped, "stopped by the caller");
    f.track_all_given_back();
    assert!(summary(&f).contains(" vehicles=3 "), "{}", summary(&f));
}

/// The title may clear a person away. Its handle leads nowhere from then on.
#[test]
fn a_person_that_the_game_takes_away_is_noted_and_left_alone() {
    let t = Test::new("actors-vanish", &["vanish=1"]);
    let f = t.fly_track(&street(&t, EVERYBODY));
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let gone = events(&f, 1, event::GONE);
    assert!(gone.len() == 1 && (0.3..1.5).contains(&gone[0].t), "{gone:?}");
}

/// The files that ship, not ones made up for a test.
#[test]
#[ignore = "eight minutes: flies all of meridian-kit in the stand-in game"]
fn the_shipped_kit_track_passes_in_the_stand_in_game() {
    let routes = Path::new(env!("CARGO_MANIFEST_DIR")).join("routes");
    let track = Track::load(&routes.join("meridian-kit.json")).unwrap();
    let all: Vec<_> = track.zones.iter().flat_map(|z| z.actors()).collect();
    let count = |is: fn(u32) -> bool| all.iter().filter(|a| is(a.does)).count();
    let vehicles: Vec<String> =
        all.iter().filter(|a| !does::is_person(a.does)).map(|a| format!("{:x}", a.model)).collect();
    let option: &str = Box::leak(format!("vehicles={}", vehicles.join(",")).into_boxed_str());
    let t = Test::new("track-kit", &["life=900", "skies=all", "ground=near", option]);
    let f = t.fly_track(&track);
    f.ends(0, Status::Ok, "");
    f.track_all_given_back();
    let zones = f.report.zones.as_ref().unwrap();
    assert!(zones.iter().all(|z| z.status == Some(Status::Ok)), "{zones:?}");
    let line = summary(&f);
    let people = count(does::is_person) + count(|d| d == does::DRIVE);
    assert!(line.contains(&format!(" people={people} vehicles={} ", vehicles.len())), "{line}");
    assert!(line.contains(&format!(" wrecks={} ", count(|d| d == does::CRASH))), "{line}");
}
