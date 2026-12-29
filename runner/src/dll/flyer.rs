// SPDX-License-Identifier: GPL-3.0-only
//! Our work on a title thread, once per engine frame: read the rendered
//! camera, put ours, hold clock and weather, and give all of it back.

use std::cell::UnsafeCell;
use std::collections::HashSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::Ordering::{AcqRel, Acquire, Release, SeqCst};
use std::sync::atomic::{AtomicBool, AtomicU32};

use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;

use super::actors::Cast;
use super::calls::{
    NoWantedCmds, ProbeCmds, SceneNatives, Title, TrafficCmds, put_cells, weather_meant,
};
use super::ring::RECORDS;
use super::{fail, now, shared};
use crate::flight::{Flight, Phase, Plan, Timing};
use crate::log::{Frame, MAP_CELL_M, MapCell, Probe, Record, Sky, WeatherSet, Write};
use crate::ready::{Gate, Look, Waiting};
use crate::route::{ClockChangeParam, Path, Pose};
use crate::shared::{ActorParam, ExplosionParam, WeatherChangeParam, fault};
use crate::steer::{self, Free};
use crate::title;

/// Our work may run.
pub static ACTIVE: AtomicBool = AtomicBool::new(false);
/// Held by the one thread that does our work.
static TURN: AtomicBool = AtomicBool::new(false);

/// The way back: nobody asked, asked, given back.
pub static GIVE_BACK: AtomicU32 = AtomicU32::new(NOT_ASKED);
pub const NOT_ASKED: u32 = 0;
pub const ASKED: u32 = 1;
pub const GIVEN_BACK: u32 = 2;
/// Asked, but the supervisor has stopped waiting for it and is gone.
pub const TOO_LATE: u32 = 3;

/// Set when track mode was already idle on global `stop`, so supervisor does
/// not need an extra return watch.
pub static ALREADY_IDLE: AtomicBool = AtomicBool::new(false);

/// Per-zone handshake in track mode.
pub static ZONE_CMD: AtomicU32 = AtomicU32::new(ZONE_NONE);
pub const ZONE_NONE: u32 = 0;
pub const ZONE_START: u32 = 1;
pub const ZONE_END: u32 = 2;
pub const ZONE_ENDED: u32 = 3;

/// Fault bits of the current or last zone in track mode.
pub static ZONE_FAULTS: AtomicU32 = AtomicU32::new(0);

/// Next zone parameters queued by `begin_zone` for the title thread.
pub static NEXT_ZONE: Mutex<Option<ZoneRequest>> = Mutex::new(None);

/// Clock and weather are checked, and set again, this many times a second.
/// QFV does it every 500 ms.
const SKY_CHECKS_PER_S: i64 = 4;
/// A zone with `probe_ground` looks at the ground this many times a second.
const PROBES_PER_S: i64 = 10;
/// A zone with `map_ground` looks at all cells within this distance of the
/// camera, so many in a frame, until each has a height.
const MAP_RADIUS_M: f32 = 250.0;
const MAP_CELLS_PER_FRAME: usize = 64;
/// Cells that are done are passed over, but not without end in one frame.
const MAP_STEPS_PER_FRAME: usize = 4000;

struct Guarded<T>(UnsafeCell<T>);
// SAFETY: used only by the thread that holds TURN, or before that is possible.
unsafe impl<T> Sync for Guarded<T> {}
static FLYER: Guarded<Option<Flyer>> = Guarded(UnsafeCell::new(None));

/// One zone handed to the DLL by `begin_zone`.
pub struct ZoneRequest {
    pub index: u32,
    pub path: Path,
    pub clock_changes: Vec<ClockChangeParam>,
    pub fov: f32,
    pub hour: u32,
    pub minute: u32,
    pub weather: u32,
    pub place: Option<[f32; 3]>,
    pub settle_s: f64,
    pub invincible: bool,
    pub no_wanted: bool,
    /// Vehicles and people, against the title's own number of them.
    pub traffic: Option<[f32; 2]>,
    pub probe_ground: bool,
    pub map_ground: bool,
    pub explosions: Vec<ExplosionParam>,
    pub weather_changes: Vec<WeatherChangeParam>,
    pub actors: Vec<ActorParam>,
}

/// Active scene controls for a zone, with what was saved to give back.
struct SceneHold {
    invincible: bool,
    invincible_applied: bool,
    no_wanted: Option<NoWantedCmds>,
    saved_max_wanted: Option<u32>,
    no_wanted_applied: bool,
    traffic: Option<(TrafficCmds, [f32; 2])>,
    traffic_applied: bool,
    slow_checked: Option<i64>,
    probe: Option<ProbeCmds>,
    probed: Option<i64>,
    map: Option<GroundMap>,
    /// The command, and the explosions in the order of their times.
    explosions: Option<(usize, Vec<ExplosionParam>)>,
    /// How many of them are set off.
    exploded: usize,
    cast: Option<Cast>,
    route_s: f64,
}

/// The cells around the camera, looked at in turn, and those that are done.
struct GroundMap {
    around: Vec<[i32; 2]>,
    next: usize,
    done: HashSet<[i32; 2]>,
}

impl GroundMap {
    fn new() -> GroundMap {
        let n = (MAP_RADIUS_M / MAP_CELL_M) as i32;
        let all = (-n..=n).flat_map(|i| (-n..=n).map(move |j| [i, j]));
        let around = all.filter(|[i, j]| i * i + j * j <= n * n).collect();
        GroundMap { around, next: 0, done: HashSet::new() }
    }
}

/// Time of day and weather: what the route asks for, and what was there.
pub struct Hold {
    pub hour: u32,
    pub minute: u32,
    /// The route's weather, then the title's own hash for it.
    pub weather: u32,
    /// Before anything was set; none before that and after the giving back.
    pub found: Option<Sky>,
    pub checked: Option<i64>,
    /// Clock changes scheduled during `Phase::Route`.
    pub clock_changes: Vec<ClockChangeParam>,
    pub next_change: usize,
    /// The weathers that come on the route, by the title's own hashes.
    pub weather_changes: Vec<WeatherSet>,
    pub next_weather: usize,
    pub route_start: Option<i64>,
}

impl Hold {
    pub fn new(hour: u32, minute: u32, weather: u32, clock_changes: Vec<ClockChangeParam>) -> Hold {
        Hold {
            hour,
            minute,
            weather,
            found: None,
            checked: None,
            clock_changes,
            next_change: 0,
            weather_changes: vec![],
            next_weather: 0,
            route_start: None,
        }
    }
}

enum TeleportStage {
    Asked,
    Moving { since: i64 },
    Landing { began: i64, last_look: i64, last_z: f32, still_since: i64, dropped: bool },
}

struct Teleport {
    to: [f32; 3],
    heading_rad: f32,
    stage: TeleportStage,
    temp_invincible: bool,
}

/// Active zone state in track mode.
struct ActiveZone {
    index: u32,
    flight: Flight,
    hold: Hold,
    scene: SceneHold,
    fov: f32,
    teleport: Option<Teleport>,
    camera: Option<i32>,
    seq: u32,
    faults: u32,
    /// True once no more puts should occur (fault or returning).
    over: bool,
    /// When the zone camera was given back and return watching began.
    returning_since: Option<i64>,
    /// Whether a camera was created in this zone (determines return watch).
    had_camera: bool,
}

/// State of track mode across zones.
pub struct TrackState {
    pub timing: Timing,
    pub pairs: Vec<[u32; 2]>,
    pub weathers: Vec<u32>,
    pub default_fov: f32,
    pub natives: SceneNatives,
    zone: Option<ActiveZone>,
}

impl TrackState {
    pub fn new(timing: Timing) -> TrackState {
        TrackState {
            timing,
            pairs: vec![],
            weathers: vec![],
            default_fov: 0.0,
            natives: SceneNatives::default(),
            zone: None,
        }
    }
}

/// Who moves the camera.
pub enum Course {
    Route(Flight),
    Person(Free),
    Track(Box<TrackState>),
}

pub struct Flyer {
    pub title: Title,
    pub ticks_per_s: i64,
    /// Keeps everything below waiting while the title loads.
    pub gate: Gate,
    pub course: Course,
    pub hold: Hold,
    /// 0 until it is known: the route's, or the one read before the first put.
    pub fov: f32,
    pub begun: bool,
    pub camera: Option<i32>,
    pub last_frame: Option<u32>,
    pub seq: u32,
    /// No more puts: something went wrong, or the camera was given back.
    pub over: bool,
}

impl Flyer {
    /// After an outermost script run, by the holder of TURN.
    unsafe fn script_ended(&mut self) {
        // SAFETY: on a title thread, after its scripts.
        unsafe {
            if !self.title.ready() {
                return;
            }
            let asked = GIVE_BACK.load(Acquire);
            if asked == ASKED || asked == TOO_LATE {
                self.give_back();
                // The supervisor may have stopped waiting, also during the
                // line above. Then nobody writes our records any more, and
                // our work ends here: it went on reading the camera in every
                // frame and filled the ring until the game closed.
                if GIVE_BACK.compare_exchange(ASKED, GIVEN_BACK, AcqRel, Acquire).is_err() {
                    ACTIVE.store(false, SeqCst);
                }
                return;
            }
            let engine_frame = self.title.word(title::ENGINE_FRAME);
            if self.last_frame == Some(engine_frame) {
                return;
            }
            self.last_frame = Some(engine_frame);
            self.engine_frame(engine_frame);
        }
    }

    /// Reads first, then puts.
    unsafe fn engine_frame(&mut self, engine_frame: u32) {
        // SAFETY: as `script_ended`.
        unsafe {
            let read = now();
            let engine_ms = self.title.word(title::ENGINE_MS);
            let (pos, rot, fov) = self.title.seen();
            if !self.begun && !self.over {
                let player = self.title.player();
                let look = Look { at: read, engine_frame, pos, rot, fov, player };
                if !self.world_is_ready(look) {
                    return;
                }
                self.begin(fov);
                if let Course::Person(free) = &mut self.course {
                    free.start_at(pos, rot);
                }
            }
            if matches!(self.course, Course::Track(_)) {
                self.track_frame(read, engine_frame, engine_ms, pos, rot, fov);
                return;
            }
            self.show(read, pos, rot);
            apply_sky_changes(self.title, self.ticks_per_s, &mut self.hold, read, self.over);
            sky_tick(self.title, self.ticks_per_s, &mut self.hold, read, self.over);
            let write = if self.over { None } else { self.put() };
            RECORDS.push(Record::Frame(Frame {
                seq: self.seq,
                thread: GetCurrentThreadId(),
                read,
                engine_frame,
                engine_ms,
                pos,
                rot,
                fov,
                write,
            }));
            self.seq += 1;
            if let Some(s) = shared() {
                s.frames.store(self.seq, Release);
            }
        }
    }

    /// Tells the starter what a person's flight has shown.
    fn show(&self, read: i64, pos: [f32; 3], rot: [f32; 3]) {
        if let (Course::Person(free), false, Some(shared)) = (&self.course, self.over, shared())
            && let Some(shown) = free.shown(read, pos, rot)
        {
            shared.write_shown(&shown);
        }
    }

    /// Notes one look. Nothing starts before the gate opens.
    fn world_is_ready(&mut self, look: Look) -> bool {
        let waiting = self.gate.see(look);
        RECORDS.push(Record::Look(look));
        if let Some(s) = shared() {
            s.gate.store(self.gate.state().pack(), Release);
        }
        waiting == Waiting::Nothing
    }

    /// The first frame after the gate has opened. The gate has checked that
    /// `fov` can be a camera's.
    unsafe fn begin(&mut self, fov: f32) {
        // SAFETY: as `script_ended`.
        let (pairs, weathers) = unsafe { self.title.weather_tables() };
        weathers.iter().for_each(|w| RECORDS.push(Record::Weather(*w)));
        if let Course::Track(track) = &mut self.course {
            track.pairs = pairs;
            track.weathers = weathers;
            track.default_fov = fov;
            self.begun = true;
            return;
        }
        let asked = self.hold.weather;
        let Some(meant) = weather_meant(asked, &pairs, &weathers) else {
            self.over = true;
            fail(fault::NO_SUCH_WEATHER);
            return;
        };
        RECORDS.push(Record::Meant { asked, meant });
        self.hold.weather = meant;
        if self.fov == 0.0 {
            self.fov = fov;
        }
        RECORDS.push(Record::Fov(self.fov));
        self.begun = true;
    }

    unsafe fn put(&mut self) -> Option<Write> {
        let new = self.camera.is_none();
        if new {
            // SAFETY: as `script_ended`.
            self.camera = unsafe { self.title.new_camera() };
        }
        let Some(camera) = self.camera else {
            self.over = true;
            fail(fault::NO_CAMERA);
            return None;
        };
        // The time is taken right before the put, and stamped on it.
        let at = now();
        let (started, put) = match &mut self.course {
            Course::Route(flight) => flight.frame(at),
            Course::Person(free) => {
                let sent = shared().map_or(0, |s| s.keys.load(Acquire));
                // SAFETY: no arguments.
                free.frame(at, steer::unpack(sent, unsafe { GetTickCount64() }))
            }
            Course::Track(_) => return None,
        };
        if let Some(phase) = started {
            RECORDS.push(Record::Phase { phase, at });
            if phase == Phase::Route {
                self.hold.route_start = Some(at);
            }
            if let Some(s) = shared() {
                s.phase.store(phase as u32 + 1, Release);
            }
        }
        let Pose { pos, pitch, yaw } = put.pose;
        let (pos, rot) = (pos.map(|v| v as f32), [pitch, 0.0, yaw].map(|v| v as f32));
        if let Course::Person(free) = &mut self.course {
            free.was_put(at, pos, rot);
        }
        // SAFETY: as `script_ended`.
        let done = unsafe {
            let given = put_cells(camera, pos, rot, self.fov, put.cut);
            self.title.call(&title::SET_CAM_PARAMS, &given);
            let done = now();
            if new {
                self.title.call(&title::SET_CAM_ACTIVE, &[u64::from(camera as u32), 1]);
                self.title.show_script_cameras(true);
            }
            self.title.focus(pos);
            done
        };
        Some(Write { phase: put.phase, t: put.t, pos, rot, done })
    }

    /// Track mode: handles `begin_zone`, teleport, zone flight, and `end_zone`.
    unsafe fn track_frame(
        &mut self,
        read: i64,
        engine_frame: u32,
        engine_ms: u32,
        pos: [f32; 3],
        rot: [f32; 3],
        fov: f32,
    ) {
        let title = self.title;
        let ticks_per_s = self.ticks_per_s;
        let Course::Track(track) = &mut self.course else { return };

        if !self.over && track.zone.is_none() && ZONE_CMD.load(Acquire) == ZONE_START {
            let req = NEXT_ZONE.lock().ok().and_then(|mut g| g.take());
            // Only the start is taken away. `end_zone` may have asked for the
            // end since the start was seen: a plain store wiped that out, and
            // the zone flew on while `end_zone` waited in vain.
            let _ = ZONE_CMD.compare_exchange(ZONE_START, ZONE_NONE, AcqRel, Acquire);
            if let Some(req) = req {
                // SAFETY: `title.base` is the checked PE image.
                unsafe { start_zone(title.base, track, req, fov, ticks_per_s) };
            }
        }

        let Some(zone) = &mut track.zone else {
            if ZONE_CMD.load(Acquire) == ZONE_END {
                ZONE_CMD.store(ZONE_ENDED, Release);
            }
            return;
        };

        // End of zone requested by starter.
        if ZONE_CMD.load(Acquire) == ZONE_END && zone.returning_since.is_none() {
            // SAFETY: as `script_ended`.
            unsafe { give_back_zone(title, zone, read) };
            zone.returning_since = Some(read);
            if !zone.had_camera {
                finish_zone(zone);
                track.zone = None;
                return;
            }
        }

        // Wait for the game's own camera return to be logged for `watch_s`.
        if let Some(since) = zone.returning_since {
            // SAFETY: as `script_ended`.
            unsafe { sky_tick(title, ticks_per_s, &mut zone.hold, read, true) };
            RECORDS.push(Record::Frame(Frame {
                seq: zone.seq,
                // SAFETY: no arguments.
                thread: unsafe { GetCurrentThreadId() },
                read,
                engine_frame,
                engine_ms,
                pos,
                rot,
                fov,
                write: None,
            }));
            zone.seq += 1;
            if let Some(s) = shared() {
                s.frames.store(zone.seq, Release);
            }
            let watched = (read - since) as f64 / ticks_per_s as f64;
            if watched >= track.timing.watch_s {
                finish_zone(zone);
                track.zone = None;
            }
            return;
        }

        // SAFETY: as `script_ended`.
        unsafe {
            apply_sky_changes(title, ticks_per_s, &mut zone.hold, read, zone.over);
            sky_tick(title, ticks_per_s, &mut zone.hold, read, zone.over);
            if !zone.over {
                scene_tick(title, ticks_per_s, &mut zone.scene, read);
            }
        }

        let mut write = None;
        if !zone.over {
            if zone.teleport.is_some() {
                // SAFETY: as `script_ended`.
                unsafe { step_teleport(title, ticks_per_s, track.timing, zone, read) };
            }
            if !zone.over && zone.teleport.is_none() {
                // SAFETY: as `script_ended`.
                write = unsafe { put_zone(title, zone) };
                if let Some(w) = write {
                    // SAFETY: as `script_ended`.
                    unsafe {
                        probe_tick(title, ticks_per_s, &mut zone.scene, w, read);
                        explosion_tick(title, &mut zone.scene, w);
                        if let Some(cast) = &mut zone.scene.cast {
                            cast.tick(title, ticks_per_s, w, read, zone.scene.route_s);
                        }
                    }
                }
            }
        }

        RECORDS.push(Record::Frame(Frame {
            seq: zone.seq,
            // SAFETY: no arguments.
            thread: unsafe { GetCurrentThreadId() },
            read,
            engine_frame,
            engine_ms,
            pos,
            rot,
            fov,
            write,
        }));
        zone.seq += 1;
        if let Some(s) = shared() {
            s.frames.store(zone.seq, Release);
        }
    }

    /// The camera first, then clock and weather.
    unsafe fn give_back(&mut self) {
        self.over = true;
        let at = now();
        if let Course::Track(track) = &mut self.course {
            if let Some(zone) = &mut track.zone {
                if zone.returning_since.is_none() {
                    // SAFETY: as `script_ended`.
                    unsafe { give_back_zone(self.title, zone, at) };
                    zone.returning_since = Some(at);
                }
                ALREADY_IDLE.store(!zone.had_camera, Release);
            } else {
                ALREADY_IDLE.store(true, Release);
            }
            return;
        }
        RECORDS.push(Record::Phase { phase: Phase::Return, at });
        RECORDS.push(Record::Release { at });
        // SAFETY: as `script_ended`; the camera is ours.
        unsafe {
            if let Some(camera) = self.camera.take() {
                self.title.show_script_cameras(false);
                self.title.call(&title::DESTROY_CAM, &[u64::from(camera as u32), 1]);
                self.title.call(&title::CLEAR_FOCUS, &[]);
            }
            if let Some(found) = self.hold.found.take() {
                self.title.set_clock(found.hour, found.minute);
                if (found.from, found.to) != (self.hold.weather, self.hold.weather) {
                    self.title.set_weather(found.to);
                }
            }
        }
    }
}

unsafe fn start_zone(
    base: usize,
    track: &mut TrackState,
    req: ZoneRequest,
    current_fov: f32,
    ticks_per_s: i64,
) {
    let settle_s = req.settle_s;
    let route_s = req.path.seconds();
    let samples = req.path.samples().len();
    let has_place = req.place.is_some();
    RECORDS.push(Record::ZoneBegin { index: req.index, samples, route_s, settle_s, has_place });
    ZONE_FAULTS.store(0, Release);
    if let Some(s) = shared() {
        s.phase.store(0, Release);
        s.zone_faults.store(0, Release);
        s.zone_seq.store(req.index, Release);
    }
    let asked = req.weather;
    let meant = weather_meant(asked, &track.pairs, &track.weathers);
    let mut faults = 0;
    let mut over = false;
    let weather = match meant {
        Some(m) => {
            RECORDS.push(Record::Meant { asked, meant: m });
            m
        }
        None => {
            faults |= fault::NO_SUCH_WEATHER;
            over = true;
            asked
        }
    };
    let mut weather_changes = vec![];
    for c in &req.weather_changes {
        match weather_meant(c.weather, &track.pairs, &track.weathers) {
            Some(meant) => weather_changes.push(WeatherSet { t: c.t, asked: c.weather, meant }),
            None => {
                faults |= fault::NO_SUCH_WEATHER;
                over = true;
            }
        }
    }
    let no_wanted = if !over && req.no_wanted {
        // SAFETY: `base` is the checked PE image.
        match unsafe { track.natives.no_wanted(base) } {
            Some(nw) => Some(nw),
            None => {
                faults |= fault::NO_SUCH_COMMAND;
                over = true;
                None
            }
        }
    } else {
        None
    };
    let traffic = if !over && let Some(factor) = req.traffic {
        // SAFETY: `base` is the checked PE image.
        match unsafe { track.natives.traffic(base) } {
            Some(tr) => Some((tr, factor)),
            None => {
                faults |= fault::NO_SUCH_COMMAND;
                over = true;
                None
            }
        }
    } else {
        None
    };
    let probe = if !over && (req.probe_ground || req.map_ground) {
        // SAFETY: `base` is the checked PE image.
        let found = unsafe { track.natives.probe(base) };
        if found.is_none() {
            faults |= fault::NO_SUCH_COMMAND;
            over = true;
        }
        found
    } else {
        None
    };
    let explosions = if !over && !req.explosions.is_empty() {
        // SAFETY: `base` is the checked PE image.
        let found = unsafe { track.natives.explosion(base) };
        if found.is_none() {
            faults |= fault::NO_SUCH_COMMAND;
            over = true;
        }
        found.map(|rva| (rva, req.explosions))
    } else {
        None
    };
    let cast = if !over && !req.actors.is_empty() {
        // SAFETY: `base` is the checked PE image; we are on a title thread,
        // after its scripts.
        let made = unsafe {
            let cmds = track.natives.actors(base).ok_or(fault::NO_SUCH_COMMAND);
            cmds.and_then(|cmds| Cast::new(Title { base }, cmds, &req.actors))
        };
        if let Err(bits) = made {
            faults |= bits;
            over = true;
        }
        made.ok()
    } else {
        None
    };
    if faults != 0 {
        ZONE_FAULTS.store(faults, Release);
        if let Some(s) = shared() {
            s.zone_faults.store(faults, Release);
        }
    }
    let fov = if req.fov == 0.0 {
        if track.default_fov > 0.0 { track.default_fov } else { current_fov }
    } else {
        req.fov
    };
    if !over {
        RECORDS.push(Record::Fov(fov));
    }
    let plan = Plan::with_settle(req.path, track.timing, (settle_s > 0.0).then_some(settle_s));
    let teleport = req.place.map(|to| Teleport {
        to,
        heading_rad: 0.0,
        stage: TeleportStage::Asked,
        temp_invincible: false,
    });
    track.zone = Some(ActiveZone {
        index: req.index,
        flight: Flight::new(plan, ticks_per_s),
        hold: Hold {
            weather_changes,
            ..Hold::new(req.hour, req.minute, weather, req.clock_changes)
        },
        scene: SceneHold {
            invincible: req.invincible,
            invincible_applied: false,
            no_wanted,
            saved_max_wanted: None,
            no_wanted_applied: false,
            traffic,
            traffic_applied: false,
            slow_checked: None,
            probe,
            probed: None,
            map: req.map_ground.then(GroundMap::new),
            explosions,
            exploded: 0,
            cast,
            route_s,
        },
        fov,
        teleport,
        camera: None,
        seq: 0,
        faults,
        over,
        returning_since: None,
        had_camera: false,
    });
}

/// Applies active scene controls each engine frame (and slow-tick controls at
/// 4 Hz, matching ScriptHookVI and QFV).
unsafe fn scene_tick(title: Title, ticks_per_s: i64, scene: &mut SceneHold, read: i64) {
    // Per-frame density multipliers must run every engine frame.
    if let Some((tr, factors)) = scene.traffic {
        // SAFETY: as `script_ended`.
        unsafe { title.set_traffic_density(tr, factors) };
        scene.traffic_applied = true;
    }
    if !scene.invincible && scene.no_wanted.is_none() {
        return;
    }
    // SAFETY: as `script_ended`.
    let Some(p) = (unsafe { title.player_entity() }) else { return };
    if let Some(nw) = scene.no_wanted {
        // SAFETY: as `script_ended`.
        unsafe {
            if scene.saved_max_wanted.is_none() {
                scene.saved_max_wanted = Some(title.get_max_wanted(nw));
            }
            title.clear_wanted(nw, p);
            title.set_disable_wanted(nw, p, true);
        }
        scene.no_wanted_applied = true;
    }
    if scene.slow_checked.is_some_and(|c| (read - c) * SKY_CHECKS_PER_S < ticks_per_s) {
        return;
    }
    scene.slow_checked = Some(read);
    if scene.invincible {
        // SAFETY: as `script_ended`.
        unsafe { title.set_invincible(p, true) };
        scene.invincible_applied = true;
    }
    if let Some(nw) = scene.no_wanted {
        // SAFETY: as `script_ended`.
        unsafe {
            title.set_max_wanted(nw, 0);
            title.set_police_ignore(nw, p, true);
        }
    }
}

/// Sets off the explosions whose time on the route has come, in their order.
/// One at the very end of the route comes with the first frame after it.
unsafe fn explosion_tick(title: Title, scene: &mut SceneHold, w: Write) {
    let Some((rva, all)) = &scene.explosions else { return };
    let t = match w.phase {
        Phase::Route => w.t,
        Phase::Done => scene.route_s,
        _ => return,
    };
    while let Some(e) = all.get(scene.exploded).filter(|e| e.t <= t) {
        // SAFETY: as `script_ended`.
        unsafe { title.add_explosion(*rva, e.pos, e.kind) };
        RECORDS.push(Record::Explosion(ExplosionParam { t, ..*e }));
        scene.exploded += 1;
    }
}

/// Looks at the ground below the camera, and notes it on the route.
unsafe fn probe_tick(title: Title, ticks_per_s: i64, scene: &mut SceneHold, w: Write, read: i64) {
    let Some(cmds) = scene.probe else { return };
    if let Some(map) = &mut scene.map {
        // SAFETY: as `script_ended`.
        unsafe { map_tick(title, cmds, map, w.pos) };
    }
    if scene.probed.is_some_and(|p| (read - p) * PROBES_PER_S < ticks_per_s) {
        return;
    }
    scene.probed = Some(read);
    // SAFETY: as `script_ended`.
    let (ground, water) = unsafe {
        title.request_ground(cmds, w.pos);
        title.heights(cmds, w.pos[0], w.pos[1])
    };
    if w.phase == Phase::Route {
        RECORDS.push(Record::Probe(Probe { t: w.t, x: w.pos[0], y: w.pos[1], ground, water }));
    }
}

/// Looks at the next cells around the camera. One without any height is not
/// loaded yet, and its turn comes again.
unsafe fn map_tick(title: Title, cmds: ProbeCmds, map: &mut GroundMap, pos: [f32; 3]) {
    let [ci, cj] = [pos[0], pos[1]].map(|v| (v / MAP_CELL_M).round() as i32);
    let mut looks = 0;
    for _ in 0..MAP_STEPS_PER_FRAME.min(map.around.len()) {
        let [i, j] = map.around[map.next];
        map.next = (map.next + 1) % map.around.len();
        let cell = [ci + i, cj + j];
        if map.done.contains(&cell) {
            continue;
        }
        let [x, y] = cell.map(|c| c as f32 * MAP_CELL_M);
        // SAFETY: as `script_ended`.
        let (ground, water) = unsafe { title.heights(cmds, x, y) };
        if ground.is_some() || water.is_some() {
            // SAFETY: as `script_ended`.
            let road = ground.and_then(|z| unsafe { title.on_road(cmds, [x, y, z]) });
            RECORDS.push(Record::Map(MapCell { cell, ground, water, road }));
            map.done.insert(cell);
        }
        looks += 1;
        if looks == MAP_CELLS_PER_FRAME {
            return;
        }
    }
}

fn zone_fail(zone: &mut ActiveZone, bits: u32) {
    zone.over = true;
    zone.faults |= bits;
    ZONE_FAULTS.fetch_or(bits, SeqCst);
    if let Some(s) = shared() {
        s.zone_faults.fetch_or(bits, SeqCst);
    }
}

/// Applies any due change of clock or weather once `Phase::Route` has begun.
unsafe fn apply_sky_changes(
    title: Title,
    ticks_per_s: i64,
    hold: &mut Hold,
    read: i64,
    over: bool,
) {
    if over {
        return;
    }
    let Some(start) = hold.route_start else { return };
    let route_t = (read - start) as f64 / ticks_per_s as f64;
    let mut changed = false;
    while hold.next_change < hold.clock_changes.len()
        && route_t >= hold.clock_changes[hold.next_change].t
    {
        let c = hold.clock_changes[hold.next_change];
        hold.hour = c.hour;
        hold.minute = c.minute;
        hold.next_change += 1;
        changed = true;
    }
    if changed {
        // SAFETY: as `script_ended`.
        unsafe { title.set_clock(hold.hour, hold.minute) };
    }
    while let Some(c) = hold.weather_changes.get(hold.next_weather).filter(|c| c.t <= route_t) {
        hold.weather = c.meant;
        hold.next_weather += 1;
        RECORDS.push(Record::WeatherSet(WeatherSet { t: route_t, ..*c }));
        // SAFETY: as `script_ended`.
        unsafe { title.set_weather(hold.weather) };
    }
}

/// Notes clock and weather, and sets back what is not as it should be.
/// After the giving back it only notes them.
unsafe fn sky_tick(title: Title, ticks_per_s: i64, hold: &mut Hold, at: i64, over: bool) {
    if hold.checked.is_some_and(|c| (at - c) * SKY_CHECKS_PER_S < ticks_per_s) {
        return;
    }
    hold.checked = Some(at);
    // SAFETY: as `script_ended`.
    unsafe {
        let sky = title.sky(at);
        RECORDS.push(Record::Sky(sky));
        if over {
            return;
        }
        hold.found.get_or_insert(sky);
        if (sky.hour, sky.minute) != (hold.hour, hold.minute) {
            title.set_clock(hold.hour, hold.minute);
        }
        // Both sides of a change: the title can be on its way from one
        // weather to another.
        if (sky.from, sky.to) != (hold.weather, hold.weather) {
            title.set_weather(hold.weather);
        }
    }
}

unsafe fn step_teleport(
    title: Title,
    ticks_per_s: i64,
    timing: Timing,
    zone: &mut ActiveZone,
    read: i64,
) {
    let Some(tp) = &mut zone.teleport else { return };
    let secs = |from: i64| (read - from) as f64 / ticks_per_s as f64;
    match tp.stage {
        TeleportStage::Asked => {
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                zone_fail(zone, fault::NO_PLAYER);
                return;
            };
            RECORDS.push(Record::Phase { phase: Phase::Teleport, at: read });
            if let Some(s) = shared() {
                s.phase.store(Phase::Teleport as u32 + 1, Release);
            }
            // SAFETY: as `script_ended`.
            unsafe {
                tp.heading_rad = title.entity_heading(p);
                title.set_invincible(p, true);
                tp.temp_invincible = true;
                title.teleport_start(p, tp.to, tp.heading_rad);
            }
            tp.stage = TeleportStage::Moving { since: read };
        }
        TeleportStage::Moving { since } => {
            let min_s = (timing.settle_s * 0.5).min(0.5);
            let elapsed = secs(since);
            if elapsed < min_s {
                return;
            }
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                // The limits below were never reached without a player, and
                // the zone waited until the starter gave up on it.
                if elapsed > 60.0 {
                    zone_fail(zone, fault::NO_PLAYER);
                }
                return;
            };
            // SAFETY: as `script_ended`.
            if unsafe { title.teleport_active() } {
                if elapsed > 60.0 {
                    // SAFETY: as `script_ended`.
                    unsafe { title.teleport_stop() };
                    zone_fail(zone, fault::TELEPORT_FAILED);
                }
                return;
            }
            // SAFETY: as `script_ended`.
            if !unsafe { title.ground_loaded(p) } && elapsed < 30.0 {
                return;
            }
            // SAFETY: as `script_ended`.
            let at = unsafe { title.entity_coords(p) };
            tp.stage = TeleportStage::Landing {
                began: read,
                last_look: read,
                last_z: at[2],
                still_since: read,
                dropped: false,
            };
        }
        TeleportStage::Landing {
            began,
            ref mut last_look,
            ref mut last_z,
            ref mut still_since,
            ref mut dropped,
        } => {
            let check_every = (timing.settle_s * 0.2).min(0.2);
            if secs(*last_look) < check_every {
                return;
            }
            *last_look = read;
            // SAFETY: as `script_ended`.
            let Some(p) = (unsafe { title.player_entity() }) else {
                // As above: the limit below is not reached without a player.
                if secs(began) >= 25.0 {
                    zone_fail(zone, fault::NO_PLAYER);
                }
                return;
            };
            // SAFETY: as `script_ended`.
            let at = unsafe { title.entity_coords(p) };
            if at[2] < tp.to[2] - 3.0 && !*dropped {
                let from = [tp.to[0], tp.to[1], tp.to[2] + 60.0];
                // SAFETY: as `script_ended`.
                unsafe { title.teleport_start(p, from, tp.heading_rad) };
                *dropped = true;
                *still_since = read;
                *last_z = from[2];
                return;
            }
            if (at[2] - *last_z).abs() > 0.1 {
                *still_since = read;
            }
            *last_z = at[2];
            let still_need = (timing.settle_s * 1.5).min(1.5);
            // SAFETY: as `script_ended`.
            let still = secs(*still_since) >= still_need && !unsafe { title.teleport_active() };
            if !still && secs(began) < 25.0 {
                return;
            }
            if tp.temp_invincible {
                if !zone.scene.invincible {
                    // SAFETY: as `script_ended`.
                    unsafe { title.set_invincible(p, false) };
                }
                tp.temp_invincible = false;
            }
            let off = ((at[0] - tp.to[0]).powi(2) + (at[1] - tp.to[1]).powi(2)).sqrt();
            if still && off <= 5.0 && at[2] >= tp.to[2] - 3.0 {
                RECORDS.push(Record::Teleport { at: read, pos: at });
                zone.teleport = None;
            } else {
                zone_fail(zone, fault::TELEPORT_FAILED);
            }
        }
    }
}

unsafe fn put_zone(title: Title, zone: &mut ActiveZone) -> Option<Write> {
    let new = zone.camera.is_none();
    if new {
        // SAFETY: as `script_ended`.
        zone.camera = unsafe { title.new_camera() };
    }
    let Some(camera) = zone.camera else {
        zone_fail(zone, fault::NO_CAMERA);
        return None;
    };
    zone.had_camera = true;
    let at = now();
    let (started, put) = zone.flight.frame(at);
    if let Some(phase) = started {
        RECORDS.push(Record::Phase { phase, at });
        if phase == Phase::Route {
            zone.hold.route_start = Some(at);
        }
        if let Some(s) = shared() {
            s.phase.store(phase as u32 + 1, Release);
        }
    }
    let Pose { pos, pitch, yaw } = put.pose;
    let (pos, rot) = (pos.map(|v| v as f32), [pitch, 0.0, yaw].map(|v| v as f32));
    // SAFETY: as `script_ended`.
    let done = unsafe {
        let given = put_cells(camera, pos, rot, zone.fov, put.cut);
        title.call(&title::SET_CAM_PARAMS, &given);
        let done = now();
        if new {
            title.call(&title::SET_CAM_ACTIVE, &[u64::from(camera as u32), 1]);
            title.show_script_cameras(true);
        }
        title.focus(pos);
        done
    };
    Some(Write { phase: put.phase, t: put.t, pos, rot, done })
}

unsafe fn give_back_zone(title: Title, zone: &mut ActiveZone, at: i64) {
    zone.over = true;
    if zone.had_camera {
        RECORDS.push(Record::Phase { phase: Phase::Return, at });
        RECORDS.push(Record::Release { at });
    }
    // SAFETY: as `script_ended`.
    unsafe {
        let player = title.player_entity();
        if let Some(tp) = &mut zone.teleport
            && tp.temp_invincible
        {
            if let Some(p) = player {
                title.set_invincible(p, false);
            }
            tp.temp_invincible = false;
        }
        if zone.scene.invincible_applied {
            if let Some(p) = player {
                title.set_invincible(p, false);
            }
            zone.scene.invincible_applied = false;
        }
        if zone.scene.no_wanted_applied {
            if let Some(nw) = zone.scene.no_wanted {
                let restore = zone.scene.saved_max_wanted.filter(|&v| v > 0).unwrap_or(5);
                if let Some(p) = player {
                    title.set_disable_wanted(nw, p, false);
                    title.set_police_ignore(nw, p, false);
                }
                title.set_max_wanted(nw, restore);
            }
            zone.scene.no_wanted_applied = false;
        }
        if zone.scene.traffic_applied {
            if let Some((tr, _)) = zone.scene.traffic {
                title.set_traffic_density(tr, [1.0; 2]);
            }
            zone.scene.traffic_applied = false;
        }
        if let Some(mut cast) = zone.scene.cast.take() {
            cast.give_back(title);
        }
        if let Some(camera) = zone.camera.take() {
            title.show_script_cameras(false);
            title.call(&title::DESTROY_CAM, &[u64::from(camera as u32), 1]);
            title.call(&title::CLEAR_FOCUS, &[]);
        }
        if let Some(found) = zone.hold.found.take() {
            title.set_clock(found.hour, found.minute);
            if (found.from, found.to) != (zone.hold.weather, zone.hold.weather) {
                title.set_weather(found.to);
            }
        }
    }
}

fn finish_zone(zone: &ActiveZone) {
    RECORDS.push(Record::ZoneEnd { index: zone.index, bits: zone.faults });
    if let Some(s) = shared() {
        s.zone_seq.store(0, Release);
        s.phase.store(0, Release);
    }
    ZONE_CMD.store(ZONE_ENDED, Release);
}

/// Hands over the flyer.
///
/// # Safety
/// Once, before [`ACTIVE`] is set.
pub unsafe fn set(flyer: Flyer) {
    // SAFETY: nobody else can come here yet.
    unsafe { *FLYER.0.get() = Some(flyer) };
}

pub fn our_work() {
    if !ACTIVE.load(SeqCst) || TURN.swap(true, SeqCst) {
        return;
    }
    // A panic must not unwind into the title.
    let done = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: we hold TURN, on a title thread after its scripts.
        unsafe {
            if let Some(f) = (*FLYER.0.get()).as_mut() {
                f.script_ended();
            }
        }
    }));
    if done.is_err() {
        // SAFETY: we still hold TURN.
        if let Some(f) = unsafe { (*FLYER.0.get()).as_mut() } {
            f.over = true;
        }
        fail(fault::PANIC);
    }
    TURN.store(false, SeqCst);
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::dll::alone;
    use crate::dll::calls::fake;
    use crate::flight::TIMING;
    use crate::route::Sample;

    /// The clock of these tests counts ms.
    const TICKS: i64 = 1000;

    fn path() -> Path {
        let at = |t| Sample { t, x: 1.0, y: 2.0, z: 3.0, yaw: 0.0, pitch: 0.0 };
        Path::new(vec![at(0.0), at(1.0)]).unwrap()
    }

    /// A zone with a place, in weather 7.
    fn request() -> ZoneRequest {
        ZoneRequest {
            index: 1,
            path: path(),
            clock_changes: vec![],
            fov: 50.0,
            hour: 12,
            minute: 0,
            weather: 7,
            place: Some([1.0, 2.0, 3.0]),
            settle_s: 0.0,
            invincible: false,
            no_wanted: false,
            traffic: None,
            probe_ground: false,
            map_ground: false,
            explosions: vec![],
            weather_changes: vec![],
            actors: vec![],
        }
    }

    /// The track of a title that has weather 7.
    fn track() -> TrackState {
        TrackState { weathers: vec![7], ..TrackState::new(TIMING) }
    }

    fn flyer(course: Course) -> Flyer {
        Flyer {
            title: fake::title(),
            ticks_per_s: TICKS,
            gate: Gate::new(TIMING.ready_s, TICKS as f64),
            course,
            hold: Hold::new(12, 0, 7, vec![]),
            fov: 50.0,
            begun: true,
            camera: None,
            last_frame: None,
            seq: 0,
            over: false,
        }
    }

    #[test]
    fn a_teleport_without_a_player_fails_the_zone_at_its_limits() {
        let _alone = alone();
        let title = fake::title();
        fake::PLAYER.store(0, SeqCst);
        let mut track = track();
        // SAFETY: the fake title has every command that a zone calls.
        unsafe { start_zone(title.base, &mut track, request(), 50.0, TICKS) };
        let zone = track.zone.as_mut().unwrap();
        // The faults of the zone after one look at the teleport, `read` ms
        // after the stage began.
        let mut look = |stage: TeleportStage, read: i64| {
            zone.teleport.as_mut().unwrap().stage = stage;
            (zone.over, zone.faults) = (false, 0);
            // SAFETY: as above.
            unsafe { step_teleport(title, TICKS, TIMING, zone, read) };
            assert_eq!(zone.over, zone.faults != 0);
            zone.faults
        };
        let moving = || TeleportStage::Moving { since: 0 };
        assert_eq!(look(moving(), 60_000), 0);
        assert_eq!(look(moving(), 60_001), fault::NO_PLAYER);
        let landing = || TeleportStage::Landing {
            began: 0,
            last_look: 0,
            last_z: 0.0,
            still_since: 0,
            dropped: false,
        };
        assert_eq!(look(landing(), 24_999), 0);
        assert_eq!(look(landing(), 25_000), fault::NO_PLAYER);
        // What `end_zone` answers with.
        assert_eq!(ZONE_FAULTS.load(SeqCst), fault::NO_PLAYER);
    }

    #[test]
    fn a_camera_given_back_after_the_supervisor_is_gone_ends_our_work() {
        let _alone = alone();
        let route = || Course::Route(Flight::new(Plan::new(path(), TIMING), TICKS));
        let state = |f: &Flyer| (GIVE_BACK.load(SeqCst), ACTIVE.load(SeqCst), f.over);
        // In time: our work goes on, because the return is still noted.
        let mut f = flyer(route());
        ACTIVE.store(true, SeqCst);
        GIVE_BACK.store(ASKED, SeqCst);
        // SAFETY: the fake title's scripts run, and it has a player object.
        unsafe { f.script_ended() };
        assert_eq!(state(&f), (GIVEN_BACK, true, true));
        // The supervisor has given up the wait and is gone.
        let mut f = flyer(route());
        GIVE_BACK.store(TOO_LATE, SeqCst);
        // SAFETY: as above.
        unsafe { f.script_ended() };
        assert_eq!(state(&f), (TOO_LATE, false, true));
    }

    /// `end_zone` right behind `begin_zone`: the end is asked for when the
    /// title's thread has seen the start and not yet taken it away.
    #[test]
    fn an_end_asked_for_while_a_zone_starts_is_not_lost() {
        let _alone = alone();
        fake::PLAYER.store(21, SeqCst);
        // Held, so that the title's thread waits between the two.
        let mut slot = NEXT_ZONE.lock().unwrap();
        *slot = Some(request());
        ZONE_CMD.store(ZONE_START, SeqCst);
        let zone_is_over = std::thread::scope(|s| {
            let frame = s.spawn(|| {
                let mut f = flyer(Course::Track(Box::new(track())));
                // SAFETY: the fake title has every command that a zone calls.
                unsafe { f.track_frame(0, 1, 0, [0.0; 3], [0.0; 3], 50.0) };
                matches!(&f.course, Course::Track(t) if t.zone.is_none())
            });
            // By now it has seen the start and waits for the request.
            std::thread::sleep(Duration::from_millis(200));
            let end = ZONE_CMD.compare_exchange(ZONE_START, ZONE_END, SeqCst, SeqCst);
            drop(slot);
            assert_eq!(end, Ok(ZONE_START));
            frame.join().unwrap()
        });
        assert_eq!((ZONE_CMD.load(SeqCst), zone_is_over), (ZONE_ENDED, true));
    }
}
