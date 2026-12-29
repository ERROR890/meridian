// SPDX-License-Identifier: GPL-3.0-only
//! The track file of CONTRACT.md: an ordered list of zones flown in one start
//! of the game, each naming a route file beside it and optional player place,
//! settle time and scene controls.

use std::collections::HashSet;
use std::path::{Component, Path};

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::Digest as _;

use crate::route::{MAX_PLACE_M, Route, hash_of};
use crate::shared::{ActorParam, ExplosionParam, WeatherChangeParam, does};

pub const MAX_ZONES: usize = 64;
pub const MAX_SETTLE_S: f64 = 300.0;
pub const MAX_ENEMIES: usize = 256;
const MAX_ENEMY_OFFSET_M: f64 = 1000.0;
pub const MAX_EXPLOSIONS: usize = 256;
/// The title's table of explosions has no more entries than this.
pub const MAX_EXPLOSION_KIND: u32 = 255;
pub const MAX_WEATHER_CHANGES: usize = 32;
/// People and vehicles of one zone.
pub const MAX_ACTORS: usize = 128;
/// So many times the title's own number of vehicles or people can be asked for.
pub const MAX_DENSITY: f64 = 3.0;
const MAX_ACTOR_OFFSET_M: f64 = 2000.0;
pub const MAX_ACTOR_SPEED: f64 = 60.0;
/// How long a `crash` can be on its way.
pub const CRASH_S: std::ops::RangeInclusive<f64> = 0.5..=60.0;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl Place {
    pub fn array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    fn is_sound(self) -> bool {
        self.array().iter().all(|v| v.is_finite() && v.abs() < MAX_PLACE_M)
    }
}

/// How many vehicles and pedestrians are kept for a zone, against the title's
/// own number of them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Traffic {
    #[default]
    Natural,
    Factor {
        vehicles: f64,
        people: f64,
    },
}

impl<'de> Deserialize<'de> for Traffic {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Both {
            vehicles: f64,
            people: f64,
        }
        #[derive(Deserialize)]
        #[serde(untagged, expecting = "traffic is \"natural\", a number, or vehicles and people")]
        enum Raw {
            Word(String),
            Number(f64),
            Both(Both),
        }
        let (vehicles, people) = match Raw::deserialize(d)? {
            Raw::Word(w) if w == "natural" => return Ok(Traffic::Natural),
            Raw::Word(w) => {
                return Err(serde::de::Error::custom(format!("traffic {w:?} is not \"natural\"")));
            }
            Raw::Number(f) => (f, f),
            Raw::Both(b) => (b.vehicles, b.people),
        };
        match [vehicles, people].iter().find(|f| !(0.0..=MAX_DENSITY).contains(*f)) {
            None => Ok(Traffic::Factor { vehicles, people }),
            Some(f) => Err(serde::de::Error::custom(format!(
                "traffic factor {f} is not in 0..={MAX_DENSITY}"
            ))),
        }
    }
}

impl Serialize for Traffic {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match *self {
            Traffic::Natural => s.serialize_str("natural"),
            Traffic::Factor { vehicles, people } if vehicles == people => s.serialize_f64(people),
            Traffic::Factor { vehicles, people } => {
                use serde::ser::SerializeStruct;
                let mut both = s.serialize_struct("Traffic", 2)?;
                both.serialize_field("vehicles", &vehicles)?;
                both.serialize_field("people", &people)?;
                both.end()
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Enemy {
    pub t: f64,
    pub model: String,
    pub model_hash: u64,
    pub east_m: f64,
    pub north_m: f64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnemyFile {
    t: f64,
    model: String,
    east_m: f64,
    north_m: f64,
}

/// An explosion at a place given from the zone's `place`, when the route
/// reaches `t`.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Explosion {
    pub t: f64,
    pub east_m: f64,
    pub north_m: f64,
    #[serde(default)]
    pub up_m: f64,
    #[serde(default)]
    pub kind: u32,
}

/// From second `t` of the route on, `weather` is held.
#[derive(Clone, Debug, PartialEq)]
pub struct WeatherChange {
    pub t: f64,
    pub weather: String,
    pub weather_hash: u32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WeatherChangeFile {
    t: f64,
    weather: String,
}

/// Metres from the zone's `place`.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Offset {
    pub east_m: f64,
    pub north_m: f64,
    #[serde(default)]
    pub up_m: f64,
}

/// A person or a vehicle that the zone puts into the world.
#[derive(Clone, Debug, PartialEq)]
pub struct Actor {
    pub t: f64,
    /// One of [`does`].
    pub does: u32,
    pub model: u64,
    pub at: Offset,
    pub heading_deg: f64,
    pub driver: Option<u64>,
    pub speed_mps: Option<f64>,
    pub to: Option<Offset>,
    pub for_s: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ActorFile {
    t: f64,
    does: String,
    model: String,
    east_m: f64,
    north_m: f64,
    #[serde(default)]
    up_m: f64,
    #[serde(default)]
    heading_deg: f64,
    driver: Option<String>,
    speed_mps: Option<f64>,
    to: Option<Offset>,
    for_s: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub invincible: bool,
    pub no_wanted: bool,
    pub traffic: Traffic,
    /// Scouting: the DLL logs the height of ground and water along the route.
    pub probe_ground: bool,
    /// The same, and heights and roads on a grid around the camera.
    pub map_ground: bool,
    pub riot: bool,
    pub gang_war: bool,
    pub enemies: Vec<Enemy>,
    /// In the order of their times.
    pub explosions: Vec<Explosion>,
    pub weather_changes: Vec<WeatherChange>,
    /// In the order of their times.
    pub actors: Vec<Actor>,
}

impl Scene {
    /// Checks whether every requested control is supported. Returns a reason
    /// naming the unsupported control(s) if not.
    pub fn check_supported(&self) -> Result<(), String> {
        let mut unsupported = Vec::new();
        if self.riot {
            unsupported.push("riot");
        }
        if self.gang_war {
            unsupported.push("gang_war");
        }
        if !self.enemies.is_empty() {
            unsupported.push("enemies");
        }
        if unsupported.is_empty() {
            Ok(())
        } else {
            Err(format!("unsupported scene control(s): {}", unsupported.join(", ")))
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct SceneFile {
    #[serde(default)]
    invincible: bool,
    #[serde(default)]
    no_wanted: bool,
    #[serde(default)]
    traffic: Traffic,
    #[serde(default)]
    probe_ground: bool,
    #[serde(default)]
    map_ground: bool,
    #[serde(default)]
    riot: bool,
    #[serde(default)]
    gang_war: bool,
    #[serde(default)]
    enemies: Vec<EnemyFile>,
    #[serde(default)]
    explosions: Vec<Explosion>,
    #[serde(default)]
    weather_changes: Vec<WeatherChangeFile>,
    #[serde(default)]
    actors: Vec<ActorFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ZoneFile {
    name: Option<String>,
    route: String,
    place: Option<Place>,
    settle_s: Option<f64>,
    #[serde(default)]
    scene: SceneFile,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TrackFile {
    schema: u32,
    name: String,
    origin: String,
    zones: Vec<ZoneFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Zone {
    pub name: String,
    pub route_file: String,
    pub route_sha256: String,
    pub route: Route,
    pub place: Option<Place>,
    pub settle_s: Option<f64>,
    pub scene: Scene,
}

impl Zone {
    /// The zone's explosions where they are in the world. The starter hands
    /// these to the DLL, and the judge looks for the same ones in the log.
    pub fn explosions(&self) -> Vec<ExplosionParam> {
        let Some(at) = self.place else { return vec![] };
        let world = |e: &Explosion| ExplosionParam {
            t: e.t,
            pos: [at.x + e.east_m, at.y + e.north_m, at.z + e.up_m].map(|v| v as f32),
            kind: e.kind,
        };
        self.scene.explosions.iter().map(world).collect()
    }

    /// The zone's people and vehicles, the same way.
    pub fn actors(&self) -> Vec<ActorParam> {
        let Some(at) = self.place else { return vec![] };
        let world =
            |o: Offset| [at.x + o.east_m, at.y + o.north_m, at.z + o.up_m].map(|v| v as f32);
        let param = |a: &Actor| ActorParam {
            t: a.t,
            for_s: a.for_s.unwrap_or(0.0),
            model: a.model,
            driver: a.driver.unwrap_or(0),
            pos: world(a.at),
            heading_rad: a.heading_deg.to_radians() as f32,
            to: a.to.map_or([0.0; 3], world),
            speed: a.speed_mps.unwrap_or(0.0) as f32,
            does: a.does,
            unused: 0,
        };
        self.scene.actors.iter().map(param).collect()
    }

    pub fn weather_changes(&self) -> Vec<WeatherChangeParam> {
        let param =
            |c: &WeatherChange| WeatherChangeParam { t: c.t, weather: c.weather_hash, unused: 0 };
        self.scene.weather_changes.iter().map(param).collect()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub name: String,
    pub origin: String,
    /// Changes whenever the track file or any of its route files changes.
    pub sha256: String,
    pub zones: Vec<Zone>,
}

impl Track {
    /// Loads a track file and every route file beside it.
    pub fn load(path: &Path) -> Result<Track, String> {
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let track_sha = sha256_bytes(&bytes);
        let text =
            String::from_utf8(bytes).map_err(|e| format!("{}: not UTF-8: {e}", path.display()))?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
        let f: TrackFile = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if f.schema != 1 {
            return Err(format!("schema {} is not known, only 1", f.schema));
        }
        if f.name.trim().is_empty() || f.origin.trim().is_empty() {
            return Err("name or origin is empty".into());
        }
        if !(1..=MAX_ZONES).contains(&f.zones.len()) {
            return Err(format!("a track has 1 to {MAX_ZONES} zones, not {}", f.zones.len()));
        }
        let dir = path.parent().unwrap_or_else(|| Path::new("."));
        let mut zones = Vec::with_capacity(f.zones.len());
        let mut names = HashSet::new();
        for (i, z) in f.zones.into_iter().enumerate() {
            let z_num = i + 1;
            check_relative_route(&z.route)
                .map_err(|e| format!("zone {z_num}: route {:?}: {e}", z.route))?;
            if let Some(p) = z.place
                && !p.is_sound()
            {
                return Err(format!("zone {z_num}: place has coordinates that can't be used"));
            }
            if let Some(s) = z.settle_s
                && (!s.is_finite() || !(0.0..=MAX_SETTLE_S).contains(&s))
            {
                return Err(format!("zone {z_num}: settle_s {s} is not in 0..={MAX_SETTLE_S}"));
            }
            let route_path = dir.join(&z.route);
            let route_bytes = std::fs::read(&route_path)
                .map_err(|e| format!("zone {z_num}: {}: {e}", route_path.display()))?;
            let route_sha256 = sha256_bytes(&route_bytes);
            let route_text = String::from_utf8(route_bytes)
                .map_err(|e| format!("zone {z_num}: {}: not UTF-8: {e}", route_path.display()))?;
            let route = Route::parse(&route_text)
                .map_err(|e| format!("zone {z_num} ({}): {e}", z.route))?;
            let name = match z.name {
                Some(n) if !n.trim().is_empty() => n,
                Some(_) => return Err(format!("zone {z_num}: name is empty")),
                None => route.name.clone(),
            };
            if !names.insert(name.clone()) {
                return Err(format!("zone {z_num}: duplicate zone name {name:?}"));
            }
            let scene = parse_scene(z.scene, route.path.seconds(), z.place.is_some())
                .map_err(|e| format!("zone {z_num} ({name}): {e}"))?;
            zones.push(Zone {
                name,
                route_file: z.route,
                route_sha256,
                route,
                place: z.place,
                settle_s: z.settle_s,
                scene,
            });
        }
        let sha256 = combined_sha256(&track_sha, &zones);
        Ok(Track { name: f.name, origin: f.origin, sha256, zones })
    }

    /// Checks that every zone's scene controls are supported before starting
    /// the game.
    pub fn check_supported(&self) -> Result<(), String> {
        for (i, z) in self.zones.iter().enumerate() {
            z.scene.check_supported().map_err(|e| format!("zone {} ({}): {e}", i + 1, z.name))?;
        }
        Ok(())
    }
}

fn parse_scene(s: SceneFile, route_s: f64, has_place: bool) -> Result<Scene, String> {
    if s.enemies.len() > MAX_ENEMIES {
        return Err(format!("more than {MAX_ENEMIES} enemies"));
    }
    check_explosions(&s, route_s, has_place)?;
    let weather_changes = parse_weather_changes(s.weather_changes, route_s)?;
    let actors = parse_actors(s.actors, route_s, has_place, s.invincible)?;
    let mut enemies = Vec::with_capacity(s.enemies.len());
    for (i, e) in s.enemies.into_iter().enumerate() {
        if !e.t.is_finite() || !(0.0..=route_s).contains(&e.t) {
            return Err(format!("enemies[{i}] t={} is outside 0..={route_s}", e.t));
        }
        let model_hash = model_hash(&e.model).map_err(|why| format!("enemies[{i}] {why}"))?;
        if !e.east_m.is_finite()
            || !e.north_m.is_finite()
            || e.east_m.abs() > MAX_ENEMY_OFFSET_M
            || e.north_m.abs() > MAX_ENEMY_OFFSET_M
        {
            return Err(format!("enemies[{i}] offset is out of range"));
        }
        enemies.push(Enemy {
            t: e.t,
            model: e.model,
            model_hash,
            east_m: e.east_m,
            north_m: e.north_m,
        });
    }
    Ok(Scene {
        invincible: s.invincible,
        no_wanted: s.no_wanted,
        traffic: s.traffic,
        probe_ground: s.probe_ground,
        map_ground: s.map_ground,
        riot: s.riot,
        gang_war: s.gang_war,
        enemies,
        explosions: s.explosions,
        weather_changes,
        actors,
    })
}

fn model_hash(text: &str) -> Result<u64, String> {
    let hex = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")).unwrap_or(text);
    u64::from_str_radix(hex, 16)
        .ok()
        .filter(|h| *h != 0)
        .ok_or_else(|| format!("model {text:?} is not a 64-bit hex hash"))
}

fn parse_weather_changes(
    all: Vec<WeatherChangeFile>,
    route_s: f64,
) -> Result<Vec<WeatherChange>, String> {
    if all.len() > MAX_WEATHER_CHANGES {
        return Err(format!("more than {MAX_WEATHER_CHANGES} weather changes"));
    }
    let mut before = 0.0;
    let one = |(i, c): (usize, WeatherChangeFile)| {
        if !(c.t > before && c.t < route_s) {
            return Err(format!(
                "weather_changes[{i}] t={} must grow strictly inside (0, {route_s})",
                c.t
            ));
        }
        before = c.t;
        let weather_hash = hash_of(&c.weather).ok_or_else(|| {
            format!("weather_changes[{i}] {:?} is neither a name nor 0x and a hash", c.weather)
        })?;
        Ok(WeatherChange { t: c.t, weather: c.weather, weather_hash })
    };
    all.into_iter().enumerate().map(one).collect()
}

/// Like explosions, actors are placed from the zone's `place`. The player has
/// to be safe from those that shoot or explode.
fn parse_actors(
    all: Vec<ActorFile>,
    route_s: f64,
    has_place: bool,
    invincible: bool,
) -> Result<Vec<Actor>, String> {
    if all.is_empty() {
        return Ok(vec![]);
    }
    if all.len() > MAX_ACTORS {
        return Err(format!("more than {MAX_ACTORS} actors"));
    }
    if !has_place {
        return Err("actors need a place: they are given in metres from it".into());
    }
    let mut before = 0.0;
    let one = |(i, a): (usize, ActorFile)| {
        let actor = parse_actor(a, route_s, invincible).map_err(|e| format!("actors[{i}] {e}"))?;
        if actor.t < before {
            return Err(format!("actors[{i}] t={} is before the one ahead of it", actor.t));
        }
        before = actor.t;
        Ok(actor)
    };
    all.into_iter().enumerate().map(one).collect()
}

fn parse_actor(a: ActorFile, route_s: f64, invincible: bool) -> Result<Actor, String> {
    let does = does::NAMES
        .iter()
        .position(|n| *n == a.does)
        .ok_or_else(|| format!("does {:?} is none of {}", a.does, does::NAMES.join(", ")))?
        as u32;
    if !(0.0..=route_s).contains(&a.t) {
        return Err(format!("t={} is outside 0..={route_s}", a.t));
    }
    let at = Offset { east_m: a.east_m, north_m: a.north_m, up_m: a.up_m };
    let far = |o: &Offset| {
        [o.east_m, o.north_m, o.up_m].iter().any(|v| !v.is_finite() || v.abs() > MAX_ACTOR_OFFSET_M)
    };
    if far(&at) || a.to.as_ref().is_some_and(far) || !(-360.0..=360.0).contains(&a.heading_deg) {
        return Err("offset or heading is out of range".into());
    }
    let (drives, crashes) = (does == does::DRIVE, does == does::CRASH);
    if a.driver.is_some() != drives || a.speed_mps.is_some() != drives {
        return Err("driver and speed_mps belong to \"drive\", and it needs both".into());
    }
    if a.to.is_some() != crashes || a.for_s.is_some() != crashes {
        return Err("to and for_s belong to \"crash\", and it needs both".into());
    }
    if a.speed_mps.is_some_and(|v| !(0.0..=MAX_ACTOR_SPEED).contains(&v)) {
        return Err(format!("speed_mps is not in 0..={MAX_ACTOR_SPEED}"));
    }
    if let Some(s) = a.for_s
        && !(CRASH_S.contains(&s) && a.t + s <= route_s)
    {
        return Err(format!(
            "for_s={s} is not in {}..={}, or ends after the route",
            CRASH_S.start(),
            CRASH_S.end()
        ));
    }
    if !invincible && matches!(does, does::GANG_A | does::GANG_B | does::CRASH) {
        return Err("needs invincible: the player stands near it".into());
    }
    Ok(Actor {
        t: a.t,
        does,
        model: model_hash(&a.model)?,
        at,
        heading_deg: a.heading_deg,
        driver: a.driver.as_deref().map(model_hash).transpose()?,
        speed_mps: a.speed_mps,
        to: a.to,
        for_s: a.for_s,
    })
}

/// Explosions are placed from the zone's `place`, where the player stands. So
/// there has to be one, and the player must not die of them: a dead player
/// ends the zone in a way that no check here sees.
fn check_explosions(s: &SceneFile, route_s: f64, has_place: bool) -> Result<(), String> {
    if s.explosions.is_empty() {
        return Ok(());
    }
    if s.explosions.len() > MAX_EXPLOSIONS {
        return Err(format!("more than {MAX_EXPLOSIONS} explosions"));
    }
    if !has_place {
        return Err("explosions need a place: they are given in metres from it".into());
    }
    if !s.invincible {
        return Err("explosions need invincible: the player stands among them".into());
    }
    let mut before = 0.0;
    for (i, e) in s.explosions.iter().enumerate() {
        if !e.t.is_finite() || !(0.0..=route_s).contains(&e.t) {
            return Err(format!("explosions[{i}] t={} is outside 0..={route_s}", e.t));
        }
        if e.t < before {
            return Err(format!("explosions[{i}] t={} is before the one ahead of it", e.t));
        }
        before = e.t;
        let far = |v: f64| !v.is_finite() || v.abs() > MAX_ENEMY_OFFSET_M;
        if far(e.east_m) || far(e.north_m) || far(e.up_m) {
            return Err(format!("explosions[{i}] offset is out of range"));
        }
        if e.kind > MAX_EXPLOSION_KIND {
            return Err(format!("explosions[{i}] kind {} is over {MAX_EXPLOSION_KIND}", e.kind));
        }
    }
    Ok(())
}

fn check_relative_route(route: &str) -> Result<(), String> {
    if route.trim().is_empty() {
        return Err("path is empty".into());
    }
    let p = Path::new(route);
    if p.is_absolute() {
        return Err("must be a relative path beside the track file".into());
    }
    for c in p.components() {
        if matches!(c, Component::ParentDir | Component::RootDir | Component::Prefix(_)) {
            return Err("must stay beside the track file (no .. or root)".into());
        }
    }
    Ok(())
}

fn sha256_bytes(bytes: &[u8]) -> String {
    let mut h = sha2::Sha256::new();
    h.update(bytes);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn combined_sha256(track_sha: &str, zones: &[Zone]) -> String {
    let mut h = sha2::Sha256::new();
    h.update(b"meridian-track-v1\n");
    h.update(track_sha.as_bytes());
    h.update(b"\n");
    for z in zones {
        h.update(z.route_sha256.as_bytes());
        h.update(b"\n");
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NATURAL: Traffic = Traffic::Factor { vehicles: 1.0, people: 1.0 };

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let now =
            std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let d = std::env::temp_dir().join(format!("meridian-runner-track-{tag}-{now}"));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    const ROUTE_A: &str = r#"{
        "schema": 1, "name": "zone-a", "origin": "test",
        "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": 50.0,
        "samples": [
            {"t": 0.0, "x": 1.0, "y": 2.0, "z": 3.0, "yaw": 0.0, "pitch": 0.0},
            {"t": 5.0, "x": 6.0, "y": 2.0, "z": 3.0, "yaw": 0.0, "pitch": 0.0}
        ]}"#;

    const ROUTE_B: &str = r#"{
        "schema": 1, "name": "zone-b", "origin": "test",
        "time_of_day": "12:00", "weather": "CLEAR", "fov_deg": null,
        "clock_changes": [{"t": 2.5, "time_of_day": "22:00"}],
        "samples": [
            {"t": 0.0, "x": 10.0, "y": 20.0, "z": 5.0, "yaw": 10.0, "pitch": -5.0},
            {"t": 5.0, "x": 15.0, "y": 20.0, "z": 5.0, "yaw": 10.0, "pitch": -5.0}
        ]}"#;

    #[test]
    fn a_track_is_loaded_and_its_hash_changes_with_either_file() {
        let dir = temp_dir("good");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        std::fs::write(dir.join("b.json"), ROUTE_B).unwrap();
        let track_json = r#"{
            "schema": 1,
            "name": "two-zones",
            "origin": "unit test",
            "zones": [
                {"route": "a.json", "place": {"x": 1.0, "y": 2.0, "z": 3.0}, "settle_s": 6.0},
                {"name": "second", "route": "b.json"}
            ]
        }"#;
        let tp = dir.join("track.json");
        std::fs::write(&tp, track_json).unwrap();
        let t1 = Track::load(&tp).unwrap();
        assert_eq!(t1.name, "two-zones");
        assert_eq!(t1.zones.len(), 2);
        assert_eq!(t1.zones[0].name, "zone-a");
        assert_eq!(t1.zones[1].name, "second");
        assert_eq!(t1.zones[0].settle_s, Some(6.0));
        assert_eq!(t1.zones[0].place, Some(Place { x: 1.0, y: 2.0, z: 3.0 }));
        assert_eq!(t1.zones[1].place, None);
        assert!(t1.check_supported().is_ok());

        // Changing a route changes the track SHA-256.
        std::fs::write(dir.join("b.json"), ROUTE_B.replace("22:00", "23:00")).unwrap();
        let t2 = Track::load(&tp).unwrap();
        assert_ne!(t1.sha256, t2.sha256);

        // Changing the track file itself also changes its SHA-256.
        std::fs::write(&tp, track_json.replace("6.0", "7.0")).unwrap();
        let t3 = Track::load(&tp).unwrap();
        assert_ne!(t2.sha256, t3.sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    const PLACE: &str = r#""place":{"x":100.0,"y":-200.0,"z":10.0},"#;

    /// A track with one zone on `a.json` and these explosions.
    fn blasts(place: &str, invincible: &str, explosions: &str) -> &'static str {
        format!(
            r#"{{"schema":1,"name":"x","origin":"o","zones":[{{"route":"a.json",{place}
            "scene":{{"invincible":{invincible},"explosions":[{explosions}]}}}}]}}"#
        )
        .leak()
    }

    #[test]
    fn explosions_are_placed_from_the_zones_place() {
        let dir = temp_dir("blast");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        let tp = dir.join("t.json");
        let two = r#"{"t":0.0,"east_m":12.5,"north_m":-3.0},
            {"t":5.0,"east_m":-20.0,"north_m":8.0,"up_m":1.5,"kind":4}"#;
        std::fs::write(&tp, blasts(PLACE, "true", two)).unwrap();
        let track = Track::load(&tp).unwrap();
        assert!(track.check_supported().is_ok());
        let at = |t, pos, kind| ExplosionParam { t, pos, kind };
        assert_eq!(
            track.zones[0].explosions(),
            [at(0.0, [112.5, -203.0, 10.0], 0), at(5.0, [80.0, -192.0, 11.5], 4)]
        );
        // The explosions are in the track file, and so in the hash of the track.
        std::fs::write(&tp, blasts(PLACE, "true", &two.replace("12.5", "13.5"))).unwrap();
        assert_ne!(Track::load(&tp).unwrap().sha256, track.sha256);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track with one zone of 5 s and this scene.
    fn scene(place: &str, scene: &str) -> String {
        format!(
            r#"{{"schema":1,"name":"x","origin":"o","zones":[{{"route":"a.json",{place}"scene":{{{scene}}}}}]}}"#
        )
    }

    const CAST: &str = r#""invincible":true,"traffic":{"vehicles":2.5,"people":3.0},
        "weather_changes":[{"t":1.0,"weather":"RAIN"},{"t":2.5,"weather":"0x0000004d"}],
        "actors":[
            {"t":0.0,"does":"dance","model":"0x9a","east_m":1.0,"north_m":2.0},
            {"t":0.0,"does":"drive","model":"2b","driver":"9a","speed_mps":20.0,
             "east_m":-4.0,"north_m":0.0,"up_m":0.5,"heading_deg":180.0},
            {"t":1.5,"does":"crash","model":"2c","east_m":0.0,"north_m":300.0,"up_m":120.0,
             "to":{"east_m":0.0,"north_m":30.0},"for_s":3.0}]"#;

    #[test]
    fn people_vehicles_and_weather_come_out_as_the_dll_takes_them() {
        let dir = temp_dir("cast");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        let tp = dir.join("t.json");
        std::fs::write(&tp, scene(PLACE, CAST)).unwrap();
        let track = Track::load(&tp).unwrap();
        assert!(track.check_supported().is_ok());
        let zone = &track.zones[0];
        assert_eq!(zone.scene.traffic, Traffic::Factor { vehicles: 2.5, people: 3.0 });
        let weather = |t, weather| WeatherChangeParam { t, weather, unused: 0 };
        let rain = crate::title::hash("RAIN");
        assert_eq!(zone.weather_changes(), [weather(1.0, rain), weather(2.5, 77)]);
        let dancer = ActorParam {
            t: 0.0,
            for_s: 0.0,
            model: 0x9a,
            driver: 0,
            pos: [101.0, -198.0, 10.0],
            heading_rad: 0.0,
            to: [0.0; 3],
            speed: 0.0,
            does: does::DANCE,
            unused: 0,
        };
        let car = ActorParam {
            model: 0x2b,
            driver: 0x9a,
            pos: [96.0, -200.0, 10.5],
            heading_rad: std::f32::consts::PI,
            speed: 20.0,
            does: does::DRIVE,
            ..dancer
        };
        let plane = ActorParam {
            t: 1.5,
            for_s: 3.0,
            model: 0x2c,
            pos: [100.0, 100.0, 130.0],
            to: [100.0, -170.0, 10.0],
            does: does::CRASH,
            ..dancer
        };
        assert_eq!(zone.actors(), [dancer, car, plane]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_casts_are_refused() {
        let dir = temp_dir("badcast");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        let tp = dir.join("t.json");
        for (from, to, why) in [
            ("\"people\":3.0", "\"people\":3.1", "not in 0..=3"),
            ("\"people\":3.0", "\"people\":3.0,\"dogs\":1", "traffic"),
            ("\"t\":1.0,\"weather\"", "\"t\":2.5,\"weather\"", "weather_changes[1] t=2.5"),
            ("\"t\":1.0,\"weather\"", "\"t\":0.0,\"weather\"", "weather_changes[0] t=0"),
            ("RAIN", "a b", "neither a name"),
            ("dance", "dances", "is none of stand, wander"),
            ("0x9a", "0", "not a 64-bit hex hash"),
            ("\"driver\":\"9a\",", "", "belong to \"drive\""),
            ("\"speed_mps\":20.0", "\"speed_mps\":61.0", "speed_mps"),
            (",\"for_s\":3.0", "", "belong to \"crash\""),
            ("\"for_s\":3.0", "\"for_s\":4.0", "ends after the route"),
            ("\"t\":1.5", "\"t\":5.5", "outside 0..=5"),
            ("\"t\":0.0,\"does\":\"dance\"", "\"t\":0.1,\"does\":\"dance\"", "is before"),
            ("\"north_m\":300.0", "\"north_m\":2300.0", "out of range"),
            ("\"invincible\":true", "\"invincible\":false", "needs invincible"),
        ] {
            assert!(CAST.contains(from), "{from}");
            std::fs::write(&tp, scene(PLACE, &CAST.replacen(from, to, 1))).unwrap();
            let e = Track::load(&tp).unwrap_err();
            assert!(e.contains(why), "{to}: {e}");
        }
        std::fs::write(&tp, scene("", CAST)).unwrap();
        assert!(Track::load(&tp).unwrap_err().contains("actors need a place"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bad_tracks_are_refused() {
        let dir = temp_dir("bad");
        std::fs::write(dir.join("a.json"), ROUTE_A).unwrap();
        for (json, why) in [
            (r#"{"schema":2,"name":"x","origin":"o","zones":[{"route":"a.json"}]}"#, "schema 2"),
            (r#"{"schema":1,"name":" ","origin":"o","zones":[{"route":"a.json"}]}"#, "empty"),
            (r#"{"schema":1,"name":"x","origin":"o","zones":[]}"#, "1 to 64"),
            (r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"../a.json"}]}"#, "no .."),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"missing.json"}]}"#,
                "zone 1",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json"},{"route":"a.json"}]}"#,
                "duplicate",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","settle_s":-1.0}]}"#,
                "settle_s",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","place":{"x":1e9,"y":0,"z":0}}]}"#,
                "place",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","scene":{"traffic":3.5}}]}"#,
                "traffic",
            ),
            (
                r#"{"schema":1,"name":"x","origin":"o","zones":[{"route":"a.json","scene":{"traffic":"heavy"}}]}"#,
                "natural",
            ),
            (blasts("", "true", r#"{"t":1.0,"east_m":20.0,"north_m":0.0}"#), "need a place"),
            (blasts(PLACE, "false", r#"{"t":1.0,"east_m":20.0,"north_m":0.0}"#), "need invincible"),
            // The route is 5 s long.
            (blasts(PLACE, "true", r#"{"t":5.5,"east_m":20.0,"north_m":0.0}"#), "outside 0..=5"),
            (blasts(PLACE, "true", r#"{"t":-1.0,"east_m":20.0,"north_m":0.0}"#), "outside 0..=5"),
            (
                blasts(
                    PLACE,
                    "true",
                    r#"{"t":2.0,"east_m":20.0,"north_m":0.0},{"t":1.0,"east_m":20.0,"north_m":0.0}"#,
                ),
                "explosions[1] t=1 is before",
            ),
            (blasts(PLACE, "true", r#"{"t":1.0,"east_m":2000.0,"north_m":0.0}"#), "out of range"),
            (
                blasts(PLACE, "true", r#"{"t":1.0,"east_m":20.0,"north_m":0.0,"kind":300}"#),
                "kind 300",
            ),
            (
                blasts(PLACE, "true", r#"{"t":1.0,"east_m":20.0,"north_m":0.0,"size":2.0}"#),
                "unknown field",
            ),
        ] {
            let tp = dir.join("t.json");
            std::fs::write(&tp, json).unwrap();
            let e = Track::load(&tp).unwrap_err();
            assert!(e.contains(why), "{json}: {e}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shipped_meridian_tracks_load_and_check_cleanly() {
        let routes = Path::new(env!("CARGO_MANIFEST_DIR")).join("routes");
        let city = Track::load(&routes.join("meridian-city.json")).unwrap();
        assert_eq!(city.name, "meridian-city");
        let names: Vec<&str> = city.zones.iter().map(|z| z.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "waterfront-towers",
                "beach-boulevard",
                "stadium-blocks",
                "canal-district",
                "high-rise-street",
                "river-motorway"
            ]
        );
        assert!(city.zones.iter().all(|z| z.place.is_some() && z.settle_s == Some(6.0)));
        let light = |z: &Zone| {
            let l = &z.route.light;
            format!("{} {} {}", l.time_of_day, l.weather, z.route.clock_changes.len())
        };
        let lights: Vec<String> = city.zones.iter().map(light).collect();
        assert_eq!(
            lights,
            [
                "12:00 CLEAR 1",
                "22:00 RAIN 0",
                "12:00 RAIN 0",
                "22:00 CLEAR 1",
                "12:00 CLEAR 0",
                "12:00 CLEAR 1"
            ]
        );
        assert!(city.check_supported().is_ok());

        let heavy = Track::load(&routes.join("meridian-heavy.json")).unwrap();
        let names: Vec<&str> = heavy.zones.iter().map(|z| z.name.as_str()).collect();
        assert_eq!(heavy.name, "meridian-heavy");
        assert_eq!(names, ["sky-run", "blast-plaza", "river-motorway"]);
        assert!(heavy.zones.iter().all(|z| z.place.is_some() && z.settle_s == Some(6.0)));
        assert!(heavy.check_supported().is_ok());
        let seconds: Vec<f64> = heavy.zones.iter().map(|z| z.route.path.seconds()).collect();
        assert_eq!(seconds[..2], [150.0, 60.0]);
        // The fast flight stays high, and far from the place where a fast flight once hung a GPU.
        let sky = heavy.zones[0].route.path.samples();
        assert!(sky.iter().all(|s| (250.0..=310.0).contains(&s.z)));
        assert!(sky.iter().all(|s| (s.x + 4600.0).hypot(s.y + 2850.0) > 1500.0));
        // The plaza has the explosions, and a player who lives through them.
        let plaza = &heavy.zones[1];
        assert!(plaza.scene.invincible && plaza.scene.no_wanted);
        assert_eq!(plaza.scene.traffic, NATURAL);
        let blasts = plaza.explosions();
        assert_eq!((blasts.len(), blasts[0].t, blasts[75].t), (76, 4.0, 56.5));
        let (at, far) = (plaza.place.unwrap(), |v: f32, o: f64| (f64::from(v) - o).abs());
        assert!(blasts.iter().all(|e| far(e.pos[0], at.x).hypot(far(e.pos[1], at.y)) >= 12.0));
        // The third zone is the one of the city track, file and place.
        let (third, sixth) = (&heavy.zones[2], &city.zones[5]);
        assert_eq!((&third.route_sha256, third.place), (&sixth.route_sha256, sixth.place));
        assert!(third.scene == Scene::default());

        let kit = Track::load(&routes.join("meridian-kit.json")).unwrap();
        assert!(kit.check_supported().is_ok());
        let seconds: Vec<f64> = kit.zones.iter().map(|z| z.route.path.seconds()).collect();
        assert_eq!(seconds, [30.0, 30.0, 60.0, 60.0, 60.0, 60.0, 60.0]);
        assert!(kit.zones.iter().all(|z| z.place.is_some() && z.scene.invincible));
        // Everybody on the ground is made within reach of the camera: further
        // away there is no ground. The aeroplane starts in the air.
        for z in &kit.zones {
            for a in z.actors().iter().filter(|a| a.pos[2] < 100.0) {
                let eye = z.route.path.pose(a.t).pos;
                let off = (eye[0] - f64::from(a.pos[0])).hypot(eye[1] - f64::from(a.pos[1]));
                assert!(off <= 250.0, "{} at {}: {off}", z.name, a.t);
            }
        }

        let riot = Track::load(&routes.join("meridian-riot.json")).unwrap();
        assert_eq!(riot.name, "meridian-riot");
        assert_eq!(riot.zones.len(), 1);
        let z = &riot.zones[0];
        assert_eq!(z.name, "riot-shootout");
        assert!(z.scene.invincible && z.scene.no_wanted && z.scene.traffic == NATURAL);
        assert!(z.scene.riot && z.scene.gang_war && z.scene.enemies.len() == 8);
        let why = riot.check_supported().unwrap_err();
        assert!(
            why.contains("riot") && why.contains("gang_war") && why.contains("enemies"),
            "{why}"
        );
    }
}
