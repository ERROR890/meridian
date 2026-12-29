// SPDX-License-Identifier: GPL-3.0-only
//! The people and vehicles that a zone puts into the world, on a title thread:
//! made one per frame, set to their act at their second of the route, and all
//! taken away again. How the title makes them comes from VIper (see
//! SOURCES.md); the title makes its own the same way.

use std::mem::{size_of, transmute};

use super::calls::{ProbeCmds, Title, cells};
use super::ring::RECORDS;
use crate::flight::Phase;
use crate::log::{ActorEvent, Record, Write, event};
use crate::shared::{ActorParam, does, fault};
use crate::title::making;

/// An actor is made so long before its time. A crash is made at its time: it
/// is on its way at once.
const LEAD_S: f64 = 2.0;
/// Its outfit is asked for so long before.
const DRESS_S: f64 = 8.0;
/// Ground that is not loaded yet is waited for so long, and then the height
/// from the track is taken. A gang member waits as long for its weapon.
const WAIT_S: f64 = 3.0;
/// The ground is looked for from so far above the height from the track, and
/// taken if it is this near to it.
const ABOVE_M: f32 = 2.0;
const NEAR_M: f32 = 5.0;
/// The middle of a new person or vehicle is so far above the ground.
const MIDDLE_M: f32 = 1.0;
/// A crash that comes from so far above its end flies there; others roll.
const FLIES_M: f32 = 10.0;
const MAX_CRASH_MPS: f32 = 300.0;
/// A crash that is so far from where it should be is held by the title.
const HELD_M: f32 = 3.0;

/// Two of the title's own gangs, and a rifle that it has.
const GANGS: [u32; 2] = [0x0072_a73d, 0x2b2c_5c38];
const RIFLE: u32 = 0x298d_4e30;
const HATE: u64 = 5;
const NEUTRAL: u64 = 3;
/// Bad shots, so that a fight lasts.
const ACCURACY: u64 = 5;
const FIGHT_M: f32 = 80.0;
/// Whoever has won looks for the next one.
const FIGHT_AGAIN_S: f64 = 5.0;
/// A dancer takes the nearest activity spot within this distance.
const SPOT_M: f32 = 15.0;
/// Drives as the title's own traffic does.
const DRIVING_STYLE: u64 = 0x0010_4083;

/// Of what the title returns for a model.
const MODEL_KIND: usize = 153;
const VEHICLE: u8 = 5;
const PERSON: u8 = 6;
/// Of an entity.
const ENTITY_ID: usize = 0x9c;
const ENTITY_PHYSICS: usize = 0x38;
/// The byte of an outfit that asks for all of it.
const OUTFIT_WHOLE: usize = 10;

/// The commands of `title::acting`, in its order.
#[derive(Clone, Copy, Debug)]
pub struct ActorCmds {
    pub rvas: [usize; 14],
    pub probe: ProbeCmds,
}

/// An entity as the commands take it; a stale one is harmless.
type Handle = [u64; 2];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    Waiting,
    /// It is in the world, but not yet ready for its act.
    Made {
        since: i64,
    },
    Ready,
    Acting {
        since: i64,
    },
    Over,
}

/// What a person wears, and the request that loads it and keeps it loaded.
#[derive(Default)]
struct Outfit {
    words: [u32; 3],
    asked: bool,
    request: u16,
}

struct Actor {
    it: ActorParam,
    model: usize,
    driver_model: usize,
    /// Of the person, or of the driver.
    outfit: Outfit,
    stage: Stage,
    me: Handle,
    driver: Handle,
    /// Since when it waits to be made.
    asked: Option<i64>,
    seen_at_spot: bool,
    /// Where it was made.
    from: [f32; 3],
    /// The title does not move it by its speed.
    held: bool,
}

struct Model {
    hash: u64,
    /// `PERSON` or `VEHICLE`.
    kind: u8,
    id: u32,
    /// Keeps it loaded; 0 is none.
    request: u16,
}

pub struct Cast {
    cmds: ActorCmds,
    models: Vec<Model>,
    all: Vec<Actor>,
    at_war: bool,
    requested: bool,
}

/// A block that the title fills in or reads, larger than what it uses.
#[repr(C, align(32))]
struct Block<const N: usize>([u8; N]);

impl<const N: usize> Block<N> {
    fn new() -> Block<N> {
        Block([0; N])
    }
    fn at(&mut self, offset: usize) -> *mut u8 {
        self.0[offset..].as_mut_ptr()
    }
    fn put<T: Copy>(&mut self, offset: usize, value: T) {
        assert!(offset + size_of::<T>() <= N);
        // SAFETY: inside the block, as checked.
        unsafe { self.at(offset).cast::<T>().write_unaligned(value) };
    }
    fn word(&mut self, offset: usize) -> usize {
        assert!(offset + size_of::<usize>() <= N);
        // SAFETY: inside the block, as checked.
        unsafe { self.at(offset).cast::<usize>().read_unaligned() }
    }
}

/// A function of the title by its place in `title::making`.
macro_rules! game {
    ($title:expr, $rva:expr, ($($t:ty),*) $(-> $r:ty)?) => {
        transmute::<usize, unsafe extern "system-unwind" fn($($t),*) $(-> $r)?>($title.base + $rva)
    };
}

/// Right, forward, up and the place, as the title keeps them: `heading` 0
/// looks along +Y, a left turn and the nose up are positive.
fn rows(at: [f32; 3], heading: f32, pitch: f32) -> [[f32; 4]; 4] {
    let ((s, c), (sp, cp)) = (heading.sin_cos(), pitch.sin_cos());
    [
        [c, s, 0.0, 0.0],
        [-s * cp, c * cp, sp, 0.0],
        [s * sp, -c * sp, cp, 0.0],
        [at[0], at[1], at[2], 0.0],
    ]
}

/// Heading and pitch of a line from `from` to `to`.
fn along(from: [f32; 3], to: [f32; 3]) -> (f32, f32) {
    let [x, y, z] = [0, 1, 2].map(|i| to[i] - from[i]);
    ((-x).atan2(y), z.atan2(x.hypot(y)))
}

/// What brings something from `at` to `to` in `left_s`, whatever has slowed it
/// down so far.
fn velocity(at: [f32; 3], to: [f32; 3], left_s: f64) -> [f32; 3] {
    let left = left_s.max(1.0 / 30.0) as f32;
    let v = [0, 1, 2].map(|i| (to[i] - at[i]) / left);
    let speed = v.iter().map(|c| c * c).sum::<f32>().sqrt();
    if speed > MAX_CRASH_MPS { v.map(|c| c * MAX_CRASH_MPS / speed) } else { v }
}

/// The place on a straight way after this part of it.
fn on_way(from: [f32; 3], to: [f32; 3], part: f64) -> [f32; 3] {
    let part = part.clamp(0.0, 1.0) as f32;
    [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * part)
}

fn is_held(at: [f32; 3], should_be: [f32; 3]) -> bool {
    [0, 1, 2].map(|i| (at[i] - should_be[i]).powi(2)).iter().sum::<f32>() > HELD_M * HELD_M
}

fn flies(a: &ActorParam) -> bool {
    a.does == does::CRASH && a.pos[2] - a.to[2] > FLIES_M
}

/// The second of the route; none before it starts.
fn route_time(w: Write, route_s: f64) -> Option<f64> {
    match w.phase {
        Phase::Route => Some(w.t),
        Phase::Done => Some(route_s),
        _ => None,
    }
}

/// Whether it is time to make `a`. What is there from the start is made while
/// the camera still waits.
fn is_due(a: &ActorParam, t: Option<f64>, lead_s: f64) -> bool {
    match t {
        Some(t) if a.does == does::CRASH => t >= a.t,
        None if a.does == does::CRASH => false,
        _ => t.unwrap_or(0.0) >= a.t - lead_s,
    }
}

fn bits(f: f32) -> u64 {
    u64::from(f.to_bits())
}

impl Cast {
    /// The zone's actors, with their models looked up; else the fault.
    ///
    /// # Safety
    /// On a title thread, after its scripts, with the image checked. The same
    /// goes for the functions below.
    pub unsafe fn new(title: Title, cmds: ActorCmds, all: &[ActorParam]) -> Result<Cast, u32> {
        let mut models: Vec<Model> = vec![];
        let mut find = |hash: u64, kind: u8| -> Result<usize, u32> {
            if let Some(i) = models.iter().position(|m| m.hash == hash) {
                return if models[i].kind == kind { Ok(i) } else { Err(fault::NO_SUCH_MODEL) };
            }
            // SAFETY: as promised by the caller.
            let id = unsafe { find_model(title, hash, kind) }.ok_or(fault::NO_SUCH_MODEL)?;
            models.push(Model { hash, kind, id, request: 0 });
            Ok(models.len() - 1)
        };
        let mut cast = vec![];
        for it in all {
            let person = does::is_person(it.does);
            let model = find(it.model, if person { PERSON } else { VEHICLE })?;
            let driver_model = if it.driver == 0 { model } else { find(it.driver, PERSON)? };
            cast.push(Actor {
                it: *it,
                model,
                driver_model,
                outfit: Outfit::default(),
                stage: Stage::Waiting,
                me: [0; 2],
                driver: [0; 2],
                asked: None,
                seen_at_spot: false,
                from: [0.0; 3],
                held: false,
            });
        }
        Ok(Cast { cmds, models, all: cast, at_war: false, requested: false })
    }

    /// Once per frame, after the put `w` of the camera at `now`.
    pub unsafe fn tick(&mut self, title: Title, ticks_per_s: i64, w: Write, now: i64, end: f64) {
        let t = route_time(w, end);
        let s = Scene { title, cmds: self.cmds, t, now, ticks_per_s };
        // SAFETY: as `new`.
        unsafe {
            if !self.requested {
                self.requested = true;
                for m in &mut self.models {
                    m.request = request_model(title, m.id);
                }
                if self.all.iter().any(|a| gang(&a.it).is_some()) {
                    s.set_relation(HATE);
                    self.at_war = true;
                }
            }
            let mut made = false;
            for (index, a) in self.all.iter_mut().enumerate() {
                match a.stage {
                    Stage::Waiting if is_due(&a.it, t, DRESS_S) => {
                        let ids = [a.model, a.driver_model].map(|m| self.models[m].id);
                        let ready = s.is_dressed(a, ids[1]);
                        if ready && !made && is_due(&a.it, t, LEAD_S) {
                            made = s.make(index, a, ids[0]);
                        }
                    }
                    Stage::Waiting | Stage::Over => {}
                    _ => s.go_on(index, a, self.models[a.driver_model].id),
                }
            }
        }
    }

    /// Takes everybody away, and lets go of the models.
    pub unsafe fn give_back(&mut self, title: Title) {
        // SAFETY: as `new`. Drivers go before their vehicles.
        unsafe {
            for a in &mut self.all {
                release(title, &mut a.outfit.request);
                delete_person(title, std::mem::take(&mut a.driver));
                let me = std::mem::take(&mut a.me);
                if does::is_person(a.it.does) {
                    delete_person(title, me);
                } else {
                    let entity = entity_of(title, me);
                    if entity != 0 {
                        game!(title, making::VEHICLE_DELETE, (usize, u32))(entity, 0);
                    }
                }
                a.stage = Stage::Over;
            }
            for m in &mut self.models {
                release(title, &mut m.request);
            }
            if self.at_war {
                let s = Scene { title, cmds: self.cmds, t: None, now: 0, ticks_per_s: 1 };
                s.set_relation(NEUTRAL);
                self.at_war = false;
            }
        }
    }
}

fn gang(a: &ActorParam) -> Option<u32> {
    match a.does {
        does::GANG_A => Some(GANGS[0]),
        does::GANG_B => Some(GANGS[1]),
        _ => None,
    }
}

/// What a frame is handed.
#[derive(Clone, Copy)]
struct Scene {
    title: Title,
    cmds: ActorCmds,
    t: Option<f64>,
    now: i64,
    ticks_per_s: i64,
}

impl Scene {
    fn since(&self, from: i64) -> f64 {
        (self.now - from) as f64 / self.ticks_per_s as f64
    }

    fn note(&self, actor: usize, what: u32, pos: [f32; 3]) {
        let t = self.t.unwrap_or(0.0);
        RECORDS.push(Record::Actor(ActorEvent { actor: actor as u32, what, t, pos }));
    }

    /// The command at `at` in `title::acting::ALL`.
    unsafe fn call(&self, at: usize, given: &[u64]) -> [u64; 4] {
        debug_assert_eq!(given.len(), crate::title::acting::ALL[at].argc);
        // SAFETY: as `Cast::new`; the command was found by its number.
        unsafe { self.title.call_rva(self.cmds.rvas[at], given) }
    }

    unsafe fn set_relation(&self, to: u64) {
        let [a, b] = GANGS.map(u64::from);
        // SAFETY: as `Cast::new`.
        unsafe {
            self.call(SET_RELATION, &[to, a, b]);
            self.call(SET_RELATION, &[to, b, a]);
        }
    }

    /// Where the middle of the actor belongs; none while the title still loads
    /// the ground there.
    unsafe fn place(&self, a: &mut Actor) -> Option<[f32; 3]> {
        let [x, y, z] = a.it.pos;
        if flies(&a.it) {
            return Some(a.it.pos);
        }
        // SAFETY: as `Cast::new`.
        let found = unsafe {
            self.title.request_ground(self.cmds.probe, a.it.pos);
            self.title.ground_below(self.cmds.probe, [x, y, z + ABOVE_M])
        };
        let ground = found.filter(|g| (g - z).abs() <= NEAR_M);
        let waited = self.since(*a.asked.get_or_insert(self.now)) >= WAIT_S;
        if ground.is_none() && !waited {
            return None;
        }
        Some([x, y, ground.unwrap_or(z) + MIDDLE_M])
    }

    /// Whether nothing to wear is missing. The title loads it by itself, some
    /// frames after it was asked: it must not be made to wait for it here. That
    /// works the title's whole queue off at once, and stops it in the middle
    /// of a frame.
    unsafe fn is_dressed(&self, a: &mut Actor, id: u32) -> bool {
        if !does::is_person(a.it.does) && a.it.does != does::DRIVE {
            return true;
        }
        let o = &mut a.outfit;
        // SAFETY: as `Cast::new`.
        unsafe {
            if game!(self.title, making::MODEL_LOADED, (u32) -> u8)(id) == 0 {
                return false;
            }
            let words = o.words.as_mut_ptr().cast::<u8>();
            if !o.asked {
                o.asked = true;
                game!(self.title, making::OUTFIT_PICK, (*mut u8, u32, usize))(words, id, 0);
                // As the title does before it loads one.
                words.add(OUTFIT_WHOLE).write(1);
                o.request = request(self.title, id, words as usize, 1);
            }
            game!(self.title, making::OUTFIT_LOADED, (u32, *const u8, u32) -> u8)(id, words, 0) != 0
        }
    }

    /// Whether the title was asked for a new entity in this frame.
    unsafe fn make(&self, index: usize, a: &mut Actor, model: u32) -> bool {
        // SAFETY: as `Cast::new`.
        unsafe {
            if game!(self.title, making::MODEL_LOADED, (u32) -> u8)(model) == 0 {
                return false;
            }
            let Some(at) = self.place(a) else { return false };
            let (heading, pitch) = match a.it.does {
                does::CRASH if flies(&a.it) => along(at, a.it.to),
                does::CRASH => (along(at, a.it.to).0, 0.0),
                _ => (a.it.heading_rad, 0.0),
            };
            let rows = rows(at, heading, pitch);
            let entity = if does::is_person(a.it.does) {
                new_person(self.title, model, &mut a.outfit, rows)
            } else {
                new_vehicle(self.title, model, rows)
            };
            // The title refuses when it has no room; the next frame asks again.
            if entity != 0 {
                a.me = handle_of(self.title, entity);
                a.stage = Stage::Made { since: self.now };
                a.from = at;
                self.note(index, event::MADE, at);
                if does::is_person(a.it.does) {
                    self.prepare(a, entity);
                }
            }
            true
        }
    }

    /// What a new person needs before its act.
    unsafe fn prepare(&self, a: &Actor, entity: usize) {
        let [h0, h1] = a.me;
        // SAFETY: as `Cast::new`; the person is new.
        unsafe {
            if let Some(gang) = gang(&a.it) {
                self.call(CALM, &[h0, h1, 1]);
                self.call(SET_GROUP, &[h0, h1, u64::from(gang)]);
                self.call(ACCURACY_OF, &[h0, h1, ACCURACY]);
                add_rifle(self.title, entity);
            }
            if a.it.does == does::DANCE {
                let [p0, p1] = cells(a.it.pos);
                let forever = u64::from(u32::MAX);
                self.call(USE_SPOT, &[h0, h1, p0, p1, bits(SPOT_M), forever, 0, 0, 0, 0]);
            }
        }
    }

    unsafe fn go_on(&self, index: usize, a: &mut Actor, driver: u32) {
        let [h0, h1] = a.me;
        // SAFETY: as `Cast::new`; every entity is looked up again before it is
        // used, as the title may have taken it away.
        unsafe {
            let entity = entity_of(self.title, a.me);
            if entity == 0 {
                self.note(index, event::GONE, a.it.pos);
                a.stage = Stage::Over;
                return;
            }
            if let Stage::Made { since } = a.stage {
                let ready = match a.it.does {
                    does::GANG_A | does::GANG_B => {
                        let armed = hold_rifle(self.title, entity, a.me);
                        if armed {
                            self.note(index, event::ARMED, self.where_is(a.me));
                        }
                        armed || self.since(since) >= WAIT_S
                    }
                    does::PARK | does::DRIVE | does::CRASH => self.start_vehicle(a, entity, driver),
                    _ => true,
                };
                if !ready {
                    return;
                }
                a.stage = Stage::Ready;
            }
            let Some(t) = self.t else { return };
            if a.stage == Stage::Ready && t >= a.it.t {
                a.stage = Stage::Acting { since: self.now };
                self.note(index, event::ACTS, self.where_is(a.me));
                self.act(a);
            }
            let Stage::Acting { since } = a.stage else { return };
            match a.it.does {
                does::GANG_A | does::GANG_B if self.since(since) >= FIGHT_AGAIN_S => {
                    a.stage = Stage::Acting { since: self.now };
                    self.act(a);
                }
                does::DANCE if !a.seen_at_spot => {
                    if self.call(AT_SPOT, &[h0, h1, 0])[0] as u32 != 0 {
                        a.seen_at_spot = true;
                        self.note(index, event::AT_SPOT, self.where_is(a.me));
                    }
                }
                does::CRASH => {
                    let left = a.it.t + a.it.for_s - t;
                    if left <= 0.0 {
                        self.note(index, event::EXPLODED, self.where_is(a.me));
                        self.call(EXPLODE, &[h0, h1, 1, 0, 0, 0]);
                        // The wreck stays until the zone ends.
                        a.stage = Stage::Over;
                    } else {
                        self.steer(a, left);
                    }
                }
                _ => {}
            }
        }
    }

    /// Puts a new vehicle into the world, and its driver into it.
    unsafe fn start_vehicle(&self, a: &mut Actor, entity: usize, driver: u32) -> bool {
        // SAFETY: as `Cast::new`; the vehicle is there.
        unsafe {
            // The title attaches its physics some frames after its making.
            if ((entity + ENTITY_PHYSICS) as *const usize).read_volatile() == 0 {
                return false;
            }
            let base = self.title.base;
            let location = self.title.word(making::DEFAULT_LOCATION);
            game!(self.title, making::WORLD_ADD, (usize, u32, u8, u8) -> u64)(
                entity, location, 0, 0,
            );
            game!(self.title, making::WAKE, (usize, usize))(entity, base + making::PHYSICS);
            if a.it.does == does::PARK {
                return true;
            }
            if a.it.does == does::DRIVE {
                let at = self.where_is(a.me);
                let rows = rows(at, a.it.heading_rad, 0.0);
                let person = new_person(self.title, driver, &mut a.outfit, rows);
                if person != 0 {
                    a.driver = handle_of(self.title, person);
                    let seat = game!(self.title, making::SEAT, (usize, usize, u8, u32));
                    seat(person, entity, 0, 0);
                }
            }
            self.call(ENGINE_ON, &[a.me[0], a.me[1], 1, 1, 0]);
            true
        }
    }

    /// Begins what the actor is there for.
    unsafe fn act(&self, a: &Actor) {
        let ([h0, h1], [d0, d1]) = (a.me, a.driver);
        // SAFETY: as `Cast::new`.
        unsafe {
            match a.it.does {
                does::WANDER => {
                    self.call(WANDER, &[h0, h1, bits(10.0), 10]);
                }
                does::GANG_A | does::GANG_B => {
                    let [p0, p1] = cells(self.where_is(a.me));
                    let any = u64::from(u32::MAX);
                    self.call(FIGHT, &[h0, h1, p0, p1, bits(FIGHT_M), any, 0, 0, 0, 0]);
                }
                does::DRIVE if a.driver != [0; 2] => {
                    // It is there in the flow of the traffic, not at a stand.
                    let (s, c) = a.it.heading_rad.sin_cos();
                    self.set_velocity(a.me, [-s * a.it.speed, c * a.it.speed, 0.0]);
                    let speed = bits(a.it.speed);
                    self.call(DRIVE, &[d0, d1, h0, h1, speed, DRIVING_STYLE, 0]);
                }
                _ => {}
            }
        }
    }

    /// Keeps a crash on its line, so that it ends at its place in time. Its
    /// speed does that near the player; what is far from there stands still in
    /// the title, whatever speed it has, and then it is put on its line.
    unsafe fn steer(&self, a: &mut Actor, left_s: f64) {
        let [h0, h1] = a.me;
        let [x, y, z] = a.it.to;
        let to = if flies(&a.it) { a.it.to } else { [x, y, z + MIDDLE_M] };
        let should_be = on_way(a.from, to, 1.0 - left_s / a.it.for_s);
        // SAFETY: as `Cast::new`.
        unsafe {
            let mut at = self.where_is(a.me);
            a.held |= is_held(at, should_be);
            if a.held {
                at = should_be;
                let [p0, p1] = cells(at);
                self.call(SET_PLACE, &[h0, h1, p0, p1, 0, 0, 0, 0]);
            }
            if a.held || flies(&a.it) {
                let (heading, pitch) = along(a.from, to);
                let [r0, r1] = cells([pitch, 0.0, heading]);
                self.call(SET_ROTATION, &[h0, h1, r0, r1, 2, 0]);
            }
            self.set_velocity(a.me, velocity(at, to, left_s));
        }
    }

    unsafe fn set_velocity(&self, h: Handle, v: [f32; 3]) {
        let [v0, v1] = cells(v);
        // SAFETY: as `Cast::new`.
        unsafe { self.call(SET_VELOCITY, &[h[0], h[1], v0, v1]) };
    }

    unsafe fn where_is(&self, h: Handle) -> [f32; 3] {
        // SAFETY: as `Cast::new`.
        unsafe { self.title.entity_coords((h[0], h[1])) }
    }
}

// Places in `title::acting::ALL`.
const CALM: usize = 0;
const SET_GROUP: usize = 1;
const SET_RELATION: usize = 2;
const ACCURACY_OF: usize = 3;
const WANDER: usize = 4;
const FIGHT: usize = 5;
const USE_SPOT: usize = 6;
const AT_SPOT: usize = 7;
const DRIVE: usize = 8;
const ENGINE_ON: usize = 9;
const SET_VELOCITY: usize = 10;
const SET_PLACE: usize = 11;
const SET_ROTATION: usize = 12;
const EXPLODE: usize = 13;

unsafe fn find_model(title: Title, hash: u64, kind: u8) -> Option<u32> {
    let mut id = 0u32;
    // SAFETY: as `Cast::new`. What it returns belongs to the title for good.
    unsafe {
        let found =
            game!(title, making::FIND_MODEL, (u64, *mut u32, u8) -> usize)(hash, &mut id, 0);
        let is = |at: usize| ((at + MODEL_KIND) as *const u8).read_volatile() & 7;
        (found != 0 && is(found) == kind).then_some(id)
    }
}

unsafe fn request_model(title: Title, id: u32) -> u16 {
    // SAFETY: as `Cast::new`.
    unsafe { request(title, id, title.base + making::REQUEST_DEFAULTS, 0) }
}

/// Asks the title to load a model, or with `dressed` 1 the `outfit` for it.
unsafe fn request(title: Title, id: u32, outfit: usize, dressed: u8) -> u16 {
    let (mut word, none, mut rest) = (0u16, 0u32, Block::<32>::new());
    // SAFETY: as `Cast::new`, with the values of the title's own command.
    unsafe {
        game!(
            title,
            making::MODEL_REQUEST,
            (*mut u16, *const u32, usize, *const u32, u8, u8, u8, *mut u8)
        )(&mut word, &id, outfit, &none, 6, 1, dressed, rest.at(0));
    }
    word
}

unsafe fn release(title: Title, request: &mut u16) {
    if *request != 0 {
        // SAFETY: as `Cast::new`; it came from `request`.
        unsafe { game!(title, making::MODEL_RELEASE, (*mut u16))(request) };
        *request = 0;
    }
}

unsafe fn handle_of(title: Title, entity: usize) -> Handle {
    let mut h = [0u64; 2];
    // SAFETY: as `Cast::new`; the entity is there.
    unsafe { game!(title, making::TO_HANDLE, (usize, *mut Handle, i32))(entity, &mut h, 2) };
    h
}

/// 0 if the entity is no longer there.
unsafe fn entity_of(title: Title, h: Handle) -> usize {
    if h[0] == 0 {
        return 0;
    }
    // SAFETY: as `Cast::new`.
    unsafe { game!(title, making::FROM_HANDLE, (*const Handle) -> usize)(&h) }
}

/// A person in its outfit, which is loaded: without one the title draws nobody.
unsafe fn new_person(title: Title, id: u32, o: &mut Outfit, rows: [[f32; 4]; 4]) -> usize {
    let mut p = Block::<0x400>::new();
    let mut m = Block::<64>::new();
    m.put(0, rows);
    // SAFETY: as `Cast::new`, in the order and with the values of the title's
    // own command for a person in a vehicle.
    unsafe {
        game!(title, making::PERSON_PARAMS, (*mut u8, *const u32, *const u8))(
            p.at(0),
            &id,
            m.at(0),
        );
        p.put(0x00, 1u16);
        p.put(0x04, 7u32);
        p.put(0x08, 6u16);
        p.put(0x60, 0u8);
        p.put(0x64, 1u8);
        p.put(0x69, 1u8);
        p.put(0x54, o.words);
        let person = game!(title, making::PERSON_NEW, (*mut u8) -> usize)(p.at(0));
        if person != 0 {
            release(title, &mut o.request);
            game!(title, making::PERSON_DONE, (usize, i32, u8))(person, 0, 0);
        }
        // What the title has put into the block for us to let go of.
        let held = p.word(0x130);
        if held != 0 {
            let at = p.at(0x130) as usize;
            game!(title, making::REF_RELEASE, (usize, usize))(held, at);
            p.put(0x130, 0usize);
        }
        let object = p.word(0x110);
        if object != 0 {
            let table = (object as *const usize).read();
            let release = ((table + 0x10) as *const usize).read();
            transmute::<usize, unsafe extern "system-unwind" fn(usize)>(release)(object);
        }
        person
    }
}

/// A vehicle as the title's traffic makes them. It gets its physics some
/// frames later.
unsafe fn new_vehicle(title: Title, id: u32, rows: [[f32; 4]; 4]) -> usize {
    // The title reads the block for some seconds more, and nothing says when
    // it is done. It is never taken back: 2 KiB for each vehicle.
    let p = Box::leak(Box::new(Block::<0x800>::new()));
    // SAFETY: as `Cast::new`, with the values of the title's own command.
    unsafe {
        let at = p.at(0) as usize;
        game!(title, making::VEHICLE_PARAMS, (usize))(at);
        for (offset, v) in [(0x691, 1), (0x693, 0), (0x694, 0), (0x695, 1), (0x696, 1)] {
            p.put::<u8>(offset, v);
        }
        for (offset, v) in [(0x6c4, 0), (0x6c6, 1), (0x6d6, 0), (0x6d7, 0), (0x6e0, 6)] {
            p.put::<u8>(offset, v);
        }
        // The last one: there are no extra parts, which the title would read.
        for (offset, v) in [(0x9d, 0), (0x277, 1), (0x129, 0)] {
            p.put::<u8>(offset, v);
        }
        for (offset, v) in [(0x98, 0), (0xd8, 0), (0xdc, 0), (0x120, 0), (0x2d8, u32::MAX)] {
            p.put::<u32>(offset, v);
        }
        p.put(0x2dc, 0u32);
        p.put(0x6d8, 0f32);
        p.put(0x730, 0x10u16);
        p.put(0x630, id);
        p.put(0x634, 0x0000_0007_0000_0005u64);
        p.put(0x644, 6u16);
        p.put(0x650, rows);
        let counter = (title.base + making::VEHICLE_COUNTER) as *mut u32;
        let count = counter.read_volatile().wrapping_add(1);
        counter.write_volatile(count);
        p.put(0x2d0, count);
        let vehicle = game!(title, making::VEHICLE_NEW, (usize) -> usize)(at);
        let world = ((title.base + making::WORLD) as *const usize).read_volatile();
        if vehicle != 0 && world != 0 {
            game!(title, making::REGISTER, (usize, usize, usize, i32) -> u8)(
                world, vehicle, at, -1,
            );
        }
        vehicle
    }
}

unsafe fn delete_person(title: Title, h: Handle) {
    // SAFETY: as `Cast::new`.
    unsafe {
        let entity = entity_of(title, h);
        if entity != 0 {
            game!(title, making::PERSON_DELETE, (usize, u8))(entity, 0);
        }
    }
}

/// Where the functions for weapons find what the person carries; 0 is nowhere.
unsafe fn carried(title: Title, entity: usize) -> usize {
    // SAFETY: as `Cast::new`; the entity is there.
    unsafe {
        let id = ((entity + ENTITY_ID) as *const u32).read_volatile();
        match game!(title, making::INVENTORY, (u32) -> usize)(id) {
            0 => 0,
            all => all + 0x190,
        }
    }
}

/// As from a pickup. The rifle is there some frames later.
unsafe fn add_rifle(title: Title, entity: usize) {
    // SAFETY: as `Cast::new`; the entity is there.
    unsafe {
        let all = carried(title, entity);
        if all == 0 {
            return;
        }
        let (mut asked, mut done, mut number) = (Block::<0x88>::new(), Block::<0x70>::new(), 0u32);
        asked.put(0x64, RIFLE);
        asked.put(0x70, 0xbc93_f7c8u32);
        asked.put(0x74, 9999i32);
        asked.put(0x78, 0xa121_2100u32);
        game!(title, making::ADD_WEAPON, (usize, *mut u32, *mut u8, *mut u8))(
            all,
            &mut number,
            asked.at(0),
            done.at(0),
        );
    }
}

/// Takes the rifle into the hands, if it is there.
unsafe fn hold_rifle(title: Title, entity: usize, h: Handle) -> bool {
    // SAFETY: as `Cast::new`; the entity is there.
    unsafe {
        let all = carried(title, entity);
        if all == 0 {
            return false;
        }
        let (mut slot, mut mode) = (-1i32, -1i32);
        let find = game!(title, making::FIND_ITEM,
            (usize, *const u32, *mut i32, *mut i32) -> usize);
        let item = find(all, &RIFLE, &mut slot, &mut mode);
        if item == 0 {
            return false;
        }
        game!(title, making::WEAPONS_ON, (*const Handle, u64))(&h, 1);
        // The item's key: each half with its upper word first.
        let [a, b] = ((item + 0x20) as *const [u64; 2]).read_unaligned();
        let key = [(a >> 32) as u32, a as u32, (b >> 32) as u32, b as u32];
        game!(title, making::EQUIP, (usize, *const u32, i32, i32, u8, u8, i32))(
            entity,
            key.as_ptr(),
            0,
            0,
            0,
            1,
            0,
        );
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::title::acting;

    const PLANE: ActorParam = ActorParam {
        t: 10.0,
        for_s: 5.0,
        model: 1,
        driver: 0,
        pos: [100.0, 0.0, 200.0],
        heading_rad: 0.0,
        to: [0.0, 0.0, 100.0],
        speed: 0.0,
        does: does::CRASH,
        unused: 0,
    };

    fn near(a: &[f32], b: &[f32]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn the_places_in_the_list_of_commands_are_right() {
        let named = [
            (CALM, acting::CALM),
            (SET_GROUP, acting::SET_GROUP),
            (SET_RELATION, acting::SET_RELATION),
            (ACCURACY_OF, acting::ACCURACY),
            (WANDER, acting::WANDER),
            (FIGHT, acting::FIGHT),
            (USE_SPOT, acting::USE_SPOT),
            (AT_SPOT, acting::AT_SPOT),
            (DRIVE, acting::DRIVE),
            (ENGINE_ON, acting::ENGINE_ON),
            (SET_VELOCITY, acting::SET_VELOCITY),
            (SET_PLACE, acting::SET_PLACE),
            (SET_ROTATION, acting::SET_ROTATION),
            (EXPLODE, acting::EXPLODE),
        ];
        assert_eq!(named.len(), acting::ALL.len());
        for (at, command) in named {
            assert_eq!(acting::ALL[at].number, command.number);
        }
    }

    #[test]
    fn a_line_gives_the_direction_that_the_title_takes() {
        use std::f32::consts::{FRAC_PI_2, FRAC_PI_4};
        // Down along -X: a quarter turn to the left, the nose half down.
        let (heading, pitch) = along(PLANE.pos, PLANE.to);
        assert!(near(&[heading, pitch], &[FRAC_PI_2, -FRAC_PI_4]));
        let [right, forward, up, at] = rows(PLANE.pos, heading, pitch);
        let half = 0.5f32.sqrt();
        assert!(near(&right, &[0.0, 1.0, 0.0, 0.0]));
        assert!(near(&forward, &[-half, 0.0, -half, 0.0]));
        assert!(near(&up, &[-half, 0.0, half, 0.0]));
        assert_eq!(at[..3], PLANE.pos);
        assert!(near(&rows([0.0; 3], 0.0, 0.0)[1], &[0.0, 1.0, 0.0, 0.0]));
    }

    #[test]
    fn a_crash_is_there_in_time_from_wherever_it_is() {
        assert_eq!(velocity([0.0; 3], [10.0, -20.0, 5.0], 2.0), [5.0, -10.0, 2.5]);
        // Steered at any rate of frames it ends at its place.
        for step in [1.0 / 30.0, 1.0 / 144.0, 0.2] {
            let (mut at, mut t) = (PLANE.pos, 0.0);
            while t < PLANE.for_s {
                let v = velocity(at, PLANE.to, PLANE.for_s - t);
                at = [0, 1, 2].map(|i| at[i] + v[i] * f64::min(step, PLANE.for_s - t) as f32);
                t += step;
            }
            assert!([0, 1, 2].iter().all(|i| (at[*i] - PLANE.to[*i]).abs() < 0.5), "{at:?}");
        }
        // Never faster than anything flies.
        let v = velocity([0.0; 3], [3000.0, 4000.0, 0.0], 0.001);
        assert!(near(&v, &[180.0, 240.0, 0.0]));
    }

    #[test]
    fn a_crash_that_stands_still_is_put_on_its_line() {
        let should_be = |part| on_way(PLANE.pos, PLANE.to, part);
        assert_eq!([should_be(0.0), should_be(1.0)], [PLANE.pos, PLANE.to]);
        assert_eq!(should_be(0.5), [50.0, 0.0, 150.0]);
        assert_eq!([should_be(-1.0), should_be(2.0)], [PLANE.pos, PLANE.to]);
        // One frame late is not held; 3 m behind is.
        assert!(!is_held(should_be(0.0), should_be(0.015)));
        assert!(is_held(should_be(0.0), should_be(0.03)));
    }

    #[test]
    fn everybody_is_made_ahead_of_their_time_but_not_a_crash() {
        let stands = ActorParam { does: does::STAND, ..PLANE };
        let is_due = |a: &ActorParam, t| is_due(a, t, LEAD_S);
        assert!(!is_due(&PLANE, None) && !is_due(&PLANE, Some(9.9)) && is_due(&PLANE, Some(10.0)));
        assert!(!is_due(&stands, None) && !is_due(&stands, Some(7.9)));
        assert!(is_due(&stands, Some(8.0)));
        let first = ActorParam { t: 0.0, ..stands };
        assert!(is_due(&first, None));
        assert!(!is_due(&ActorParam { t: 0.0, ..PLANE }, None));
        assert!(flies(&PLANE) && !flies(&stands));
        assert!(!flies(&ActorParam { to: [0.0, 0.0, 195.0], ..PLANE }));
    }
}
