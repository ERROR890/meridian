// SPDX-License-Identifier: GPL-3.0-only
//! One flight: start the build, press through its start screens, wait for the
//! world, look from outside, fly and capture the route, close the game,
//! judge. It stops at the first failed check, but it always ends the capture,
//! gives the camera back and asks the game to close. A recording goes the
//! same way; only its middle part is in [`super::record`].

use std::cell::Cell;
use std::io::Read;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::SeqCst;
use std::time::{Duration, Instant};

use super::capture::Capture;
use super::game::{self, Game, Image, Module, Section, Target};
use super::record::Recording;
use super::result::{Report, Status};
use super::start_screens::{Desktop, Front, Presses, World, own_in_front};
use super::{Progress, evidence, look};
use crate::flight::{Phase, Plan, TIMING, TRIES, Timing};
use crate::judge::{self, Asked};
use crate::log::Log;
use crate::ready::{State, Waiting};
use crate::route::{ClockChangeParam, Light, Route, Sample};
use crate::shared::{
    ActorParam, ExplosionParam, MAGIC, MODE_RECORD, MODE_ROUTE, MODE_TRACK, Shared, StartParams,
    WeatherChangeParam, ZoneParams,
    fault, start_answer,
};
use crate::title::weather_text;
use crate::track::{Track, Traffic, WeatherChange, Zone};

/// The DLL's own limits add up to 20 s, and its `stop` gives up after 30 s.
const STOP_ANSWER: Duration = Duration::from_secs(35);
/// More lines than this about the wait for the world are not written.
const MAX_READY_NOTES: usize = 40;
/// PresentMon refuses a capture right away if it does.
const CAPTURE_STARTS_S: f64 = 1.5;

/// How long everything outside of the DLL takes. The tests use shorter times.
#[derive(Clone, Copy, Debug)]
pub struct Times {
    /// The first key press after the start of the game, and the time between
    /// two of them.
    pub press_s: (f64, f64),
    /// The world must run steadily for so long before the DLL is loaded.
    pub world_steady_s: f64,
    /// Non-compiling time limit until the world runs.
    pub world_limit_s: f64,
    /// Total wall-clock limit until the world runs (also while compiling).
    pub world_hard_limit_s: f64,
    /// Window over which process CPU usage is measured to detect compilation.
    pub compile_window_s: f64,
    /// The share of all logical processors above which the game compiles shaders.
    pub compile_share: f64,
    /// A count that has not risen for so long no longer counts as compiling.
    pub count_still_s: f64,
    /// The same for a count of pipelines left that has not fallen.
    pub held_still_s: f64,
    /// How often to emit a `loading` progress line while compiling shaders.
    pub compile_report_s: f64,
    /// The limits for the end of loading (see [`crate::ready`]) and for the
    /// steady frames at the start of the route.
    pub ready_limit_s: f64,
    pub steady_limit_s: f64,
    /// After the camera was given back.
    pub play_s: f64,
    pub close_limit_s: f64,
    /// Windows needs a moment to write down a crash.
    pub crash_note_s: f64,
    pub heartbeat_ms: u64,
    /// The shortest and the longest recording.
    pub recording_s: (f64, f64),
    /// After the window has failed, a recording can be saved for so long.
    pub save_limit_s: f64,
    pub timing: Timing,
}

pub const TIMES: Times = Times {
    press_s: (25.0, 12.0),
    world_steady_s: 10.0,
    world_limit_s: 900.0,
    world_hard_limit_s: 10_800.0,
    compile_window_s: 5.0,
    compile_share: 0.5,
    // In a run of 20 min with a warm cache the longest pause was 15 s.
    count_still_s: 30.0,
    // In a start without a cache the longest pause was 95 s.
    held_still_s: 180.0,
    compile_report_s: 60.0,
    ready_limit_s: 180.0,
    steady_limit_s: 300.0,
    play_s: 2.0,
    close_limit_s: 60.0,
    crash_note_s: 2.0,
    heartbeat_ms: 10_000,
    recording_s: crate::recorder::LIMITS_S,
    save_limit_s: 120.0,
    timing: TIMING,
};

/// What is done once the world is ready.
pub enum Task<'a> {
    Fly {
        route: &'a Route,
        presentmon: &'a Path,
        mangohud: Option<&'a Path>,
        /// The name of PresentMon's trace session.
        session: &'a str,
    },
    Track {
        track: &'a Track,
        presentmon: &'a Path,
        mangohud: Option<&'a Path>,
        /// The name of PresentMon's trace session.
        session: &'a str,
    },
    Record(Recording<'a>),
}

impl Task<'_> {
    fn light(&self) -> Option<&Light> {
        match self {
            Task::Fly { route, .. } => Some(&route.light),
            Task::Track { .. } => None,
            Task::Record(r) => Some(r.light),
        }
    }
}

pub struct Job<'a> {
    pub target: &'a Target,
    pub task: Task<'a>,
    pub dll: &'a Path,
    pub out: &'a Path,
    pub times: Times,
    /// The caller wants an early end.
    pub stop: &'a AtomicBool,
    pub desktop: &'a dyn Desktop,
    pub progress: &'a dyn Fn(Progress),
    pub note: &'a dyn Fn(&str),
}

/// Why a flight was left early.
pub(super) enum Stop {
    Failed(String),
    /// By the caller.
    Asked,
    /// The game ended before we asked it to.
    Ended(u32),
}

/// Flies and measures. Fills in the report and answers with the exit code.
pub fn run(job: &Job, report: &mut Report) -> i32 {
    // The DLL's functions and the path of its log need nothing from the game.
    // An older DLL without all four functions, or a path that is too long,
    // used to fail the flight only after the game had loaded for minutes.
    let started = game::exports_all(job.dll).and_then(|exports| {
        params(&job.task, 0, 0, &job.times, &job.out.join(CAMERA_LOG))?;
        Ok((exports, Game::start(job.target, job.out)?))
    });
    let (exports, game) = match started {
        Ok(started) => started,
        Err(e) => {
            (report.status, report.reason) = (Status::Failed, Some(e));
            return 2;
        }
    };
    let mut r = Run {
        job,
        game,
        exports,
        begun: Instant::now(),
        flown: 0.0,
        dll: None,
        modules: vec![],
        section: None,
        capture: None,
        mangohud_clock: None,
        phase: Cell::new("starting"),
        front: Cell::new((None, Front::Other)),
        zone_ctx: None,
        active_zone: None,
        zone_failures: vec![],
        obeys: false,
        saved: vec![],
        lost_s: None,
    };
    r.enter("starting", &format!("process {} started", r.game.pid));
    let done = r.fly();
    r.finish(done, report)
}

pub(super) struct Run<'a> {
    pub(super) job: &'a Job<'a>,
    pub(super) game: Game,
    /// Where the DLL's functions are, from its start: `start`, `stop`,
    /// `begin_zone`, `end_zone`.
    exports: [u64; 4],
    pub(super) begun: Instant,
    /// How much of the route is flown, for the caller: from 0 to 1.
    pub(super) flown: f64,
    /// Where our DLL is loaded.
    pub(super) dll: Option<Module>,
    pub(super) modules: Vec<Module>,
    pub(super) section: Option<Section>,
    pub(super) capture: Option<Capture>,
    pub(super) mangohud_clock: Option<(i64, i64)>,
    /// The last phase that the caller was told.
    phase: Cell<&'static str>,
    /// What was in front before the route, and when that was looked at.
    front: Cell<(Option<Instant>, Front)>,
    /// `(zone_1based, total_zones, zone_name)` during a track run.
    zone_ctx: Option<(usize, usize, String)>,
    /// 0-based index of the zone currently running or last started.
    pub(super) active_zone: Option<usize>,
    /// Runtime failures for zones (0-based index, reason).
    pub(super) zone_failures: Vec<(usize, String)>,
    /// The recorder obeys its commands now. Before and after that they are
    /// refused.
    pub(super) obeys: bool,
    /// The route files of a recording.
    pub(super) saved: Vec<String>,
    /// The length of a recording that was not saved.
    pub(super) lost_s: Option<f64>,
}

/// What the build printed since the last call. What was read before an error
/// is not lost.
fn news(printed: &mut Option<std::fs::File>) -> Vec<u8> {
    let mut news = vec![];
    if let Some(printed) = printed {
        let _ = printed.read_to_end(&mut news);
    }
    news
}

impl Run<'_> {
    fn at_s(&self) -> f64 {
        self.begun.elapsed().as_secs_f64()
    }

    pub(super) fn note(&self, text: &str) {
        (self.job.note)(&format!("[{:6.1} s] {text}", self.at_s()));
    }

    fn emit_progress(&self, phase: &'static str, progress: f64, text: &str) {
        let (zone, zones, zone_name) = match &self.zone_ctx {
            Some((z, n, name)) => (Some(*z), Some(*n), Some(name.as_str())),
            None => (None, None, None),
        };
        (self.job.progress)(Progress {
            phase,
            progress,
            text,
            zone,
            zones,
            zone_name,
            ..Progress::default()
        });
    }

    /// A new phase, or news within one, for the caller and the report.
    pub(super) fn enter(&self, phase: &'static str, text: &str) {
        self.note(text);
        self.phase.set(phase);
        self.emit_progress(phase, self.flown, text);
    }

    /// A command that changes nothing.
    pub(super) fn refuse(&self, phase: &'static str, said: &str, why: &str) {
        self.note(&format!("refused: {said}: {why}"));
        let (progress, text) = (self.flown, "a command was refused");
        let error = Some(why);
        (self.job.progress)(Progress { phase, progress, text, error, ..Progress::default() });
    }

    /// Outside of the recorder's own loop every command is refused.
    pub(super) fn refuse_lines(&self) {
        if let (Task::Record(rec), false) = (&self.job.task, self.obeys) {
            for line in rec.take_lines() {
                self.refuse(self.phase.get(), line.trim(), "the camera can't be flown now");
            }
        }
    }

    /// Between two looks at anything: a short pause, and out if the game has
    /// ended or the caller wants an end.
    pub(super) fn tick(&mut self) -> Result<(), Stop> {
        self.refuse_lines();
        if let Some(code) = self.game.ended() {
            return Err(Stop::Ended(code));
        }
        if self.job.stop.load(SeqCst) {
            return Err(Stop::Asked);
        }
        std::thread::sleep(Duration::from_millis(10));
        Ok(())
    }

    fn idle(&mut self, seconds: f64) -> Result<(), Stop> {
        let from = Instant::now();
        while from.elapsed().as_secs_f64() < seconds {
            self.tick()?;
        }
        Ok(())
    }

    /// An error while the game was ending is the ending, not a failed check.
    fn good<T>(&mut self, r: Result<T, String>) -> Result<T, Stop> {
        r.map_err(|e| {
            for _ in 0..30 {
                if let Some(code) = self.game.ended() {
                    return Stop::Ended(code);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            Stop::Failed(e)
        })
    }

    /// Before the route, once a second: if another window of the game itself
    /// has the focus, its main window gets it. Other programs keep theirs.
    fn keep_front(&self) {
        let (looked, last) = self.front.get();
        if looked.is_some_and(|l| l.elapsed() < Duration::from_secs(1)) {
            return;
        }
        let front = self.job.desktop.front(&self.game);
        self.front.set((Some(Instant::now()), front));
        if front == Front::Own {
            if last != Front::Own {
                self.note(&own_in_front());
            }
            self.job.desktop.bring_to_front(&self.game);
        }
    }

    /// Presses Enter on the start screens until image, player and running
    /// scripts are there, then waits until that has been so for some seconds.
    fn world(&mut self) -> Result<Module, Stop> {
        let t = self.job.times;
        self.enter("starting", "waiting for the game world");
        let printed = self.job.out.join(game::STDOUT);
        let mut image = None;
        let mut steady = look::Steady::default();
        let mut presses = Presses::default();
        let cpus =
            std::thread::available_parallelism().map(std::num::NonZeroUsize::get).unwrap_or(1);
        let mut compiler = look::CompileTracker::new(cpus, t.compile_window_s);
        compiler.share = t.compile_share;
        // What the build prints there is read as it comes.
        let mut stderr = std::fs::File::open(self.job.out.join(game::STDERR)).ok();
        let mut preparation = look::Preparation::default();
        let mut held = look::Held::default();
        let (mut looked, mut pressed) = (-1.0, -1.0);
        let mut told_compiling = false;
        // What has been there at least once.
        let mut seen: Vec<&str> = vec![];
        let mut now = None;
        loop {
            self.tick()?;
            let at_s = self.at_s();
            if image.is_none() {
                for new in self.game.look_around() {
                    self.note(&format!("the build has started {new}"));
                }
            }
            let rises = image.is_none() && preparation.rises(at_s, t.count_still_s);
            compiler.held = held.falls(at_s, t.held_still_s);
            compiler.see(at_s, self.game.cpu_seconds().ok(), rises);
            if let Some(mins) = compiler.should_report(at_s, t.compile_report_s) {
                self.enter("loading", &format!("compiling shaders ({mins} min since start)"));
                told_compiling = true;
            } else if told_compiling && !compiler.waits() {
                // Else a game that hangs after it looks as if it still compiled.
                self.enter("loading", "waiting for the game world");
                told_compiling = false;
            }
            // The module list is not read more often than needed.
            let looks = at_s - looked >= 0.5;
            if looks {
                looked = at_s;
            }
            if looks && image.is_some() {
                held.see(at_s, &news(&mut stderr));
            } else if looks {
                // Only the tests' game prints where its image is. A build can
                // print many megabytes while it loads, twice a second.
                let printed = match self.job.target.image {
                    Image::Printed => std::fs::read_to_string(&printed).unwrap_or_default(),
                    Image::Module => String::new(),
                };
                image = look::find_game(&mut self.game, self.job.target.image, &printed)
                    .map_err(Stop::Failed)?;
                let news = news(&mut stderr);
                preparation.see(at_s, &news);
                held.see(at_s, &news);
                // As long as the count rises, the title is not started.
                if image.is_none()
                    && self.job.target.image == Image::Module
                    && !preparation.rises(at_s, t.count_still_s)
                {
                    image = look::find_private(&mut self.game).map_err(Stop::Failed)?;
                }
                if image.is_some() {
                    let (game, started) = (self.game.text(), self.game.members()[0].pid);
                    self.note(&if self.game.is_tree() {
                        format!(
                            "the game is {game}: it has loaded the title, and it comes from the \
                             started process {started}"
                        )
                    } else {
                        format!("the game is the started {game}")
                    });
                }
            }
            // Its pages may not all be there at first.
            let world = image.as_ref().and_then(|i| look::world(&self.game, i).ok());
            let mut parts = vec![];
            if let Some(w) = world {
                now = world;
                parts = vec![(true, "image"), (w.player, "player"), (w.scripts, "running scripts")];
            }
            for (_, part) in parts.into_iter().filter(|p| p.0) {
                if !seen.contains(&part) {
                    seen.push(part);
                    self.note(&format!("first seen: {part}"));
                }
            }
            let steady_now = world.is_some_and(|w| steady.see(at_s, w, t.world_steady_s));
            // The scripts are seen running only in some of the looks.
            let far = match world {
                Some(w) if w.player && seen.len() == 3 => World::Runs,
                Some(w) if w.player => World::Player,
                _ => World::None,
            };
            // Enter would cancel the preparation, so it waits for the title.
            let prepares = preparation.begun() && image.is_none();
            if !compiler.is_compiling()
                && !prepares
                && (far == World::Runs || at_s - pressed >= 0.1)
            {
                pressed = at_s;
                let said = presses.look(self.job.desktop, &self.game, at_s, far, t.press_s);
                if let Some(said) = said {
                    self.note(&said);
                }
            }
            if steady_now && let Some(image) = image {
                self.note(&format!("the world has run steadily for {} s", t.world_steady_s));
                return Ok(image);
            }
            let missing_text = || match image {
                None => format!(
                    "the title's image (a module with its hash and PE timestamp, or private \
                     memory with its PE header){}",
                    preparation.text()
                ),
                Some(_) => steady.missing(now, t.world_steady_s) + &held.text(),
            };
            if at_s >= t.world_hard_limit_s {
                let compiling = if compiler.waits() { " (compiling shaders)" } else { "" };
                return Err(Stop::Failed(format!(
                    "the game world was not reached within the {} s total limit{compiling}; \
                     still missing: {}. {}",
                    t.world_hard_limit_s,
                    missing_text(),
                    presses.text()
                )));
            }
            if compiler.non_compile_s(at_s) >= t.world_limit_s {
                return Err(Stop::Failed(format!(
                    "the game world was not reached within {} s of non-compiling time; \
                     still missing: {}. {}",
                    t.world_limit_s,
                    missing_text(),
                    presses.text()
                )));
            }
        }
    }

    fn load(&mut self, image: &Module) -> Result<Module, Stop> {
        // From here on the DLL may be in the process, whatever load answers.
        let loaded = self.game.load(self.job.dll);
        self.dll = self.game.dll().ok().flatten().or(loaded.as_ref().ok().cloned());
        self.modules = evidence::with_image(self.game.modules().unwrap_or_default(), image);
        let dll = self.good(loaded)?;
        self.note(&format!("DLL loaded at {:#x}, {:#x} bytes", dll.base, dll.size));
        Ok(dll)
    }

    fn fly(&mut self) -> Result<(), Stop> {
        let t = self.job.times;
        let image = self.world()?;
        let mut said = vec![];
        let looked = look::look(&self.game, &image, &mut said);
        said.iter().for_each(|s| self.note(s));
        self.good(looked)?;

        let [start, stop, begin_zone, end_zone] = self.exports;
        let section = Section::new().map_err(Stop::Failed)?;
        let shared = section.shared();
        section.keep_alive();
        let theirs = self.game.give(&section);
        self.section = Some(section);
        let theirs = self.good(theirs)?;
        let params = params(&self.job.task, theirs, image.base, &t, &self.job.out.join(CAMERA_LOG))
            .map_err(Stop::Failed)?;

        let dll = self.load(&image)?;
        let wait = Duration::from_secs(15);
        let answer = self.game.call_dll("start", &dll, start, &params, wait);
        if answer.is_err() {
            // It may have come far enough to need a stop.
            let _ = self.game.call_dll("stop", &dll, stop, &[], STOP_ANSWER);
        }
        let answer = self.good(answer)?;
        if answer != 0 {
            let why = format!("the DLL did not start: {}", start_answer(answer));
            return self.good(Err(why));
        }
        let job = self.job;
        // The camera is left alone until loading is over.
        let begun = match self.loading_is_over(shared) {
            Ok(()) => match &job.task {
                Task::Fly { route, presentmon, mangohud, session } => {
                    self.watch_flight(shared, route, presentmon, *mangohud, session)
                }
                Task::Track { track, presentmon, mangohud, session } => self.watch_track(
                    shared,
                    &dll,
                    begin_zone,
                    end_zone,
                    track,
                    presentmon,
                    *mangohud,
                    session,
                ),
                Task::Record(rec) => self.watch_recording(shared, rec),
            },
            Err(stop) => Err(stop),
        };
        if let Err(Stop::Ended(code)) = begun {
            return Err(Stop::Ended(code));
        }
        // Whatever happened, the camera is given back now.
        self.zone_ctx = None;
        self.enter("closing", "giving back the camera, the time of day and the weather");
        let answer = self.game.call_dll("stop", &dll, stop, &[], STOP_ANSWER);
        let bits = self.good(answer)?;
        if bits != 0 {
            let mut why = self.fault_text(bits, self.job.task.light(), &[]);
            // What ended the flight before that is told nowhere else.
            if let Err(Stop::Failed(first)) = begun {
                why += &format!("; before that: {first}");
            }
            return self.good(Err(why));
        }
        begun?;
        let restored = look::entries(&self.game, &image);
        self.good(restored)?;
        self.note("camera given back, entries restored");
        // The caller's stop no longer changes anything.
        let from = Instant::now();
        while from.elapsed().as_secs_f64() < t.play_s {
            if let Err(Stop::Ended(code)) = self.tick() {
                return Err(Stop::Ended(code));
            }
        }
        let still = look::entries(&self.game, &image);
        self.good(still)
    }

    /// The DLL's fault bits in words; for an unknown weather also the ones
    /// that the title has.
    fn fault_text(&self, bits: u32, light: Option<&Light>, changes: &[WeatherChange]) -> String {
        let mut text = format!("the DLL reports: {}", fault::names(bits));
        if bits & fault::NO_SUCH_WEATHER != 0
            && let Some(light) = light
        {
            let weathers = match &self.job.task {
                Task::Track { .. } => self.track_log().ok().map(|l| l.weathers),
                _ => self.log().ok().map(|l| l.weathers),
            };
            if let Some(weathers) = weathers {
                let has: Vec<String> = weathers.iter().map(|w| weather_text(*w)).collect();
                // The DLL does not say which one it is.
                let also: Vec<String> = changes
                    .iter()
                    .map(|c| format!(" or {}", weather_text(c.weather_hash)))
                    .collect();
                text += &format!(
                    ", {} ({:#010x}){}; it has: {}",
                    light.weather,
                    light.weather_hash,
                    also.concat(),
                    if has.is_empty() { "none that can be read".into() } else { has.join(", ") }
                );
            }
        }
        text
    }

    /// Waits until the DLL's gate opens, and writes down each change of what
    /// it waits for. A fault in the DLL also ends the wait; `stop` answers
    /// with it.
    fn loading_is_over(&mut self, shared: &'static Shared) -> Result<(), Stop> {
        let t = self.job.times;
        self.enter("loading", "waiting for the end of loading; no camera is put");
        let from = Instant::now();
        let (mut told, mut notes) = (None, 0);
        loop {
            self.tick()?;
            if shared.faults.load(SeqCst) != 0 {
                return Ok(());
            }
            let now = State::unpack(shared.gate.load(SeqCst));
            if told != Some((now.waiting, now.begun)) && notes < MAX_READY_NOTES {
                self.enter("loading", &now.text(t.timing.ready_s));
                notes += 1;
            }
            told = Some((now.waiting, now.begun));
            if now.waiting == Waiting::Nothing {
                return Ok(());
            }
            if from.elapsed().as_secs_f64() >= t.ready_limit_s {
                return Err(Stop::Failed(format!(
                    "loading was not over within {} s. Still waiting: {}",
                    t.ready_limit_s,
                    now.text(t.timing.ready_s)
                )));
            }
        }
    }

    /// The DLL flies by itself. This starts the capture before the route,
    /// tells the caller how far it is, and ends the capture after it.
    fn watch_flight(
        &mut self,
        shared: &'static Shared,
        route: &Route,
        presentmon: &Path,
        mangohud: Option<&Path>,
        session: &str,
    ) -> Result<(), Stop> {
        if shared.faults.load(SeqCst) != 0 {
            return Ok(());
        }
        let t = self.job.times;
        let route_s = route.path.seconds();
        self.enter("moving", "camera at the start of the route, the world loads there");
        // Between the steady frames and the route, and between the last frame
        // of the route and the end of this wait.
        let between = t.timing.settle_s + t.timing.try_s * TRIES as f64 + t.timing.rest_s;
        let limit = t.steady_limit_s + between + route_s + 20.0;

        let csv = self.job.out.join(FRAMES_CSV);
        // Enough for everything, also for a slow end.
        let capture = match mangohud {
            Some(dir) => Capture::start_mangohud(dir, &csv),
            None => Capture::start(presentmon, session, self.game.pid, &csv, limit + 60.0),
        };
        self.capture = Some(capture.map_err(Stop::Failed)?);
        let from = Instant::now();
        let mut captures = false;
        let mut route_from: Option<Instant> = None;
        let mut told = 0.0;
        let mut scripts = look::Scripts::default();
        loop {
            self.tick()?;
            self.watch_scripts(&mut scripts, shared, from);
            if shared.faults.load(SeqCst) != 0 {
                return Ok(());
            }
            if let Some(capture) = &mut self.capture {
                capture.still_runs().map_err(Stop::Failed)?;
            }
            if !captures && from.elapsed().as_secs_f64() > CAPTURE_STARTS_S {
                captures = true;
                self.note("PresentMon captures");
            }
            if route_from.is_none() {
                self.keep_front();
            }
            let phase = shared.phase.load(SeqCst);
            if phase > Phase::Route as u32 && route_from.is_none() {
                self.enter("route", &format!("flying {} for {route_s} s", route.name));
                route_from = Some(Instant::now());
                // Not a condition, but it can explain a frame rate.
                let front = self.job.desktop.front(&self.game) == Front::Game;
                let is = if front { "is" } else { "is not" };
                self.note(&format!("the game's window {is} in front"));
            }
            if phase > Phase::Done as u32 {
                break;
            }
            let flown = route_from.map_or(0.0, |r| r.elapsed().as_secs_f64());
            if flown - told >= 1.0 {
                told = flown;
                self.flown = (flown / route_s).min(1.0);
                let (progress, text) = (self.flown, "on the route");
                let phase = "route";
                (self.job.progress)(Progress { phase, progress, text, ..Progress::default() });
            }
            if route_from.is_none() && from.elapsed().as_secs_f64() > t.steady_limit_s + between {
                return Err(Stop::Failed(format!(
                    "the frames at the start of the route were not steady within {} s{}",
                    t.steady_limit_s,
                    scripts.text(from.elapsed().as_secs_f64())
                )));
            }
            if from.elapsed().as_secs_f64() > limit {
                return Err(Stop::Failed(format!(
                    "the flight was not over within {limit:.0} s{}",
                    scripts.text(from.elapsed().as_secs_f64())
                )));
            }
        }
        self.flown = 1.0;
        self.enter("route", "the route is flown");
        // The last frames of the route still have to be shown and noted.
        self.idle(0.5)?;
        self.end_capture().map_err(Stop::Failed)
    }

    /// Runs every zone of a track in one start of the game, capturing once
    /// across all zones. Stops on the first failed zone or on caller `stop`.
    #[allow(clippy::too_many_arguments)]
    fn watch_track(
        &mut self,
        shared: &'static Shared,
        dll: &Module,
        begin_zone: u64,
        end_zone: u64,
        track: &Track,
        presentmon: &Path,
        mangohud: Option<&Path>,
        session: &str,
    ) -> Result<(), Stop> {
        if shared.faults.load(SeqCst) != 0 {
            return Ok(());
        }
        let t = self.job.times;
        let between = t.timing.settle_s + t.timing.try_s * TRIES as f64 + t.timing.rest_s;
        let total_limit: f64 = track
            .zones
            .iter()
            .map(|z| {
                let tp = if z.place.is_some() { 90.0 } else { 0.0 };
                let settle = z.settle_s.unwrap_or(0.0);
                t.steady_limit_s + settle + between + z.route.path.seconds() + tp + 30.0
            })
            .sum::<f64>()
            + 60.0;
        let csv = self.job.out.join(FRAMES_CSV);
        let capture = match mangohud {
            Some(dir) => Capture::start_mangohud(dir, &csv),
            None => Capture::start(presentmon, session, self.game.pid, &csv, total_limit),
        };
        self.capture = Some(capture.map_err(Stop::Failed)?);
        let capture_from = Instant::now();
        let mut captures = false;

        let total = track.zones.len();
        for (idx, zone) in track.zones.iter().enumerate() {
            let z_num = idx + 1;
            self.zone_ctx = Some((z_num, total, zone.name.clone()));
            self.active_zone = Some(idx);
            self.flown = 0.0;
            let zp = zone_params(z_num as u32, zone);
            let answer =
                self.game.call_dll("begin_zone", dll, begin_zone, &zp, Duration::from_secs(15));
            let bits = self.good(answer)?;
            if bits != 0 {
                let why =
                    self.fault_text(bits, Some(&zone.route.light), &zone.scene.weather_changes);
                self.zone_failures.push((idx, why));
                break;
            }
            let watched = self.watch_zone(shared, zone, z_num, &mut captures, capture_from);
            match watched {
                Err(Stop::Asked) => return Err(Stop::Asked),
                Err(Stop::Ended(code)) => return Err(Stop::Ended(code)),
                Err(Stop::Failed(why)) => {
                    self.zone_failures.push((idx, why));
                    // Still end the zone cleanly so camera/clock/weather are given back.
                    let _ = self.game.call_dll("end_zone", dll, end_zone, &[], STOP_ANSWER);
                    break;
                }
                Ok(()) => {}
            }
            let answer = self.game.call_dll("end_zone", dll, end_zone, &[], STOP_ANSWER);
            let bits = self.good(answer)?;
            if bits != 0 {
                let why =
                    self.fault_text(bits, Some(&zone.route.light), &zone.scene.weather_changes);
                self.zone_failures.push((idx, why));
                break;
            }
            // Judge this zone's camera log right away so a failed zone stops the track.
            if let Ok(tlog) = self.track_log() {
                let v = judge::judge_zone(&tlog, idx, &zone_asked(zone, t.timing));
                if !v.passed() {
                    self.note(&format!(
                        "zone {z_num} ({}) failed camera check: {}",
                        zone.name, v.failed[0]
                    ));
                    // What the zone found out about the ground stays good, and so
                    // the next candidates are still looked at.
                    if !(zone.scene.probe_ground || zone.scene.map_ground) {
                        break;
                    }
                }
            }
        }
        self.end_capture().map_err(Stop::Failed)
    }

    fn watch_zone(
        &mut self,
        shared: &'static Shared,
        zone: &Zone,
        z_num: usize,
        captures: &mut bool,
        capture_from: Instant,
    ) -> Result<(), Stop> {
        let t = self.job.times;
        let route = &zone.route;
        let route_s = route.path.seconds();
        let start_text = if zone.place.is_some() {
            format!("zone {z_num} ({}): moving player and loading world", zone.name)
        } else {
            format!(
                "zone {z_num} ({}): camera at the start of the route, the world loads there",
                zone.name
            )
        };
        self.enter("moving", &start_text);
        let settle = zone.settle_s.unwrap_or(0.0);
        let tp_budget = if zone.place.is_some() { 90.0 } else { 0.0 };
        let between = t.timing.settle_s + t.timing.try_s * TRIES as f64 + t.timing.rest_s;
        let pre_limit = tp_budget + t.steady_limit_s + settle + between;
        let limit = pre_limit + route_s + 20.0;

        let from = Instant::now();
        let mut route_from: Option<Instant> = None;
        let mut told = 0.0;
        let mut scripts = look::Scripts::default();
        loop {
            self.tick()?;
            self.watch_scripts(&mut scripts, shared, from);
            if shared.faults.load(SeqCst) != 0 || shared.zone_faults.load(SeqCst) != 0 {
                return Ok(());
            }
            if let Some(capture) = &mut self.capture {
                capture.still_runs().map_err(Stop::Failed)?;
            }
            if !*captures && capture_from.elapsed().as_secs_f64() > CAPTURE_STARTS_S {
                *captures = true;
                self.note("PresentMon captures");
            }
            if route_from.is_none() {
                self.keep_front();
            }
            let seq = shared.zone_seq.load(SeqCst);
            let phase = if seq == z_num as u32 {
                shared.phase.load(SeqCst).checked_sub(1).and_then(Phase::from_u32)
            } else {
                None
            };
            if matches!(phase, Some(Phase::Route | Phase::Done)) && route_from.is_none() {
                self.enter("route", &format!("flying {} for {route_s} s", zone.name));
                route_from = Some(Instant::now());
                let front = self.job.desktop.front(&self.game) == Front::Game;
                let is = if front { "is" } else { "is not" };
                self.note(&format!("the game's window {is} in front"));
            }
            if phase == Some(Phase::Done) {
                break;
            }
            let flown = route_from.map_or(0.0, |r| r.elapsed().as_secs_f64());
            if flown - told >= 1.0 {
                told = flown;
                self.flown = (flown / route_s).min(1.0);
                self.emit_progress("route", self.flown, "on the route");
            }
            if route_from.is_none() && from.elapsed().as_secs_f64() > pre_limit {
                return Err(Stop::Failed(format!(
                    "the frames at the start of the route were not steady within {} s{}",
                    t.steady_limit_s,
                    scripts.text(from.elapsed().as_secs_f64())
                )));
            }
            if from.elapsed().as_secs_f64() > limit {
                return Err(Stop::Failed(format!(
                    "the flight was not over within {limit:.0} s{}",
                    scripts.text(from.elapsed().as_secs_f64())
                )));
            }
        }
        self.flown = 1.0;
        self.enter("route", "the route is flown");
        self.idle(0.5)
    }

    /// Tells the caller when the game stops running its scripts, and when it
    /// goes on. Meanwhile our camera stands still too.
    fn watch_scripts(&self, scripts: &mut look::Scripts, shared: &Shared, from: Instant) {
        let news = scripts.see(from.elapsed().as_secs_f64(), shared.frames.load(SeqCst));
        if let Some(news) = news {
            self.enter(self.phase.get(), &news);
        }
    }

    pub(super) fn end_capture(&mut self) -> Result<(), String> {
        let Some(mut capture) = self.capture.take() else { return Ok(()) };
        self.mangohud_clock = capture.mangohud_clock();
        let said = capture.end()?;
        let tool = if self.mangohud_clock.is_some() { "MangoHud" } else { "PresentMon" };
        self.note(&format!("{tool} ended. It said: {said}"));
        Ok(())
    }

    pub(super) fn log(&self) -> Result<Log, String> {
        let text = std::fs::read_to_string(self.job.out.join(CAMERA_LOG))
            .map_err(|e| format!("the camera log can't be read: {e}"))?;
        Log::parse(&text)
    }

    pub(super) fn track_log(&self) -> Result<crate::log::TrackLog, String> {
        let text = std::fs::read_to_string(self.job.out.join(CAMERA_LOG))
            .map_err(|e| format!("the camera log can't be read: {e}"))?;
        Log::parse_track(&text)
    }
}

pub(super) fn zone_asked(zone: &Zone, timing: Timing) -> Asked {
    Asked {
        plan: Plan::with_settle(zone.route.path.clone(), timing, zone.settle_s),
        hour: zone.route.light.hour,
        minute: zone.route.light.minute,
        weather: zone.route.light.weather_hash,
        fov: zone.route.fov_deg,
        clock_changes: zone.route.clock_changes.clone(),
        place: zone.place.map(|p| p.array()),
        explosions: zone.explosions(),
        weather_changes: zone.scene.weather_changes.clone(),
        actors: zone.actors(),
    }
}

const CAMERA_LOG: &str = "camera.log";
pub(super) const FRAMES_CSV: &str = "frames.csv";

/// The start parameters with samples and clock changes behind them, as bytes.
pub fn params(
    task: &Task,
    section: u64,
    base: u64,
    t: &Times,
    log: &Path,
) -> Result<Vec<u8>, String> {
    let (samples, cc, fov, free) = match task {
        Task::Fly { route, .. } => {
            let cc: Vec<ClockChangeParam> = route.clock_changes.iter().map(|c| c.param()).collect();
            (route.path.samples(), cc, route.fov_deg.unwrap_or(0.0), MODE_ROUTE)
        }
        Task::Record(_) => (&[][..], vec![], 0.0, MODE_RECORD),
        Task::Track { .. } => (&[][..], vec![], 0.0, MODE_TRACK),
    };
    let (hour, minute, weather) = match task.light() {
        Some(l) => (l.hour, l.minute, l.weather_hash),
        None => (0, 0, 0),
    };
    let mut p = StartParams {
        magic: MAGIC,
        size: size_of::<StartParams>() as u32,
        samples: samples.len() as u32,
        section,
        title_base: base,
        timing: t.timing,
        fov,
        hour,
        minute,
        weather,
        free,
        clock_changes: cc.len() as u32,
        reserved: 0,
        heartbeat_ms: t.heartbeat_ms,
        log_path: [0; 400],
    };
    let path: Vec<u16> = log.display().to_string().encode_utf16().collect();
    if path.len() >= p.log_path.len() {
        return Err("the path of the log is too long".into());
    }
    p.log_path[..path.len()].copy_from_slice(&path);
    // SAFETY: plain `#[repr(C)]` numbers without uninitialized gaps.
    let (head, tail, cc_bytes) = unsafe {
        (
            std::slice::from_raw_parts((&raw const p).cast::<u8>(), size_of::<StartParams>()),
            std::slice::from_raw_parts(samples.as_ptr().cast::<u8>(), size_of_val(samples)),
            std::slice::from_raw_parts(cc.as_ptr().cast::<u8>(), size_of_val(cc.as_slice())),
        )
    };
    const { assert!(size_of::<StartParams>().is_multiple_of(align_of::<Sample>())) };
    const { assert!(size_of::<Sample>().is_multiple_of(align_of::<ClockChangeParam>())) };
    Ok([head, tail, cc_bytes].concat())
}

/// The `ZoneParams` with samples, clock changes, explosions, weather changes
/// and actors behind them, as bytes.
pub fn zone_params(zone_index: u32, zone: &Zone) -> Vec<u8> {
    let route = &zone.route;
    let samples = route.path.samples();
    let cc: Vec<ClockChangeParam> = route.clock_changes.iter().map(|c| c.param()).collect();
    let (has_traffic, traffic_factor, people_factor) = match zone.scene.traffic {
        Traffic::Natural => (0, 0.0, 0.0),
        Traffic::Factor { vehicles, people } => (1, vehicles, people),
    };
    let blasts = zone.explosions();
    let (weathers, actors) = (zone.weather_changes(), zone.actors());
    let p = ZoneParams {
        magic: MAGIC,
        size: size_of::<ZoneParams>() as u32,
        zone_index,
        samples: samples.len() as u32,
        clock_changes: cc.len() as u32,
        fov: route.fov_deg.unwrap_or(0.0),
        hour: route.light.hour,
        minute: route.light.minute,
        weather: route.light.weather_hash,
        has_place: u32::from(zone.place.is_some()),
        place: zone.place.map_or([0.0; 3], |pl| pl.array()),
        settle_s: zone.settle_s.unwrap_or(0.0),
        invincible: u32::from(zone.scene.invincible),
        no_wanted: u32::from(zone.scene.no_wanted),
        has_traffic,
        probe_ground: if zone.scene.map_ground { 2 } else { u32::from(zone.scene.probe_ground) },
        traffic_factor,
        people_factor,
        explosions: blasts.len() as u32,
        weather_changes: weathers.len() as u32,
        actors: actors.len() as u32,
        unused: 0,
    };
    /// The bytes of plain `#[repr(C)]` numbers without uninitialized gaps.
    fn bytes<T>(of: &[T]) -> &[u8] {
        // SAFETY: only used below, with such numbers.
        unsafe { std::slice::from_raw_parts(of.as_ptr().cast::<u8>(), size_of_val(of)) }
    }
    const { assert!(size_of::<ZoneParams>().is_multiple_of(align_of::<Sample>())) };
    const { assert!(size_of::<Sample>().is_multiple_of(align_of::<ExplosionParam>())) };
    const { assert!(size_of::<ClockChangeParam>().is_multiple_of(align_of::<ExplosionParam>())) };
    const { assert!(size_of::<ExplosionParam>().is_multiple_of(align_of::<ActorParam>())) };
    const { assert!(size_of::<WeatherChangeParam>().is_multiple_of(align_of::<ActorParam>())) };
    let head = bytes(std::slice::from_ref(&p));
    [head, bytes(samples), bytes(&cc), bytes(&blasts), bytes(&weathers), bytes(&actors)].concat()
}
