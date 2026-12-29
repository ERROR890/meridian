// SPDX-License-Identifier: GPL-3.0-only
//! The people and vehicles of the stand-in game: the functions that make and
//! delete them, and the commands that they get. Each call is checked as in
//! `main.rs`. What is still there at the end is an exit code of 8.
//!
//! A model is a vehicle if its hash lies in 0x2000..=0x2fff or is named with
//! `vehicles=` (hashes in hex, with commas between them). 0xdead is no model,
//! and every other one is a person. With vanish=1 the title takes a person
//! away by itself, half a second after it began to wander.

use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use runner_camera::title::{self, ScannedCommand, acting, making};

use crate::{
    Args, BASE, PLAYER_STATE, cells_to_vec, commit, given_scanned, option, stub, word, wrong,
};

/// So long after a request a model is there, and so many frames after they
/// were asked for physics, a weapon or an activity are.
const MODEL_S: Duration = Duration::from_millis(50);
const FRAMES: u32 = 3;
const VANISH_FRAMES: u32 = 30;
/// A vehicle that is made so high up is held there, as far away in the title.
const HELD_ABOVE_M: f32 = 50.0;

/// An outfit after the caller has asked for all of it.
const WHOLE_OUTFIT: [u8; 12] = [17, 17, 17, 17, 17, 17, 17, 17, 17, 17, 1, 17];
/// Requests for outfits have numbers from here on.
const OUTFITS: u16 = 0x1000;

/// What new vehicles have in their parameters, as a u64 at `KIND`.
const KIND: usize = 0x634;
const KIND_VALUE: u64 = 0x0000_0007_0000_0005;
const MATRIX: usize = 0x650;
/// What a caller has to change after the parameters are made: single bytes.
const VEHICLE_BYTES: [(usize, u8); 6] =
    [(0x691, 1), (0x696, 1), (0x6e0, 6), (0x6c6, 1), (0x695, 1), (0x277, 1)];

struct Model {
    hash: u64,
    vehicle: bool,
    archetype: usize,
    holds: u32,
    asked: Option<Instant>,
    /// The same for its outfits.
    outfit_holds: u32,
    outfit_asked: Option<Instant>,
}

struct Item {
    hash: u32,
    at: usize,
    from_frame: u32,
}

/// A person or a vehicle.
struct Thing {
    vehicle: bool,
    at: usize,
    id: u32,
    handle: [u64; 2],
    pos: [f32; 3],
    velocity: [f32; 3],
    /// It does not go on with its speed, as what is far from the player.
    held: bool,
    /// When `pos` was right.
    since: Instant,
    /// A person that is finished, or a vehicle that is in the world.
    ready: bool,
    /// The frame that brings the physics of a registered vehicle.
    physics: Option<u32>,
    params: usize,
    /// The place of its driver in `things`.
    driver: Option<usize>,
    inventory: usize,
    items: Vec<Item>,
    weapons_on: bool,
    armed: bool,
    group: u32,
    /// The frame from which it is at an activity.
    spot: Option<u32>,
    /// The frame in which the title takes it away.
    vanish: Option<u32>,
    wreck: bool,
    gone: bool,
}

struct Cast {
    models: Vec<Model>,
    things: Vec<Thing>,
    /// The person that is being made: its parameters, its model and place.
    begun: Option<(usize, u32, [f32; 3])>,
    /// References that the title handed out with new people.
    refs: Vec<usize>,
    /// Which group feels what for which other one.
    relations: Vec<(u32, u32, u32)>,
    vehicle_count: u32,
    fights: u32,
    dances: u32,
    drives: u32,
    wrecks: u32,
}

static CAST: Mutex<Cast> = Mutex::new(Cast {
    models: Vec::new(),
    things: Vec::new(),
    begun: None,
    refs: Vec::new(),
    relations: Vec::new(),
    vehicle_count: FIRST_COUNT,
    fights: 0,
    dances: 0,
    drives: 0,
    wrecks: 0,
});
const FIRST_COUNT: u32 = 100;
const LOCATION: u32 = 0x33;
const NEUTRAL: u32 = 3;
const HATE: u32 = 5;

fn cast() -> MutexGuard<'static, Cast> {
    if word(title::SCRIPTS_RUN).load(SeqCst) != 1 {
        wrong("people or vehicles outside of the scripts");
    }
    CAST.lock().unwrap()
}

fn frame_now() -> u32 {
    word(title::ENGINE_FRAME).load(SeqCst)
}

impl Cast {
    fn model(&mut self, id: u32) -> Option<&mut Model> {
        let found = (id as usize).checked_sub(0x100).and_then(|i| self.models.get_mut(i));
        if found.is_none() {
            wrong("a model that nobody has looked up");
        }
        found
    }

    fn is_loaded(&mut self, id: u32) -> bool {
        self.model(id)
            .is_some_and(|m| m.holds > 0 && m.asked.is_some_and(|a| a.elapsed() >= MODEL_S))
    }

    fn is_dressed(&mut self, id: u32) -> bool {
        let there = |a: Instant| a.elapsed() >= MODEL_S;
        self.model(id).is_some_and(|m| m.outfit_holds > 0 && m.outfit_asked.is_some_and(there))
    }

    /// A person or vehicle that is still there, by its address.
    fn at(&mut self, at: usize, vehicle: bool, what: &str) -> Option<&mut Thing> {
        let found = self.things.iter_mut().find(|t| t.at == at && !t.gone && t.vehicle == vehicle);
        if found.is_none() {
            wrong(what);
        }
        found
    }

    /// The same by the two cells of its handle, and only one that is ready.
    fn who(&mut self, cells: &[u64], vehicle: bool, c: &ScannedCommand) -> Option<&mut Thing> {
        let is =
            |t: &&mut Thing| t.handle == cells[..2] && !t.gone && t.vehicle == vehicle && t.ready;
        let found = self.things.iter_mut().find(is);
        if found.is_none() {
            wrong(c.name);
        }
        found
    }

    fn add(&mut self, vehicle: bool, pos: [f32; 3], params: usize) -> usize {
        let n = self.things.len() as u32 + 1;
        let (at, id) = (block(), if vehicle { 0xa_0000 } else { 0x6_0000 } + n);
        // SAFETY: inside the new block.
        unsafe { set(at + 0x9c, id) };
        self.things.push(Thing {
            vehicle,
            at,
            id,
            handle: [0x1000 + u64::from(n), 0x9000 + u64::from(n)],
            pos,
            velocity: [0.0; 3],
            held: vehicle && pos[2] > HELD_ABOVE_M,
            since: Instant::now(),
            ready: false,
            physics: None,
            params,
            driver: None,
            inventory: block(),
            items: vec![],
            weapons_on: false,
            armed: false,
            group: 0,
            spot: None,
            vanish: None,
            wreck: false,
            gone: false,
        });
        at
    }
}

impl Thing {
    /// Where it is now: it goes on with its velocity.
    fn place(&mut self) -> [f32; 3] {
        let s = self.since.elapsed().as_secs_f32();
        self.since = Instant::now();
        if !self.held {
            for (p, v) in self.pos.iter_mut().zip(self.velocity) {
                *p += v * s;
            }
        }
        self.pos
    }
}

/// Memory that the DLL may read. Nobody frees it.
#[repr(C, align(32))]
struct Block([u8; 0x200]);

fn block() -> usize {
    Box::into_raw(Box::new(Block([0; 0x200]))) as usize
}

unsafe fn get<T: Copy>(at: usize) -> T {
    // SAFETY: the caller's.
    unsafe { (at as *const T).read_unaligned() }
}

unsafe fn set<T>(at: usize, v: T) {
    // SAFETY: the caller's.
    unsafe { (at as *mut T).write_unaligned(v) }
}

fn is_finite(v: [f32; 3]) -> bool {
    v.iter().all(|f| f.is_finite())
}

/// The place in a matrix of right, forward, up and place, if it is upright or
/// tilted, but not bent.
unsafe fn place_in(matrix: usize) -> Option<[f32; 3]> {
    // SAFETY: the caller's.
    let rows: [[f32; 4]; 4] = unsafe { get(matrix) };
    let dot = |a: usize, b: usize| (0..3).map(|i| rows[a][i] * rows[b][i]).sum::<f32>();
    let good = (0..3).all(|a| {
        let square = (0..3).all(|b| (dot(a, b) - f32::from(u8::from(a == b))).abs() < 1e-3);
        square && rows[a][3] == 0.0
    });
    let place = [rows[3][0], rows[3][1], rows[3][2]];
    (good && is_finite(place)).then_some(place)
}

// ---- Models -----------------------------------------------------------------

fn is_vehicle(hash: u64) -> bool {
    let named = option("vehicles").unwrap_or_default();
    (0x2000..=0x2fff).contains(&hash)
        || named.split(',').any(|h| u64::from_str_radix(h, 16) == Ok(hash))
}

unsafe extern "system" fn find_model(hash: u64, id: *mut u32, mode: u8) -> usize {
    let mut c = cast();
    if mode != 0 {
        wrong("the mode of a model's search");
    }
    if hash == 0 || hash == 0xdead {
        return 0;
    }
    let i = c.models.iter().position(|m| m.hash == hash).unwrap_or_else(|| {
        let (vehicle, archetype) = (is_vehicle(hash), block());
        // Other bits stand beside the kind.
        // SAFETY: inside the new block.
        unsafe { set(archetype + 153, if vehicle { 5u8 } else { 6 } | 0x58) };
        c.models.push(Model {
            hash,
            vehicle,
            archetype,
            holds: 0,
            asked: None,
            outfit_holds: 0,
            outfit_asked: None,
        });
        c.models.len() - 1
    });
    // SAFETY: the caller's number.
    unsafe { id.write(0x100 + i as u32) };
    c.models[i].archetype
}

#[allow(clippy::too_many_arguments)]
unsafe extern "system" fn model_request(
    out: *mut u16,
    id: *const u32,
    outfit: usize,
    zero: *const u32,
    flags: u8,
    one: u8,
    whole: u8,
    extra: usize,
) {
    // SAFETY: the caller's words, and 12 bytes at `outfit`.
    unsafe {
        let dressed = outfit != BASE.load(SeqCst) + making::REQUEST_DEFAULTS;
        let good = (!dressed || get::<[u8; 12]>(outfit) == WHOLE_OUTFIT)
            && *zero == 0
            && (flags, one, whole) == (6, 1, u8::from(dressed))
            && extra.is_multiple_of(16)
            && get::<u128>(extra) == 0
            && *out == 0;
        if !good {
            wrong("a request for a model");
        }
        let id = *id;
        let mut c = cast();
        if dressed && !c.is_loaded(id) {
            wrong("an outfit for a model that is not there");
        }
        if let Some(m) = c.model(id) {
            let number = (id - 0x100 + 1) as u16;
            if dressed {
                m.outfit_holds += 1;
                m.outfit_asked.get_or_insert_with(Instant::now);
                *out = OUTFITS + number;
            } else {
                m.holds += 1;
                m.asked.get_or_insert_with(Instant::now);
                *out = number;
            }
        }
    }
}

unsafe extern "system" fn model_loaded(id: u32) -> u8 {
    u8::from(cast().is_loaded(id))
}

unsafe extern "system" fn model_release(request: *mut u16) {
    // SAFETY: the caller's word.
    let number = unsafe { request.replace(0) };
    let i = usize::from(number % OUTFITS);
    let mut c = cast();
    let holds = i
        .checked_sub(1)
        .and_then(|i| c.models.get_mut(i))
        .map(|m| if number > OUTFITS { &mut m.outfit_holds } else { &mut m.holds });
    match holds.filter(|h| **h > 0) {
        Some(h) => *h -= 1,
        None => wrong("the end of a request for a model"),
    }
}

// ---- People -----------------------------------------------------------------

unsafe extern "system" fn person_params(params: usize, id: *const u32, matrix: usize) {
    // SAFETY: the caller's block and matrix.
    unsafe {
        let place = place_in(matrix);
        if !params.is_multiple_of(16) || !matrix.is_multiple_of(32) || place.is_none() {
            wrong("the parameters of a person");
        }
        // The caller has to write its own after this.
        set(params, u16::MAX);
        set(params + 0x04, u32::MAX);
        set(params + 0x08, u16::MAX);
        set(params + 0x60, 1u8);
        set(params + 0x64, 0u8);
        set(params + 0x69, 0u8);
        cast().begun = Some((params, *id, place.unwrap_or_default()));
    }
}

unsafe extern "system" fn outfit_pick(out: usize, id: u32, zero: usize) {
    if !cast().is_loaded(id) || zero != 0 {
        wrong("the choice of an outfit");
    }
    let mut outfit = WHOLE_OUTFIT;
    outfit[10] = 0;
    // SAFETY: the caller's 12 bytes.
    unsafe { set(out, outfit) };
}

unsafe extern "system" fn outfit_loaded(id: u32, outfit: usize, zero: u32) -> u8 {
    let mut c = cast();
    // SAFETY: the caller's 12 bytes.
    if unsafe { get::<[u8; 12]>(outfit) } != WHOLE_OUTFIT || zero != 0 {
        wrong("the question for an outfit");
    }
    u8::from(c.is_dressed(id))
}

unsafe extern "system" fn person_new(params: usize) -> usize {
    let mut c = cast();
    let Some((_, id, place)) = c.begun.take().filter(|b| b.0 == params) else {
        wrong("a person without parameters");
        return 0;
    };
    // SAFETY: the caller's block.
    let good = unsafe {
        get::<u16>(params) == 1
            && get::<u32>(params + 0x04) == 7
            && get::<u16>(params + 0x08) == 6
            && [0x60, 0x64, 0x69].map(|o| get::<u8>(params + o)) == [0, 1, 1]
            && get::<[u8; 12]>(params + 0x54) == WHOLE_OUTFIT
    };
    let person = c.model(id).is_some_and(|m| !m.vehicle);
    if !good || !person || !c.is_dressed(id) || !c.is_loaded(id) {
        wrong("a new person");
        return 0;
    }
    let reference = block();
    c.refs.push(reference);
    // SAFETY: the caller's block.
    unsafe { set(params + 0x130, reference) };
    c.add(false, place, params)
}

unsafe extern "system" fn person_done(at: usize, a: i32, b: u8) {
    let mut c = cast();
    if (a, b) != (0, 0) {
        wrong("the end of a new person");
    }
    if let Some(t) = c.at(at, false, "the end of a new person") {
        t.ready = true;
    }
}

unsafe extern "system" fn ref_release(reference: usize, at: usize) {
    let mut c = cast();
    // SAFETY: the caller's word.
    let same = unsafe { get::<usize>(at) } == reference;
    match c.refs.iter().position(|r| *r == reference && same) {
        Some(i) => {
            c.refs.swap_remove(i);
        }
        None => wrong("a reference that was not handed out"),
    }
}

// ---- Vehicles ---------------------------------------------------------------

unsafe extern "system" fn vehicle_params(params: usize) {
    drop(cast());
    if !params.is_multiple_of(32) {
        wrong("the parameters of a vehicle");
    }
    // As the title's own constructor leaves it: with data that is not there.
    // SAFETY: the caller's block.
    unsafe { set(params + 0x129, 1u8) };
}

unsafe extern "system" fn vehicle_new(params: usize) -> usize {
    let mut c = cast();
    c.vehicle_count += 1;
    // SAFETY: the caller's block.
    let (id, place, good) = unsafe {
        let good = get::<u64>(params + KIND) == KIND_VALUE
            && get::<u16>(params + 0x644) == 6
            && get::<u8>(params + 0x129) == 0
            && get::<u16>(params + 0x730) == 0x10
            && get::<u32>(params + 0x2d8) == u32::MAX
            && VEHICLE_BYTES.iter().all(|(o, v)| get::<u8>(params + o) == *v);
        (get::<u32>(params + 0x630), place_in(params + MATRIX), good)
    };
    // SAFETY: as above.
    let count = unsafe { get::<u32>(params + 0x2d0) };
    if (count, count) != (c.vehicle_count, word(making::VEHICLE_COUNTER).load(SeqCst)) {
        wrong("the count of the vehicles");
    }
    let is = c.model(id).is_some_and(|m| m.vehicle) && c.is_loaded(id);
    let Some(place) = place.filter(|_| good && is) else {
        wrong("a new vehicle");
        return 0;
    };
    c.add(true, place, params)
}

unsafe extern "system" fn register(world: usize, at: usize, params: usize, slot: i32) -> u8 {
    let mut c = cast();
    // SAFETY: committed in `lay_out`.
    let is_world = world == unsafe { get::<usize>(BASE.load(SeqCst) + making::WORLD) };
    let Some(t) = c.at(at, true, "a vehicle for the world") else { return 0 };
    if !is_world || slot != -1 || t.params != params || t.physics.is_some() || t.ready {
        wrong("a vehicle for the world");
        return 0;
    }
    t.physics = Some(frame_now() + FRAMES);
    1
}

unsafe extern "system" fn world_add(at: usize, location: u32, a: u8, b: u8) -> u64 {
    let mut c = cast();
    let here = location == LOCATION && (a, b) == (0, 0);
    if let Some(t) = c.at(at, true, "a vehicle in the world") {
        // SAFETY: inside its block.
        if !here || t.ready || unsafe { get::<usize>(at + 0x38) } == 0 {
            wrong("a vehicle in the world");
        }
        t.ready = true;
    }
    1
}

unsafe extern "system" fn wake(at: usize, physics: usize) {
    let mut c = cast();
    let ready = c.at(at, true, "the waking of a vehicle").is_some_and(|t| t.ready);
    if !ready || physics != BASE.load(SeqCst) + making::PHYSICS {
        wrong("the waking of a vehicle");
    }
}

unsafe extern "system" fn seat(person: usize, vehicle: usize, any: u8, number: u32) {
    let mut c = cast();
    let ready = c.at(person, false, "who takes a seat").is_some_and(|t| t.ready);
    let who = c.things.iter().position(|t| t.at == person);
    if let Some(v) = c.at(vehicle, true, "the vehicle of a seat") {
        if !ready || !v.ready || v.driver.is_some() || (any, number) != (0, 0) {
            wrong("a seat");
        }
        v.driver = who;
    }
}

// ---- Both -------------------------------------------------------------------

unsafe extern "system" fn person_delete(at: usize, zero: u8) {
    if zero != 0 {
        wrong("the deletion of a person");
    }
    if let Some(t) = cast().at(at, false, "the deletion of a person") {
        t.gone = true;
    }
}

unsafe extern "system" fn vehicle_delete(at: usize, zero: u32) {
    if zero != 0 {
        wrong("the deletion of a vehicle");
    }
    if let Some(t) = cast().at(at, true, "the deletion of a vehicle") {
        t.gone = true;
    }
}

unsafe extern "system" fn to_handle(at: usize, out: *mut [u64; 2], mode: i32) {
    let c = cast();
    match c.things.iter().find(|t| t.at == at && !t.gone) {
        // SAFETY: the caller's two cells.
        Some(t) if mode == 2 => unsafe { out.write(t.handle) },
        _ => wrong("the handle of a person or vehicle"),
    }
}

unsafe extern "system" fn from_handle(handle: *const [u64; 2]) -> usize {
    // SAFETY: the caller's two cells.
    let handle = unsafe { handle.read() };
    cast().things.iter().find(|t| t.handle == handle && !t.gone).map_or(0, |t| t.at)
}

/// Where one of them is; none if the cells are nobody's.
pub fn place_of(cells: &[u64]) -> Option<[f32; 3]> {
    cast().things.iter_mut().find(|t| t.handle == cells[..2] && !t.gone).map(Thing::place)
}

// ---- Weapons ----------------------------------------------------------------

unsafe extern "system" fn inventory(id: u32) -> usize {
    let c = cast();
    c.things.iter().find(|t| t.id == id && !t.gone && !t.vehicle).map_or(0, |t| t.inventory)
}

/// Whose inventory has its query at `at`.
fn owner(c: &mut Cast, at: usize) -> Option<&mut Thing> {
    let found = c.things.iter_mut().find(|t| t.inventory + 0x190 == at && !t.gone && t.ready);
    if found.is_none() {
        wrong("an inventory");
    }
    found
}

unsafe extern "system" fn add_weapon(at: usize, txn: *mut u32, request: usize, back: usize) {
    let mut c = cast();
    // SAFETY: the caller's word and its 0x88 bytes.
    unsafe {
        let hash = get::<u32>(request + 0x64);
        let good = hash != 0
            && get::<u32>(request + 0x70) == 0xbc93_f7c8
            && get::<i32>(request + 0x74) > 0
            && get::<u32>(request + 0x78) == 0xa121_2100
            && back != 0
            && *txn == 0;
        if !good {
            wrong("a new weapon");
        }
        let Some(t) = owner(&mut c, at) else { return };
        let item = block();
        set(item + 0x20, [0x1111_2222_0000_0000 + u64::from(t.id), 0x3333_4444_5555_6666]);
        t.items.push(Item { hash, at: item, from_frame: frame_now() + FRAMES });
        *txn = t.items.len() as u32;
    }
}

unsafe extern "system" fn find_item(
    at: usize,
    hash: *const u32,
    slot: *mut i32,
    mode: *mut i32,
) -> usize {
    let mut c = cast();
    // SAFETY: the caller's words.
    let (hash, slot, mode) = unsafe { (*hash, *slot, *mode) };
    if (slot, mode) != (-1, -1) {
        wrong("the search for a weapon");
    }
    let Some(t) = owner(&mut c, at) else { return 0 };
    let now = frame_now();
    t.items.iter().find(|i| i.hash == hash && i.from_frame <= now).map_or(0, |i| i.at)
}

unsafe extern "system" fn weapons_on(handle: *const [u64; 2], on: u64) {
    // SAFETY: the caller's two cells.
    let handle = unsafe { handle.read() };
    let mut c = cast();
    match c.things.iter_mut().find(|t| t.handle == handle && !t.gone && !t.vehicle) {
        Some(t) if on == 1 => t.weapons_on = true,
        _ => wrong("the use of weapons"),
    }
}

unsafe extern "system" fn equip(
    at: usize,
    key: *const [u32; 4],
    a: i32,
    slot: i32,
    instant: u8,
    force: u8,
    mode: i32,
) {
    let mut c = cast();
    // SAFETY: the caller's four words.
    let [h0, l0, h1, l1] = unsafe { key.read() }.map(u64::from);
    let key = [(h0 << 32) | l0, (h1 << 32) | l1];
    let Some(t) = c.at(at, false, "a weapon in the hand") else { return };
    // SAFETY: inside the item's block.
    let has = t.items.iter().any(|i| unsafe { get::<[u64; 2]>(i.at + 0x20) } == key);
    if !has || !t.weapons_on || (a, slot, instant, force, mode) != (0, 0, 0, 1, 0) {
        wrong("a weapon in the hand");
    }
    t.armed = true;
}

// ---- The commands -----------------------------------------------------------

fn float(cell: u64) -> f32 {
    f32::from_bits(cell as u32)
}

unsafe extern "system" fn calm(a: *mut Args) {
    // SAFETY: as `given_scanned`, also below.
    let c = unsafe { given_scanned(a, &acting::CALM) };
    if c[2] > 1 {
        wrong(acting::CALM.name);
    }
    cast().who(c, false, &acting::CALM);
}

unsafe extern "system" fn set_group(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::SET_GROUP) };
    if c[2] == 0 || c[2] > u64::from(u32::MAX) {
        wrong(acting::SET_GROUP.name);
    }
    if let Some(t) = cast().who(c, false, &acting::SET_GROUP) {
        t.group = c[2] as u32;
    }
}

unsafe extern "system" fn set_relation(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::SET_RELATION) };
    let [level, from, to] = [c[0], c[1], c[2]].map(|v| v as u32);
    if ![NEUTRAL, HATE].contains(&level) || from == 0 || to == 0 {
        wrong(acting::SET_RELATION.name);
    }
    let mut cast = cast();
    cast.relations.retain(|r| (r.1, r.2) != (from, to));
    cast.relations.push((level, from, to));
}

unsafe extern "system" fn accuracy(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::ACCURACY) };
    if c[2] > 100 {
        wrong(acting::ACCURACY.name);
    }
    cast().who(c, false, &acting::ACCURACY);
}

unsafe extern "system" fn wander(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::WANDER) };
    if !float(c[2]).is_finite() {
        wrong(acting::WANDER.name);
    }
    if let Some(t) = cast().who(c, false, &acting::WANDER)
        && option("vanish").as_deref() == Some("1")
    {
        t.vanish = Some(frame_now() + VANISH_FRAMES);
    }
}

unsafe extern "system" fn fight(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::FIGHT) };
    let good = is_finite(cells_to_vec(&c[2..4]))
        && float(c[4]) > 0.0
        && c[5] as i32 == -1
        && c[6..10] == [0; 4];
    let mut cast = cast();
    let group = cast.who(c, false, &acting::FIGHT).map_or(0, |t| t.group);
    let hates = cast.relations.iter().any(|r| (r.0, r.1) == (HATE, group));
    if !good || !hates {
        wrong(acting::FIGHT.name);
    }
    cast.fights += 1;
}

unsafe extern "system" fn use_spot(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::USE_SPOT) };
    let good = is_finite(cells_to_vec(&c[2..4]))
        && float(c[4]) > 0.0
        && c[5] as i32 >= -1
        && c[6..10].iter().all(|f| *f <= 1);
    if !good {
        wrong(acting::USE_SPOT.name);
    }
    let mut cast = cast();
    if let Some(t) = cast.who(c, false, &acting::USE_SPOT) {
        t.spot = Some(frame_now() + FRAMES);
        cast.dances += 1;
    }
}

unsafe extern "system" fn at_spot(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::AT_SPOT) };
    if c[2] > 1 {
        wrong(acting::AT_SPOT.name);
    }
    let at = cast().who(c, false, &acting::AT_SPOT).and_then(|t| t.spot);
    // SAFETY: a cell for the answer.
    unsafe { *(*a).ret = u64::from(at.is_some_and(|f| f <= frame_now())) };
}

unsafe extern "system" fn drive(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::DRIVE) };
    let mut cast = cast();
    let person = cast.who(c, false, &acting::DRIVE).map(|t| t.at);
    let driver = cast.who(&c[2..], true, &acting::DRIVE).and_then(|v| v.driver);
    let sits = driver.is_some_and(|d| Some(cast.things[d].at) == person);
    if !sits || !(0.0..=100.0).contains(&float(c[4])) || c[6] > 1 {
        wrong(acting::DRIVE.name);
    }
    cast.drives += 1;
}

unsafe extern "system" fn engine_on(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::ENGINE_ON) };
    if c[2..5].iter().any(|f| *f > 1) {
        wrong(acting::ENGINE_ON.name);
    }
    cast().who(c, true, &acting::ENGINE_ON);
}

unsafe extern "system" fn set_velocity(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::SET_VELOCITY) };
    let v = cells_to_vec(&c[2..4]);
    if !is_finite(v) {
        wrong(acting::SET_VELOCITY.name);
    }
    if let Some(t) = cast().who(c, true, &acting::SET_VELOCITY) {
        t.place();
        t.velocity = v;
    }
}

unsafe extern "system" fn set_place(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::SET_PLACE) };
    let at = cells_to_vec(&c[2..4]);
    if !is_finite(at) || c[4..8].iter().any(|v| *v != 0) {
        wrong(acting::SET_PLACE.name);
    }
    if let Some(t) = cast().who(c, true, &acting::SET_PLACE) {
        t.place();
        t.pos = at;
    }
}

unsafe extern "system" fn set_rotation(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::SET_ROTATION) };
    let turn = cells_to_vec(&c[2..4]);
    // In radians.
    if !is_finite(turn) || turn.iter().any(|v| v.abs() > 6.3) || c[4] != 2 || c[5] > 1 {
        wrong(acting::SET_ROTATION.name);
    }
    cast().who(c, true, &acting::SET_ROTATION);
}

unsafe extern "system" fn explode(a: *mut Args) {
    let c = unsafe { given_scanned(a, &acting::EXPLODE) };
    if c[2] > 1 || c[3] > 1 {
        wrong(acting::EXPLODE.name);
    }
    if !PLAYER_STATE.lock().unwrap().invincible {
        wrong("a vehicle explodes while the player can die");
    }
    let mut cast = cast();
    let Some(t) = cast.who(c, true, &acting::EXPLODE) else { return };
    if std::mem::replace(&mut t.wreck, true) {
        wrong("a wreck explodes again");
    }
    let [x, y, z] = t.place();
    t.velocity = [0.0; 3];
    cast.wrecks += 1;
    println!("wreck {x} {y} {z}");
}

// ---- For the rest of the stand-in -------------------------------------------

pub const COMMANDS: [(ScannedCommand, unsafe extern "system" fn(*mut Args)); acting::ALL.len()] = [
    (acting::CALM, calm),
    (acting::SET_GROUP, set_group),
    (acting::SET_RELATION, set_relation),
    (acting::ACCURACY, accuracy),
    (acting::WANDER, wander),
    (acting::FIGHT, fight),
    (acting::USE_SPOT, use_spot),
    (acting::AT_SPOT, at_spot),
    (acting::DRIVE, drive),
    (acting::ENGINE_ON, engine_on),
    (acting::SET_VELOCITY, set_velocity),
    (acting::SET_PLACE, set_place),
    (acting::SET_ROTATION, set_rotation),
    (acting::EXPLODE, explode),
];

/// Puts the functions and their words into the image.
///
/// # Safety
/// `base` is the reserved image.
pub unsafe fn lay_out(base: usize) {
    let functions: [(usize, *const ()); making::ALL.len()] = [
        (making::FIND_MODEL, find_model as *const ()),
        (making::MODEL_LOADED, model_loaded as *const ()),
        (making::MODEL_REQUEST, model_request as *const ()),
        (making::MODEL_RELEASE, model_release as *const ()),
        (making::PERSON_PARAMS, person_params as *const ()),
        (making::PERSON_NEW, person_new as *const ()),
        (making::PERSON_DONE, person_done as *const ()),
        (making::REF_RELEASE, ref_release as *const ()),
        (making::OUTFIT_PICK, outfit_pick as *const ()),
        (making::OUTFIT_LOADED, outfit_loaded as *const ()),
        (making::VEHICLE_PARAMS, vehicle_params as *const ()),
        (making::VEHICLE_NEW, vehicle_new as *const ()),
        (making::REGISTER, register as *const ()),
        (making::WORLD_ADD, world_add as *const ()),
        (making::WAKE, wake as *const ()),
        (making::SEAT, seat as *const ()),
        (making::PERSON_DELETE, person_delete as *const ()),
        (making::VEHICLE_DELETE, vehicle_delete as *const ()),
        (making::TO_HANDLE, to_handle as *const ()),
        (making::FROM_HANDLE, from_handle as *const ()),
        (making::INVENTORY, inventory as *const ()),
        (making::ADD_WEAPON, add_weapon as *const ()),
        (making::FIND_ITEM, find_item as *const ()),
        (making::WEAPONS_ON, weapons_on as *const ()),
        (making::EQUIP, equip as *const ()),
    ];
    // SAFETY: inside the image, written only where it was committed.
    unsafe {
        for (rva, to) in functions {
            stub(base, rva, to as usize, 0);
        }
        for rva in making::DATA {
            commit(base, rva, 16);
        }
        set(base + making::VEHICLE_COUNTER, FIRST_COUNT);
        set(base + making::DEFAULT_LOCATION, LOCATION);
        set(base + making::WORLD, block());
    }
}

/// Between two frames, while no script runs: new vehicles get their physics.
pub fn frame(now: u32) {
    for t in CAST.lock().unwrap().things.iter_mut().filter(|t| !t.gone) {
        if t.physics.is_some_and(|f| f <= now) {
            t.physics = None;
            // The title still has the address of the parameters.
            // SAFETY: as long as the DLL keeps them, which is what is looked at.
            if unsafe { get::<u64>(t.params + KIND) } != KIND_VALUE {
                wrong("the parameters of a vehicle were not kept");
            }
            // SAFETY: inside its block.
            unsafe { set(t.at + 0x38, 1usize) };
        }
        t.gone = t.vanish.is_some_and(|f| f <= now);
    }
}

/// The end of the line `scene_summary`.
pub fn summary() -> String {
    let c = CAST.lock().unwrap();
    let count = |is: fn(&&Thing) -> bool| c.things.iter().filter(is).count();
    format!(
        "people={} vehicles={} armed={} fights={} dances={} drives={} wrecks={}",
        count(|t| !t.vehicle),
        count(|t| t.vehicle),
        count(|t| t.armed),
        c.fights,
        c.dances,
        c.drives,
        c.wrecks
    )
}

/// Everything that was made is deleted, and nothing is held or hated any more.
pub fn is_back() -> bool {
    let c = CAST.lock().unwrap();
    let left = [
        ("people or vehicles", c.things.iter().filter(|t| !t.gone).count()),
        ("requests for models", c.models.iter().filter(|m| m.holds > 0).count()),
        ("requests for outfits", c.models.iter().filter(|m| m.outfit_holds > 0).count()),
        ("references", c.refs.len()),
        ("groups at war", c.relations.iter().filter(|r| r.0 != NEUTRAL).count()),
    ];
    for (what, n) in left.iter().filter(|l| l.1 > 0) {
        eprintln!("left behind: {n} {what}");
    }
    left.iter().all(|l| l.1 == 0)
}
