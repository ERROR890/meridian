//! Freecam benchmark: starts `meridian-runner` as a normal child process, first a
//! warm-up flight that fills the shader cache, then the measured flight. Everything stays in
//! `<work folder>\freecam`; the kits, their results and the game folder are not touched.
use super::*;
use crate::freecam::{self, Console};
use crate::flight_backend::{EventSink, FlightBackend};
use crate::{audit, preflight};

/// Flights of one series at most.
pub(crate) const MOST_REPEATS: u32 = 10;

pub(crate) const LOG_TAIL_BYTES: u64 = 16 * 1024 * 1024;
/// How long a backend that was asked to stop has for it, before it is ended from outside. The runner itself waits up
/// to 35 s for the camera to be given back and 60 s for the game to close. A second Abort ends it at once.
const STOP_GRACE: Duration = Duration::from_secs(120);

pub(crate) fn flights_root(project: &Value) -> PathBuf {
    let work = work_dir(project);
    if work.as_os_str().is_empty() { work } else { work.join("freecam") }
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(|v| v.as_str()).unwrap_or("").trim()
}

fn log(sink: &dyn EventSink, stream: &str, line: String) {
    sink.send("run:log", json!({"stream": stream, "line": line}));
}

/// The names in front of a build's settings (`LARP_`): from its build-info, else read from the exe,
/// else the family's own.
fn settings_prefixes(work: &Path, slug: &str, exe: &Path, family: &str) -> Vec<String> {
    let info: Value = fs::read_to_string(work.join("build-info").join(format!("{}.json", slug))).ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok()).unwrap_or(Value::Null);
    let mut found: Vec<String> = match info.get("prefixes") {
        Some(Value::Array(list)) => list.iter().filter_map(|v| v.as_str()).map(str::to_string).collect(),
        Some(Value::String(one)) => vec![one.clone()],
        _ => Vec::new(),
    };
    found.push(text(&info, "envPrefix").to_string());
    let clean = |list: Vec<String>| {
        let mut names: Vec<String> = Vec::new();
        for name in list {
            let name = name.trim().trim_end_matches('_').to_ascii_uppercase();
            if !name.is_empty() && !names.iter().any(|n| n.trim_end_matches('_') == name) { names.push(format!("{}_", name)); }
        }
        names
    };
    let mut names = clean(found);
    if names.is_empty() { names = clean(preflight::probe_exe(exe).map(|probe| probe.prefixes).unwrap_or_default()); }
    if names.is_empty() { names = clean(family::env_prefix_for(family).map(str::to_string).into_iter().collect()); }
    names
}

/// True for a build the kits start with victory-env.ps1, and for one that Setup did not install but whose
/// name or exe is a VIctory fork's.
fn is_victory(work: &Path, slug: &str, name: &str, source: &str, family: &str) -> bool {
    family == "victory"
        || build_files::BuildFiles::open(work, slug).family_or_guess(name, source) == build_files::Family::Victory
}

/// The console profile and switches of the Activity Kit, so freecam uses the same rules as its runs.
fn kit_fair_dir(project: &Value) -> Option<PathBuf> {
    let bundled = find_bundled_assets_root(project).map(|assets| assets.join(KIT_DIR).join("fair"));
    readable_fair_dir([Some(project_root(project).join("fair")), bundled])
}

/// A kit folder that Meridian wrote as administrator can be closed to a Meridian without those rights. Then the kit
/// that comes with Meridian does.
fn readable_fair_dir(folders: [Option<PathBuf>; 2]) -> Option<PathBuf> {
    folders.into_iter().flatten().find(|dir| fs::read(dir.join("switches.json")).is_ok() && fs::read_dir(dir.join("profiles")).is_ok())
}

#[derive(Clone)]
pub(crate) struct Flight {
    sink: Arc<dyn EventSink>,
    backend: Arc<dyn FlightBackend>,
    /// Keeps other processes from starting a run. None when the lock file cannot be used.
    lock: Option<Arc<RunLock>>,
    /// What other processes can read about the console that flies now.
    record: Option<Arc<RunRecord>>,
    project: Value,
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
    queue_mode: bool,
    queue_item_id: Option<String>,
    slug: String,
    name: String,
    build_exe: PathBuf,
    game_exe: PathBuf,
    prefixes: Vec<String>,
    /// The shader-replace folder of a CNF build, which does not find it on its own.
    shader_replace: Option<PathBuf>,
    /// What the kits set for VIctory-family builds; empty for others.
    victory_env: Vec<(String, std::ffi::OsString)>,
    root: PathBuf,
    fair_dir: PathBuf,
    switches: Value,
    fps_cap: u32,
    skip_warmup: bool,
    /// Flights of each console, one after the other. Only the first one has a warm-up.
    repeats: u32,
    /// Wait until other programs are quiet before each flight.
    wait_idle: bool,
    /// Which one of the repeats this is, for its freecam.json.
    series: Value,
    /// The warm-up of the series: its later flights build on it too.
    warm: Arc<Mutex<Option<Warm>>>,
    /// The NVIDIA shader heap the flight runs with (`nv_heap::ensure`), None without an NVIDIA GPU.
    nvidia_heap: Option<Value>,
}

/// The warm-up that a flight is judged with: the game's log of it, whether the shader cache was empty before it,
/// and the logs of which `log` has only the end.
#[derive(Clone)]
struct Warm {
    /// Shared: every flight of a series takes the warm-up, and a copy of its log is up to 32 MB.
    log: Arc<String>,
    wiped: Option<bool>,
    cut: Vec<String>,
}

/// Gives the run slot back when the task of a flight ends before its `release`, as it does when it panics. Before,
/// `build_active` stayed set then, and every later start was refused until Meridian was started again.
struct ReleaseOnDrop {
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
    /// Of a flight from the queue, which does not go on then.
    queue_running: Option<Arc<Mutex<bool>>>,
    /// True once `release` has run. After that the slot can be the next run's.
    released: bool,
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        if self.released { return; }
        // A program that still runs stays in the window, so that Abort can end it. The window forgets it when it is gone.
        let running = self.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false);
        if !running {
            if let Ok(mut status) = self.job_status.lock() { *status = json!({}); }
            if let Ok(mut started) = self.started_at.lock() { *started = None; }
        }
        if let Some(queue) = &self.queue_running { if let Ok(mut q) = queue.lock() { *q = false; } }
        if let Ok(mut active) = self.build_active.lock() { *active = false; }
    }
}

/// What one flight left behind.
struct Flown {
    report: Option<freecam::Report>,
    log: String,
    /// The logs of which `log` has only the end.
    cut: Vec<String>,
    /// What the backend's exit code means, when it is not 0.
    exit_note: Option<&'static str>,
    /// What the memory watchdog said when it stopped the game.
    guard_stop: Option<String>,
    /// Console values this build does not offer, so it flew with the closest ones.
    closest: Vec<freecam::Closest>,
    /// Lowercase SHA-256 of the enforced `settings.ini` prepared before launch.
    settings_sha256: Option<String>,
    /// Non-empty if `<runs_dir>/data/<title>/settings.ini` changed or vanished mid-run.
    settings_tampered: Option<String>,
}

/// Returns inherited environment variable names matching any of `prefixes` case-insensitively.
fn prefix_env_names_to_clear<K: AsRef<std::ffi::OsStr>, V>(
    vars: impl IntoIterator<Item = (K, V)>,
    prefixes: &[String],
) -> Vec<K> {
    let prefixes: Vec<String> = prefixes
        .iter()
        .map(|p| p.trim().to_ascii_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if prefixes.is_empty() {
        return Vec::new();
    }
    vars.into_iter()
        .filter_map(|(key, _)| {
            let upper = key.as_ref().to_string_lossy().to_ascii_uppercase();
            prefixes.iter().any(|p| upper.starts_with(p)).then_some(key)
        })
        .collect()
}

/// Collects runner-owned descendant PIDs matching `tracked_names` (excluding `runner_pid` itself).
fn collect_runner_owned_pids(
    snapshot: &[memguard::ProcInfo],
    runner_pid: u32,
    tracked_names: &[String],
    owned: &mut std::collections::BTreeSet<u32>,
) {
    for pid in memguard::tree_targets(snapshot, runner_pid, tracked_names) {
        if pid != runner_pid {
            owned.insert(pid);
        }
    }
}

/// Returns the subset of `owned` PIDs that are still running.
fn alive_owned_pids(owned: &std::collections::BTreeSet<u32>) -> Vec<u32> {
    owned
        .iter()
        .copied()
        .filter(|&pid| memguard::process_runs(pid) == Some(true))
        .collect()
}

/// Ensures every runner-owned descendant process from a finished warm-up or measured flight
/// has exited before starting the next run. Never kills unrelated processes by image name.
/// Returns `Err` if any runner-owned PID still refuses to exit after cleanup, stopping the next flight.
fn ensure_runner_tree_closed(
    runner_pid: Option<u32>,
    tracked_names: &[String],
    owned: &mut std::collections::BTreeSet<u32>,
    which: &str,
    sink: &dyn EventSink,
) -> Result<(), String> {
    if let Some(rpid) = runner_pid {
        let snap = memguard::process_snapshot();
        collect_runner_owned_pids(&snap, rpid, tracked_names, owned);
    }
    let mut alive = alive_owned_pids(owned);
    if alive.is_empty() {
        return Ok(());
    }
    let grace_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < grace_deadline {
        std::thread::sleep(Duration::from_millis(500));
        alive = alive_owned_pids(owned);
        if alive.is_empty() {
            return Ok(());
        }
    }
    let pid_list = |pids: &[u32]| pids.iter().map(u32::to_string).collect::<Vec<_>>().join(", ");
    log(
        sink,
        "stderr",
        format!(
            "Freecam: runner-owned process(es) stayed open after the {which} flight ended (PIDs: {}); closing them before continuing.",
            pid_list(&alive)
        ),
    );
    let snap_before = memguard::process_snapshot();
    let _ = memguard::kill_pids(&alive, &snap_before);
    let kill_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < kill_deadline {
        std::thread::sleep(Duration::from_millis(250));
        alive = alive_owned_pids(owned);
        if alive.is_empty() {
            return Ok(());
        }
    }
    Err(format!(
        "Runner-owned process(es) did not close after the {which} flight (PIDs: {}); stopping so the next flight does not overlap.",
        pid_list(&alive)
    ))
}

/// Lowercase SHA-256 of the enforced `settings.ini` prepared for a flight.
fn enforced_settings_sha256(settings_dir: &Path) -> Option<String> {
    let path = settings_dir.join("settings.ini");
    if !path.is_file() {
        return None;
    }
    let hash = sha256_file(&path).to_ascii_lowercase();
    (!hash.is_empty()).then_some(hash)
}

/// Verifies that the runtime copy `<runs_dir>/data/<title>/settings.ini` still matches
/// `expected_sha256` after the flight exits. Returns `Some(reason)` on mid-run tampering.
fn verify_runtime_settings(runs_dir: &Path, settings_dir: &Path, expected_sha256: &str) -> Option<String> {
    let data_dir = runs_dir.join("data");
    if !data_dir.is_dir() {
        return None;
    }
    let title = settings_dir.file_name()?;
    let live = data_dir.join(title).join("settings.ini");
    if !live.is_file() {
        return Some(format!(
            "settings.ini was removed during the flight ({})",
            display_path(&live)
        ));
    }
    let actual = sha256_file(&live).to_ascii_lowercase();
    if actual.is_empty() || !actual.eq_ignore_ascii_case(expected_sha256) {
        return Some(format!(
            "settings.ini changed during the flight (expected {expected_sha256}, got {actual})"
        ));
    }
    None
}

/// One console of a flight that is about to start.
pub(crate) struct Begun {
    started_utc: String,
    record: Arc<RunRecord>,
}

impl Begun {
    pub(crate) fn run_id(&self) -> &str { self.record.id() }
}

impl Flight {
    /// Abort in this process, or a cancel file from another one.
    fn aborted(&self) -> bool {
        self.abort_flag.lock().map(|flag| *flag).unwrap_or(false) || self.record.as_ref().is_some_and(|record| record.cancel_requested())
    }

    /// Changes what other processes can read about this flight.
    fn note(&self, fields: Value) {
        if let Some(record) = &self.record { record.set(fields); record.save(); }
    }

    /// Names the flight. Its id is also the name of its results folder.
    pub(crate) fn begin(&self, runs: &Runs, console: Console) -> Begun {
        let started_utc = memguard::utc_now_rfc3339();
        let stamp: String = started_utc.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let id = format!("{}-{}-{}", stamp, self.slug, console.id());
        let record = runs.begin(&id, "freecam", &self.name, Some(console.id()), &started_utc);
        Begun { started_utc, record: Arc::new(record) }
    }

    fn set_live(&self, console: &str, warmup: bool, scene: &str) {
        if let Ok(mut status) = self.job_status.lock() {
            *status = json!({"state": if warmup { "WARM-UP" } else { "FREECAM" }, "running": true, "elapsed": 0.0, "scene": scene,
                "retry": "", "frametime": "-", "draws": "-", "fps": "-", "vram": "-", "label": format!("Freecam {}", console)});
        }
    }

    /// Lets the next run start.
    fn release(&self) {
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Ok(mut status) = self.job_status.lock() { *status = json!({}); }
        if let Ok(mut started) = self.started_at.lock() { *started = None; }
        if let Ok(mut active) = self.build_active.lock() { *active = false; }
    }

    /// Does what `release` does when the task that holds it ends without having got there.
    fn release_on_drop(&self) -> ReleaseOnDrop {
        ReleaseOnDrop { job_pid: self.job_pid.clone(), job_status: self.job_status.clone(), started_at: self.started_at.clone(),
            build_active: self.build_active.clone(), queue_running: self.queue_mode.then(|| self.queue_running.clone()), released: false }
    }

    /// Flies the consoles one after the other. `first`: the first one, when the caller has begun it already.
    /// True when all of them finished.
    pub(crate) async fn run(self, runs: &Runs, consoles: Vec<Console>, mut first: Option<Begun>) -> bool {
        let mut slot = self.release_on_drop();
        let mut all_ok = true;
        let mut reason = String::new();
        let mut zips = Vec::new();
        let count = self.repeats.max(1);
        // The first flight of the console that flies now, which names the series.
        let mut series = String::new();
        for (console, index) in consoles.into_iter().flat_map(|console| (1..=count).map(move |index| (console, index))) {
            // A build that failed at the start of its series would only fail again.
            if index > 1 && series.is_empty() { continue; }
            let begun = first.take().unwrap_or_else(|| self.begin(runs, console));
            if index == 1 {
                series = begun.run_id().to_string();
                if let Ok(mut warm) = self.warm.lock() { *warm = None; }
            }
            let flight = Self { record: Some(begun.record.clone()), skip_warmup: self.skip_warmup || index > 1,
                series: if count > 1 { json!({"id": series, "index": index, "count": count}) } else { Value::Null }, ..self.clone() };
            if count > 1 { log(&*self.sink, "stdout", format!("Freecam: {}, flight {index} of {count}.", console.label())); }
            let (result, zip) = flight.run_console(console, &begun).await;
            zips.extend(zip);
            // A cancel file is for all consoles, as Abort is.
            if flight.aborted() { if let Ok(mut flag) = self.abort_flag.lock() { *flag = true; } }
            begun.record.finish(match &result { Ok(()) => "completed", Err(_) if self.aborted() => "cancelled", Err(_) => "failed" },
                result.as_ref().err().map(String::as_str).unwrap_or(""));
            if let Err(message) = result {
                all_ok = false;
                log(&*self.sink, "stderr", format!("Freecam: {}", message));
                reason = message;
                if index == 1 { series.clear(); }
                if self.aborted() { break; }
            }
        }
        self.release();
        slot.released = true;
        let aborted = self.aborted();
        let status = if aborted { "cancelled" } else if all_ok { "completed" } else { "error" };
        let detail = if status == "completed" {
            String::new()
        } else if !reason.is_empty() {
            reason.clone()
        } else if status == "cancelled" {
            "Cancelled.".to_string()
        } else {
            "Freecam did not complete.".to_string()
        };
        set_queue_status(self.queue_item_id.as_deref(), status, &detail);
        self.sink.send("run:status", json!({"state": "FINISHED", "code": if all_ok { 0 } else { 1 }, "label": "Freecam", "build": self.slug.clone(), "status": status, "detail": reason}));
        self.sink.send("run:completed", json!({"ok": all_ok, "freecam": true, "reason": reason, "zips": zips}));
        if self.queue_mode {
            let still_queue = self.queue_running.lock().ok().map(|q| *q).unwrap_or(false);
            if !aborted && still_queue {
                self.sink.continue_queue().await;
            } else if let Ok(mut q) = self.queue_running.lock() {
                *q = false;
            }
        }
        all_ok
    }

    /// Flies one console and packs the results, whatever came of it. Returns the ZIP too.
    async fn run_console(&self, console: Console, begun: &Begun) -> (Result<(), String>, Option<String>) {
        let flight = self.root.join(begun.run_id());
        let result = self.fly_console(console, &flight, &begun.started_utc).await;
        self.note(json!({"phase": "saving", "scene": null, "live_fps": null, "frametime": null, "draws": null, "vram": null}));
        // Without a flight there are no results.
        if !flight.join("freecam.json").is_file() { return (result, None); }
        let project = self.project.clone();
        let packed = tokio::task::spawn_blocking(move || flight_zip::write(&flight, &project)).await.unwrap_or_else(|err| Err(err.to_string()));
        let zip = match packed {
            Ok((zip, unread)) => {
                if !unread.is_empty() { log(&*self.sink, "stderr", format!("Freecam: not in the results ZIP, because they could not be read: {}", unread.join(", "))); }
                log(&*self.sink, "stdout", format!("Freecam: results ZIP: {}", display_path(&zip)));
                Some(display_path(&zip))
            }
            Err(message) => {
                log(&*self.sink, "stderr", format!("Freecam: no results ZIP. {}", message));
                None
            }
        };
        (result, zip)
    }

    /// Waits until other programs are quiet for some seconds, at most `background::PATIENCE`. After that the flight starts
    /// anyway: its zones are marked when the load goes on.
    async fn wait_until_idle(&self) {
        self.note(json!({"phase": "waiting", "scene": "Waiting for a quiet PC", "live_fps": null, "frametime": null, "draws": null, "vram": null}));
        let flight = self.clone();
        let waited = tokio::task::spawn_blocking(move || background::wait_until_idle(&mut background::Watch::new(), || flight.aborted(),
            |busy| log(&*flight.sink, "stdout", format!("Freecam: waiting for a quiet PC. {busy}")), std::thread::sleep)).await;
        match waited {
            Ok(background::Waited::Quiet) => log(&*self.sink, "stdout", "Freecam: the PC is quiet.".to_string()),
            Ok(background::Waited::StillBusy) => log(&*self.sink, "stderr", format!("Freecam: the PC did not get quiet within {} minutes, so the flight starts anyway.", background::PATIENCE.as_secs() / 60)),
            Ok(background::Waited::Cancelled) | Err(_) => {}
        }
    }

    /// The build's shader cache, the kit's profile of the console and the title's settings made from it in `flight`.
    fn console_files(&self, console: &Console, flight: &Path) -> Result<(PathBuf, String, PathBuf), String> {
        fs::create_dir_all(flight).map_err(|err| format!("Could not create {}: {}", display_path(flight), err))?;
        let cache = self.root.join("cache").join(format!("{}-{}", self.slug, console.id()));
        fs::create_dir_all(&cache).map_err(|err| format!("Could not create {}: {}", display_path(&cache), err))?;
        let ini = self.fair_dir.join("profiles").join(format!("{}.ini", console.id()));
        let ini = fs::read_to_string(&ini).map_err(|err| format!("The kit's console profile {} could not be read: {}", display_path(&ini), err))?;
        let profile = freecam::read_profile_settings(&self.fair_dir)
            .map_err(|err| format!("The kit's profile settings (storage\\settings\\settings.xml) could not be read: {}", err))?;
        let settings = freecam::write_title_settings(&ini, &profile, self.fps_cap, &flight.join("settings"))
            .map_err(|err| format!("Could not write the console settings: {}", err))?;
        Ok((cache, ini, settings))
    }

    async fn fly_console(&self, console: Console, flight: &Path, started_utc: &str) -> Result<(), String> {
        let label = console.label();
        // The page shows a flight from here on. Before, it was idle until the game started: with the wait for a
        // quiet PC that is up to ten minutes with Abort greyed out and Start Flight on.
        self.set_live(label, !self.skip_warmup, if self.wait_idle { "Waiting for a quiet PC" } else { "Preparing" });
        let (cache, ini, settings) = self.console_files(&console, flight)?;
        log(&*self.sink, "stdout", format!("Freecam: {} at {} settings, frame rate cap {}. Results: {}", self.name, label, self.fps_cap, display_path(flight)));

        if self.wait_idle { self.wait_until_idle().await; }
        if self.aborted() { return Err("Cancelled.".to_string()); }
        if let Ok(Some(warning)) = tokio::task::spawn_blocking(background::warning_before_a_flight).await {
            log(&*self.sink, "stderr", format!("Freecam: {warning}"));
        }

        let mut warmup = None;
        let mut wiped = None;
        if !self.skip_warmup {
            let wipe = tokio::task::block_in_place(|| freecam::clear_cache(&cache, &self.root.join("cache")))?;
            log(&*self.sink, "stdout", format!("Freecam: cleared this build's freecam shader cache ({} files, {} in use).", wipe.removed, wipe.locked));
            wiped = Some(wipe.locked == 0);
            let mut flown = self.fly(&console, true, flight, &cache, &settings).await?;
            // Freezes are common while shaders compile. The cache keeps what is done, so a second try gets further.
            if flown.report.as_ref().is_some_and(|report| report.froze) && !self.aborted()
                && fs::rename(flight.join("warmup"), flight.join("warmup-frozen")).is_ok() {
                log(&*self.sink, "stdout", "Freecam: the game froze during the warm-up, so it flies once more. The compiled shaders are kept.".to_string());
                tokio::time::sleep(Duration::from_secs(2)).await;
                match self.fly(&console, true, flight, &cache, &settings).await {
                    Ok(again) => flown = again,
                    Err(message) => {
                        self.save(&console, flight, started_utc, Some(&flown), None, wiped);
                        return Err(message);
                    }
                }
            }
            let zones = flown.report.as_ref().map(|r| r.passes.iter().filter(|p| matches!(p.status.as_str(), "complete" | "contaminated")).count()).unwrap_or(0);
            if self.aborted() || zones == 0 {
                self.save(&console, flight, started_utc, Some(&flown), None, wiped);
                return Err(if self.aborted() { "Cancelled.".to_string() } else { self.failure("The warm-up flight finished no zone", &flown) });
            }
            warmup = Some(flown);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
        // The warm-up shows which console values this build does not offer.
        let closest = match &warmup {
            Some(flown) => freecam::closest_values(&flown.log),
            // A flight of a series flies with what its first flight found, so that all of them are the same run.
            None => self.warm.lock().ok().and_then(|kept| kept.clone()).filter(|_| self.series.is_object()).map(|warm| (warm.log, Vec::new()))
                .or_else(|| {
                    let files = freecam::earlier_warmup_log(&self.root, &self.slug, &console, &self.build_exe)?;
                    let text = files.iter().filter_map(|file| audit::read_log_tail(file, LOG_TAIL_BYTES).ok()).collect::<Vec<_>>().join("\n");
                    (!text.trim().is_empty()).then(|| (Arc::new(text), cut_logs(&files)))
                })
                // Flights from before Meridian chose the console ran as a Series X.
                .filter(|(text, _)| audit::other_console(text, console.id()).is_none())
                .map(|(text, cut)| {
                    // A build says at the start of its log which values it does not offer.
                    for note in cut_notes("Earlier warm-up", &cut) { log(&*self.sink, "stderr", format!("Freecam: {note}")); }
                    freecam::closest_values(&text)
                }).unwrap_or_default(),
        };
        if !closest.is_empty() {
            let profile = freecam::read_profile_settings(&self.fair_dir)
                .map_err(|err| format!("The kit's profile settings (storage\\settings\\settings.xml) could not be read: {}", err))?;
            freecam::write_title_settings(&freecam::with_closest(&ini, &closest), &profile, self.fps_cap, &flight.join("settings"))
                .map_err(|err| format!("Could not write the console settings: {}", err))?;
            for value in &closest {
                log(&*self.sink, "stdout", format!("Freecam: this build does not offer {} {}, so the measured flight uses {}, the closest available.", value.key, value.want, value.used));
            }
        }
        let measured = match self.fly(&console, false, flight, &cache, &settings).await {
            Ok(measured) => Flown { closest, ..measured },
            Err(message) => {
                // The warm-up flight is a result too.
                if warmup.is_some() { self.save(&console, flight, started_utc, warmup.as_ref(), None, wiped); }
                return Err(message);
            }
        };
        self.save(&console, flight, started_utc, warmup.as_ref(), Some(&measured), wiped);
        if self.aborted() { return Err("Cancelled.".to_string()); }
        match measured.report.as_ref().filter(|report| report.complete()) {
            Some(report) => {
                let low = report.low1.map(|fps| format!(", {:.1} FPS 1% low", fps)).unwrap_or_default();
                log(&*self.sink, "stdout", format!("Freecam: {} finished, {:.1} FPS average{}, {} frames.", label, report.fps.unwrap_or(0.0), low, report.frames));
                Ok(())
            }
            None => Err(self.failure("The measured flight is not complete", &measured)),
        }
    }

    fn failure(&self, what: &str, flown: &Flown) -> String {
        if let Some(stop) = &flown.guard_stop { return format!("{}: {}", what, stop.trim_end_matches('.')); }
        let report = flown.report.as_ref();
        let crash = audit::classify_crash(&flown.log, report.and_then(|r| r.game_exit_code));
        if crate::clean_room::shadow_enabled() {
            crate::clean_room::maybe_shadow_crash(
                &flown.log, report.and_then(|r| r.game_exit_code), false, None,
                report.is_some_and(|r| r.frames > 0), crash.as_ref().map(|item| item.code.as_str()),
            );
        }
        let cause = crash.map(|crash| format!("{}. {}", crash.title, crash.advice))
            .or_else(|| report.and_then(|r| r.reason.clone()))
            .or_else(|| flown.exit_note.map(str::to_string))
            .unwrap_or_else(|| format!("the Live Console shows what {} reported", self.backend.program()));
        format!("{}: {}", what, cause.trim_end_matches('.'))
    }

    /// The Activity Kit's save in the open world. Without one, the game stops at its first-start pages, which wait for a person.
    fn open_world_save(&self) -> Option<PathBuf> {
        self.fair_dir.parent().map(|kit| kit.join("saves").join("openworld")).filter(|save| save.is_dir())
    }

    /// The backend with everything a flight sets for it, ready to start.
    fn command(&self, console: &Console, plan: &freecam::Plan, folder: &Path) -> tokio::process::Command {
        let mut command = self.backend.command(plan);
        command.current_dir(folder)
            .stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        family::clear_family_env_tokio(&mut command);
        for name in prefix_env_names_to_clear(std::env::vars_os(), &self.prefixes) {
            command.env_remove(name);
        }
        // Not `std::env::vars`: it panics when any name or value is not valid Unicode, and that ended the flight's task.
        for (name, _) in std::env::vars_os().filter(|(name, _)| ["BENCH", "VIRAGE_"].iter().any(|p| name.to_string_lossy().to_ascii_uppercase().starts_with(p))) {
            command.env_remove(name);
        }
        for (name, value) in freecam::environment(&self.switches, &self.prefixes, console, self.fps_cap) {
            match value { Some(value) => command.env(name, value), None => command.env_remove(name) };
        }
        for (name, value) in &self.victory_env { command.env(name, value); }
        if let Some(game_dir) = plan.game_exe.parent().filter(|p| !p.as_os_str().is_empty()) {
            command.env("LARP_GAME_DIR", game_dir);
            for prefix in &self.prefixes {
                command.env(format!("{prefix}GAME_DIR"), game_dir);
            }
        }
        if let Some(dir) = &self.shader_replace { command.env("LARP_SHADER_REPLACE", dir); }
        command
    }

    /// Starts the memory watchdog. What it says when it stops the game goes into `stop`.
    fn watch_memory(&self, pid: u32, dir: &Path, stop: Arc<Mutex<Option<String>>>) -> memguard::MemGuardHandle {
        let sink = self.sink.clone();
        memguard::start(pid, bench_game_names(&self.build_exe.to_string_lossy(), &self.game_exe.to_string_lossy()),
            None, dir.to_path_buf(), memguard::MemGuardConfig::default(), move |report| {
                let message = memguard_message(report);
                if !report.killed.is_empty() { if let Ok(mut said) = stop.lock() { *said = Some(message.clone()); } }
                log(&*sink, "stderr", message);
            })
    }

    /// Starts the game for a route that a person records by hand, up to the end of the recorder. What the runner
    /// says goes to the page as `recorder:state`; `orders` are the lines for its stdin.
    async fn record(self, console: Console, orders: tokio::sync::mpsc::UnboundedReceiver<String>) {
        let mut slot = self.release_on_drop();
        let result = self.run_recorder(console, orders).await;
        self.release();
        slot.released = true;
        if let Err(message) = &result { log(&*self.sink, "stderr", format!("Route recorder: {}", message)); }
        self.sink.send("recorder:state", json!({"phase": "closed", "ok": result.is_ok(), "error": result.err()}));
    }

    async fn run_recorder(&self, console: Console, mut orders: tokio::sync::mpsc::UnboundedReceiver<String>) -> Result<(), String> {
        use tokio::io::AsyncWriteExt;
        let stamp: String = memguard::utc_now_rfc3339().chars().filter(|c| c.is_ascii_alphanumeric()).collect();
        let folder = self.root.join("recordings").join(format!("{}-{}", stamp, self.slug));
        let (cache_dir, _, settings) = self.console_files(&console, &folder)?;
        let plan = freecam::Plan { build_exe: self.build_exe.clone(), game_exe: self.game_exe.clone(), console, prefixes: self.prefixes.clone(),
            title_settings: Some(settings), save: self.open_world_save(), cache_dir, runs_dir: folder.clone() };
        tokio::task::block_in_place(|| self.backend.prepare(&plan))?;
        let mut command = self.command(&console, &plan, &folder);
        command.stdin(std::process::Stdio::piped());
        if let Ok(mut status) = self.job_status.lock() {
            *status = json!({"state": "RECORDER", "running": true, "elapsed": 0.0, "scene": "Route recorder", "label": "Route recorder"});
        }
        if self.aborted() { return Err("Cancelled.".into()); }
        let mut child = no_window_async(&mut command).spawn().map_err(|err| format!("Could not start {}: {}", self.backend.program(), err))?;
        if let Ok(mut pid) = self.job_pid.lock() { *pid = child.id(); }
        if let Ok(mut started) = self.started_at.lock() { *started = Some(Instant::now()); }
        if self.aborted() { let _ = child.start_kill(); }

        let writer = child.stdin.take().map(|mut pipe| tokio::spawn(async move {
            while let Some(order) = orders.recv().await {
                if pipe.write_all(format!("{order}\n").as_bytes()).await.is_err() || pipe.flush().await.is_err() { break; }
            }
        }));
        let stderr = child.stderr.take().map(|pipe| tokio::spawn(forward(self.sink.clone(), pipe, "stderr", |_| true)));
        let stdout = child.stdout.take().map(|pipe| {
            let sink = self.sink.clone();
            tokio::spawn(forward(self.sink.clone(), pipe, "stdout", move |line| {
                let Ok(said @ Value::Object(_)) = serde_json::from_str::<Value>(line) else { return true };
                sink.send("recorder:state", said);
                false
            }))
        });
        let stop = Arc::new(Mutex::new(None::<String>));
        let guard = child.id().map(|pid| self.watch_memory(pid, &folder, stop.clone()));
        let exit = child.wait().await.ok().and_then(|status| status.code()).unwrap_or(-1);
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Some(guard) = guard { let _ = tokio::task::spawn_blocking(move || guard.stop()).await; }
        if let Some(writer) = writer { writer.abort(); }
        for task in [stdout, stderr].into_iter().flatten() { let _ = tokio::time::timeout(Duration::from_secs(5), task).await; }

        if let Some(message) = stop.lock().ok().and_then(|mut said| said.take()) { return Err(message); }
        if self.aborted() { return Err("Cancelled.".into()); }
        if exit == 0 { return Ok(()); }
        let note = self.backend.explain_exit(exit);
        let reason = self.backend.read(&folder, exit, note).ok().and_then(|landed| landed.report.reason);
        Err(reason.or(note.map(str::to_string)).unwrap_or_else(|| format!("{} ended with code {}.", self.backend.program(), exit)))
    }

    /// One start of the backend, up to its end.
    async fn fly(&self, console: &Console, warmup: bool, flight: &Path, cache: &Path, settings: &Path) -> Result<Flown, String> {
        if self.aborted() { return Err("Cancelled.".to_string()); }
        let runs_dir = flight.join(if warmup { "warmup" } else { "measured" });
        fs::create_dir_all(&runs_dir).map_err(|err| format!("Could not create {}: {}", display_path(&runs_dir), err))?;
        let plan = freecam::Plan {
            build_exe: self.build_exe.clone(), game_exe: self.game_exe.clone(),
            console: *console, prefixes: self.prefixes.clone(), title_settings: Some(settings.to_path_buf()), save: self.open_world_save(), cache_dir: cache.to_path_buf(),
            runs_dir: runs_dir.clone(),
        };
        // It copies the save. In place, and the other tasks of this thread go to another one meanwhile.
        tokio::task::block_in_place(|| self.backend.prepare(&plan))?;
        let settings_sha256 = tokio::task::block_in_place(|| enforced_settings_sha256(settings));
        let mut command = self.command(console, &plan, flight);
        if self.backend.stop_line().is_some() { command.stdin(std::process::Stdio::piped()); }
        let which = if warmup { "Warm-up" } else { "Measured" };
        self.set_live(console.label(), warmup, "Starting");
        self.note(json!({"phase": if warmup { "warmup" } else { "measured" }, "scene": "Starting", "progress": 0.0, "live_fps": null, "frametime": null, "draws": null, "vram": null}));
        let mut child = no_window_async(&mut command).spawn().map_err(|err| format!("Could not start {}: {}", self.backend.program(), err))?;
        if let Ok(mut pid) = self.job_pid.lock() { *pid = child.id(); }
        if let Ok(mut started) = self.started_at.lock() { *started = Some(Instant::now()); }
        // An Abort that came in before the PID was stored has not killed anything yet.
        if self.aborted() { let _ = child.start_kill(); }
        log(&*self.sink, "stdout", format!("Freecam: {} flight started. The first start can take long while shaders compile.", which));

        let stderr_task = child.stderr.take().map(|pipe| tokio::spawn(forward(self.sink.clone(), pipe, "stderr", |_| true)));
        let stdout_task = child.stdout.take().map(|pipe| {
            let (sink, status, backend, record) = (self.sink.clone(), self.job_status.clone(), self.backend.clone(), self.record.clone());
            tokio::spawn(forward(self.sink.clone(), pipe, "stdout", move |line| {
                // Progress is shown as such. The runner says the same in words on stderr.
                let Some(progress) = backend.progress(line) else { return true };
                let scene = format!("{} zone {}/{}, {}", which, progress.zone, progress.zones, progress.phase);
                update_job_metric(&status, "scene", &scene);
                if let Some(record) = &record { record.set(json!({"scene": scene, "progress": progress.fraction})); }
                sink.send("run:telemetry", json!({"scene": scene, "progress": progress.fraction}));
                false
            }))
        });
        let guard_stop = Arc::new(Mutex::new(None::<String>));
        let guard = child.id().map(|pid| self.watch_memory(pid, &runs_dir, guard_stop.clone()));
        let load = child.id().and_then(|pid| flight_load::Sampler::start(pid, &runs_dir));

        let runner_pid = child.id();
        let tracked_names = bench_game_names(&self.build_exe.to_string_lossy(), &self.game_exe.to_string_lossy());
        let mut owned_pids: std::collections::BTreeSet<u32> = std::collections::BTreeSet::new();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut stopped = false;
        let mut settings_tampered: Option<String> = None;
        // Open up to the end: a closed stdin is not a stop for the backend, and `stop` is written to it.
        let mut stdin = child.stdin.take();
        let mut end_at = None::<Instant>;
        let exit = loop {
            tokio::select! {
                result = child.wait() => break result.ok().and_then(|status| status.code()).unwrap_or(-1),
                _ = tick.tick() => {
                    if let Some(rpid) = runner_pid {
                        let names = tracked_names.clone();
                        if let Ok(found) = tokio::task::spawn_blocking(move || {
                            let snap = memguard::process_snapshot();
                            memguard::tree_targets(&snap, rpid, &names)
                        }).await {
                            for pid in found {
                                if pid != rpid {
                                    owned_pids.insert(pid);
                                }
                            }
                        }
                    }
                    if settings_tampered.is_none() {
                        if let Some(expected) = &settings_sha256 {
                            let (runs_dir_chk, settings_chk, expected_chk) = (runs_dir.clone(), settings.to_path_buf(), expected.clone());
                            if let Some(reason) = tokio::task::spawn_blocking(move || verify_runtime_settings(&runs_dir_chk, &settings_chk, &expected_chk))
                                .await
                                .ok()
                                .flatten()
                            {
                                log(&*self.sink, "stderr", format!("Freecam: {reason}"));
                                settings_tampered = Some(reason);
                            }
                        }
                    }
                    let (dir, backend) = (runs_dir.clone(), self.backend.clone());
                    let sample = tokio::task::spawn_blocking(move || {
                        let log = backend.live_log(&dir)?;
                        let tail = audit::read_log_tail(&log, 16 * 1024).ok()?;
                        last_sample(&audit::strip_ansi(&tail))
                    }).await.ok().flatten();
                    let vram = load.as_ref().and_then(|sampler| sampler.vram_mb());
                    let metrics = flight_metrics(sample, vram);
                    if let Ok(mut status) = self.job_status.lock() {
                        for key in ["fps", "frametime", "draws", "vram"] {
                            status[key] = metrics[key].clone();
                        }
                    }
                    if let Some(record) = &self.record {
                        record.set(json!({"live_fps": metrics["fps"].as_str().and_then(|v| v.parse::<f64>().ok()),
                            "frametime": metrics["frametime"], "draws": metrics["draws"], "vram": metrics["vram"]}));
                    }
                    self.sink.send("run:telemetry", metrics);
                    if let Some(record) = &self.record { record.save(); }
                    if !stopped && self.aborted() {
                        stopped = true;
                        if self.record.as_ref().is_some_and(|record| record.cancel_requested()) {
                            log(&*self.sink, "stderr", "Freecam: stopped from another Meridian window or program.".to_string());
                        }
                        // A backend that knows the word ends itself: it gives the camera back, keeps the zones that
                        // are done and closes the game. Ended from outside, all of the flight is lost.
                        let asked = match (self.backend.stop_line(), stdin.as_mut()) {
                            (Some(line), Some(pipe)) => {
                                use tokio::io::AsyncWriteExt;
                                pipe.write_all(format!("{line}\n").as_bytes()).await.is_ok() && pipe.flush().await.is_ok()
                            }
                            _ => false,
                        };
                        if asked {
                            log(&*self.sink, "stdout", format!("Freecam: asked {} to stop. It keeps the zones that are done and closes the game.", self.backend.program()));
                            end_at = Some(Instant::now() + STOP_GRACE);
                        } else if let Some(pid) = child.id() {
                            kill_tree(pid).await;
                        }
                    }
                    if end_at.is_some_and(|at| Instant::now() >= at) {
                        end_at = None;
                        log(&*self.sink, "stderr", format!("Freecam: {} did not end by itself, so it is ended now.", self.backend.program()));
                        if let Some(pid) = child.id() { kill_tree(pid).await; }
                    }
                }
            }
        };
        if let Ok(mut pid) = self.job_pid.lock() { *pid = None; }
        if let Some(guard) = guard { let _ = tokio::task::spawn_blocking(move || guard.stop()).await; }
        if let Some(load) = load { let _ = tokio::task::spawn_blocking(move || load.stop()).await; }
        for task in [stdout_task, stderr_task].into_iter().flatten() { let _ = tokio::time::timeout(Duration::from_secs(5), task).await; }
        {
            let (names, sink) = (tracked_names.clone(), self.sink.clone());
            let mut owned = owned_pids;
            let cleanup = tokio::task::spawn_blocking(move || {
                ensure_runner_tree_closed(runner_pid, &names, &mut owned, which, &*sink)
            }).await.map_err(|err| err.to_string())?;
            cleanup?;
        }

        let exit_note = self.backend.explain_exit(exit).filter(|_| exit != 0 && !self.aborted());
        if let Some(meaning) = exit_note {
            log(&*self.sink, "stderr", format!("Freecam: {} ended with code {}. {}", self.backend.program(), exit, meaning));
        }
        if settings_tampered.is_none() {
            if let Some(expected) = &settings_sha256 {
                let (runs_dir_chk, settings_chk, expected_chk) = (runs_dir.clone(), settings.to_path_buf(), expected.clone());
                if let Some(reason) = tokio::task::spawn_blocking(move || verify_runtime_settings(&runs_dir_chk, &settings_chk, &expected_chk))
                    .await
                    .ok()
                    .flatten()
                {
                    log(&*self.sink, "stderr", format!("Freecam: {reason}"));
                    settings_tampered = Some(reason);
                }
            }
        }
        let backend = self.backend.clone();
        let read = tokio::task::spawn_blocking(move || backend.read(&runs_dir, exit, exit_note)).await.map_err(|err| err.to_string())?;
        let mut flown = read.map(|landed| {
            Flown {
                report: Some(landed.report), log: landed.log, cut: landed.cut, exit_note: landed.exit_note,
                guard_stop: None, closest: Vec::new(), settings_sha256: settings_sha256.clone(), settings_tampered: settings_tampered.clone(),
            }
        }).unwrap_or_else(|err| {
            if !self.aborted() { log(&*self.sink, "stderr", format!("Freecam: {}", err)); }
            Flown {
                report: None, log: String::new(), cut: Vec::new(), exit_note, guard_stop: None, closest: Vec::new(),
                settings_sha256, settings_tampered,
            }
        });
        for note in cut_notes(&format!("{which} flight"), &flown.cut) { log(&*self.sink, "stderr", format!("Freecam: {note}")); }
        flown.guard_stop = guard_stop.lock().ok().and_then(|mut said| said.take());
        Ok(flown)
    }

    /// `write_results`, from a flight's task: reading the frames and checking the logs can take seconds.
    fn save(&self, console: &Console, flight: &Path, started_utc: &str, warmup: Option<&Flown>, measured: Option<&Flown>, wiped: Option<bool>) {
        tokio::task::block_in_place(|| self.write_results(console, flight, started_utc, warmup, measured, wiped));
    }

    /// Writes freecam.json (numbers) and gate_receipt.json (log check) into the flight folder.
    fn write_results(&self, console: &Console, flight: &Path, started_utc: &str, warmup: Option<&Flown>, measured: Option<&Flown>, wiped: Option<bool>) {
        let meta = freecam::Meta { build: &self.name, console: *console, fps_cap: self.fps_cap, started_utc, tool: self.backend.tool() };
        let warm_report = warmup.and_then(|flown| flown.report.as_ref());
        let report = measured.and_then(|flown| flown.report.as_ref());
        let mut summary = freecam::summary(&meta, warm_report, report);
        self.backend.describe(&mut summary);
        summary["slug"] = json!(self.slug);
        summary["finished_utc"] = json!(memguard::utc_now_rfc3339());
        // Which kit rules it flew with; flights without this are from before the rules had a version.
        summary["rules"] = self.switches["rules"].clone();
        summary["nvidia_heap"] = json!(self.nvidia_heap);
        summary["cancelled"] = json!(self.aborted());
        summary["series"] = self.series.clone();
        let settings_source = measured.or(warmup);
        let settings_sha256 = settings_source.and_then(|f| f.settings_sha256.clone());
        let warmup_tampered = warmup.and_then(|f| f.settings_tampered.as_ref()).map(|r| format!("warm-up: {r}"));
        let measured_tampered = measured.and_then(|f| f.settings_tampered.as_ref()).cloned();
        let settings_tampered = match (warmup_tampered, measured_tampered) {
            (Some(w), Some(m)) => Some(format!("{w}; {m}")),
            (w, m) => m.or(w),
        };
        let settings_enforced = settings_sha256.is_some() && settings_tampered.is_none();
        summary["settings_sha256"] = json!(settings_sha256);
        summary["settings_enforced"] = json!(settings_enforced);
        if let Some(reason) = &settings_tampered {
            summary["settings_tampered"] = json!(reason);
            summary["comparable"] = json!(false);
        }
        // A flight of a series without its own warm-up builds on the one before it.
        let warm = match warmup {
            Some(flown) => {
                let warm = Some(Warm { log: Arc::new(flown.log.clone()), wiped, cut: flown.cut.clone() });
                if let Ok(mut kept) = self.warm.lock() { *kept = warm.clone(); }
                warm
            }
            None => self.warm.lock().ok().and_then(|kept| kept.clone()).filter(|_| self.series.is_object()),
        };
        if report.is_some() {
            let round = flight.join("measured");
            summary["quality"] = crate::quality::of(&round);
            freecam::note_background(&mut summary, flight_points::background(&round));
            if summary["background"]["busy"] == true {
                log(&*self.sink, "stderr", format!("Freecam: other programs loaded the PC during the flight, so the result is marked: {}.", flight_points::busy_programs(&round).join(", ")));
            }
        }
        summary["note"] = json!(measured.or(warmup).and_then(|flown| flown.exit_note));
        if let Some(flown) = measured.or(warmup) {
            if !flown.report.as_ref().is_some_and(|r| r.complete()) {
                // The game's exit code only says that it was ended, so it is no crash.
                if let Some(stop) = &flown.guard_stop {
                    summary["watchdog"] = json!(stop);
                    summary["note"] = Value::Null;
                } else if let Some(crash) = audit::classify_crash(&flown.log, flown.report.as_ref().and_then(|r| r.game_exit_code)) {
                    summary["crash"] = json!({"code": crash.code, "title": crash.title, "advice": crash.advice});
                }
                if crate::clean_room::shadow_enabled() {
                    crate::clean_room::maybe_shadow_crash(
                        &flown.log,
                        flown.report.as_ref().and_then(|r| r.game_exit_code),
                        flown.guard_stop.is_some(),
                        crate::clean_room::shadow_frames_csv(flight).as_deref(),
                        flown.report.as_ref().is_some_and(|r| r.frames > 0),
                        summary["crash"]["code"].as_str(),
                    );
                }
            }
        }
        if let Some(measured) = measured.filter(|flown| flown.report.is_some()) {
            // What the build said it ran with, to compare two flights setting by setting.
            let used = audit::last_readback(&measured.log);
            summary["settings"] = if used.is_empty() { Value::Null } else { json!(used) };
            // Rules that cannot be read are no rules: the flight is held, never passed on what is left.
            let mut unread: Vec<String> = Vec::new();
            let expect_name = format!("{}.expect", console.id());
            let expect = fs::read_to_string(self.fair_dir.join("profiles").join(&expect_name)).unwrap_or_default();
            let cuts: Option<Value> = fs::read_to_string(self.fair_dir.join("cuts.json")).ok()
                .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok());
            if cuts.as_ref().is_none_or(|cuts| !cuts.get("cuts").is_some_and(Value::is_array)) { unread.push("cuts.json".to_string()); }
            let cuts = cuts.unwrap_or(Value::Null);
            let mut expect = audit::parse_expect(&expect);
            if expect.is_empty() { unread.push(format!("profiles\\{expect_name}")); }
            for value in &measured.closest { expect.insert(value.key.clone(), value.used.clone()); }
            summary["closest_values"] = json!(measured.closest);
            let mut checked = audit::audit(&audit::Input {
                cold_log: warm.as_ref().map(|warm| warm.log.as_str()).unwrap_or(""),
                measured_log: &measured.log,
                console: console.id(),
                expect: &expect,
                cuts: &audit::parse_cuts(&cuts),
                fps_cap: self.fps_cap,
                frames: report.map(|r| r.frames).unwrap_or(0),
                cold_cache_wiped: warm.as_ref().and_then(|warm| warm.wiped),
                frame_generation_off: crate::quality::frame_generation_off(&summary["quality"]),
                completed: report.is_some_and(|r| r.complete()),
            });
            if !unread.is_empty() {
                checked.add_note(&format!("the fair-test rules could not be read ({})", unread.join(", ")));
            }
            if let Some(values) = freecam::substitutes(&summary) {
                checked.add_note(&format!("this build does not offer the console's value, so the flight used {values}"));
            }
            if let Some(note) = freecam::qfv_note(&self.victory_env) {
                checked.findings.push(audit::Finding { what: note.into(), evidence: String::new() });
            }
            if let Some(reason) = &settings_tampered {
                checked.valid = false;
                checked.findings.push(audit::Finding {
                    what: "settings.ini changed during the flight".into(),
                    evidence: reason.clone(),
                });
            }
            let cut: Vec<String> = warm.iter().flat_map(|warm| cut_notes("Warm-up flight", &warm.cut))
                .chain(cut_notes("Measured flight", &measured.cut)).collect();
            let run_status = if report.is_some_and(|r| r.complete()) { "COMPLETED" } else { "FAILED" };
            let run_dir = flight.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut receipt = checked.to_json(&run_dir, &memguard::utc_now_rfc3339(), run_status);
            receipt["closest_values"] = json!(measured.closest);
            receipt["comparable"] = summary["comparable"].clone();
            receipt["settings_sha256"] = summary["settings_sha256"].clone();
            receipt["settings_enforced"] = summary["settings_enforced"].clone();
            if let Some(reason) = &settings_tampered {
                receipt["settings_tampered"] = json!(reason);
            }
            receipt["rules"] = self.switches["rules"].clone();
            receipt["cut_logs"] = json!(cut);
            if crate::clean_room::shadow_enabled() {
                crate::clean_room::maybe_shadow_audit(
                    &crate::clean_room::LegacyAuditView {
                        overall: if checked.valid { "VALID" } else { "INVALID" },
                        finding_count: checked.findings.len(),
                        manual_review: false,
                        crash_code: summary["crash"]["code"].as_str(),
                        frames: report.map(|r| r.frames).unwrap_or(0),
                        completed: report.is_some_and(|r| r.complete()),
                        console: console.id(),
                        cold_log: warm.as_ref().map(|warm| warm.log.as_str()).unwrap_or(""),
                        measured_log: &measured.log,
                        game_exit_code: report.and_then(|r| r.game_exit_code),
                        watchdog: measured.guard_stop.is_some(),
                    },
                    flight,
                );
            }
            summary["check"] = json!({
                "valid": checked.valid,
                "frames": receipt["frames"],
                "kv_receipt": receipt["kv_receipt"],
                "notes": receipt["notes"],
                "findings": checked.findings.iter().map(|f| json!({"what": f.what, "evidence": f.evidence})).collect::<Vec<_>>(),
                "cut_logs": cut,
            });
            self.write_json(&flight.join("gate_receipt.json"), &receipt);
        }
        summary["hardware"] = json!(run_hardware(&read_state()));
        self.write_json(&flight.join("freecam.json"), &summary);
    }

    fn write_json(&self, path: &Path, value: &Value) {
        let result = serde_json::to_string_pretty(value).map_err(|err| err.to_string())
            .and_then(|body| fs::write(path, body).map_err(|err| err.to_string()));
        if let Err(err) = result { log(&*self.sink, "stderr", format!("Freecam: could not write {}: {}", display_path(path), err)); }
    }
}

/// Sends each line of a pipe to the Live Console. Reads bytes, so a line that is not UTF-8 cannot
/// stop the reading and block the child.
/// `on_line` says whether the line goes into the log too.
async fn forward(sink: Arc<dyn EventSink>, pipe: impl tokio::io::AsyncRead + Unpin, stream: &'static str, mut on_line: impl FnMut(&str) -> bool) {
    use tokio::io::{AsyncBufReadExt, BufReader};
    let mut lines = BufReader::new(pipe).split(b'\n');
    while let Ok(Some(bytes)) = lines.next_segment().await {
        let line = String::from_utf8_lossy(&bytes).trim_end().to_string();
        if on_line(&line) { log(&*sink, stream, line); }
    }
}

#[derive(Debug, PartialEq)]
struct FlightSample {
    fps: f64,
    frame_ms: Option<f64>,
    draws: Option<f64>,
}

/// Only combine counters from the same game log line. Builds vary in what they print.
fn last_sample(log: &str) -> Option<FlightSample> {
    log.lines().rev().find_map(|line| {
        let lower = line.to_ascii_lowercase();
        let before = |unit: &str| {
            let prefix = lower.split_once(unit)?.0;
            let number = prefix.rsplit(|c: char| !(c.is_ascii_digit() || c == '.')).next()?;
            number.parse::<f64>().ok().filter(|n| n.is_finite())
        };
        let fps = before(" fps")?;
        (0.5..=2000.0).contains(&fps).then(|| FlightSample {
            fps, frame_ms: before(" ms/frame"), draws: before(" draws/frame"),
        })
    })
}

fn flight_metrics(sample: Option<FlightSample>, vram: Option<u64>) -> Value {
    let sample = sample.as_ref();
    json!({
        "fps": sample.map_or_else(|| "-".into(), |v| format!("{:.1}", v.fps)),
        "frametime": sample.and_then(|v| v.frame_ms).map_or_else(|| "-".into(), |v| format!("{v} ms")),
        "draws": sample.and_then(|v| v.draws).map_or_else(|| "-".into(), |v| v.to_string()),
        "vram": vram.map_or_else(|| "-".into(), |mb| format!("{mb} MB")),
    })
}

/// Reads the Freecam state synchronously; shared by the Tauri command and the egui bridge.
pub(crate) fn freecam_state_sync() -> Value {
    let st = read_state();
    let project = active_project(&st);
    let root = flights_root(project);
    let mut history = if root.as_os_str().is_empty() { Vec::new() } else { freecam::history(&root) };
    for flight in history.iter_mut() {
        flight["outcome"] = outcome::of_flight(flight);
        flight["fidelity"] = crate::fidelity::of(flight);
        flight["track_group"] = freecam::track_group(flight);
    }
    let own = runner::find_tool(project, std::env::current_exe().ok().as_deref());
    let routes = routes::list(project, own.as_ref().ok().map(|tool| tool.exe.as_path()));
    let route = routes::chosen(project, &routes).map(|route| display_path(&route.file));
    json!({"runner": {"ok": own.is_ok(), "message": own.err().map(|err| err.to_string())}, "routes": routes, "route": route, "root": root.to_string_lossy(),
        "game": text(project, "game"), "history": history})
}

#[tauri::command]
pub(crate) async fn freecam_state() -> Value {
    tokio::task::spawn_blocking(freecam_state_sync).await.unwrap_or(Value::Null)
}

/// Starts the game with the route recorder. `console`: "series-s" or "series-x".
#[tauri::command]
pub(crate) async fn start_recorder(app: AppHandle, state: State<'_, AppState>, slug: String, console: String, fps_cap: u32) -> Result<Value, String> {
    start_recorder_with(Arc::new(app), &*state, slug, console, fps_cap).await
}

/// Starts the route recorder for the native egui front end, with its own event sink.
pub(crate) async fn start_recorder_for_egui(sink: Arc<dyn EventSink>, state: &AppState, slug: String, console: String, fps_cap: u32) -> Result<Value, String> {
    start_recorder_with(sink, state, slug, console, fps_cap).await
}

async fn start_recorder_with(sink: Arc<dyn EventSink>, state: &AppState, slug: String, console: String, fps_cap: u32) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    let console = match Console::parse(&console) { Ok(console) => console, Err(message) => return refuse(message) };
    let parts = AppStateParts::from(state);
    let free = || may_start(parts.job_pid.lock().ok().and_then(|pid| *pid), parts.build_active.lock().map(|active| *active).unwrap_or(false));
    if let Err(message) = free() { return refuse(message.to_string()); }
    if let Ok(mut flag) = parts.abort_flag.lock() { *flag = false; }
    let lock = match run_record::lock_for_app() { Ok(lock) => lock, Err(message) => return refuse(message) };
    let parts_for_prepare = parts.clone();
    let sink_for_prepare = sink.clone();
    let prepared = tokio::task::spawn_blocking(move || {
        let stamp: String = memguard::utc_now_rfc3339().chars().filter(|c| c.is_ascii_digit()).collect();
        let project = active_project(&read_state()).clone();
        // Without the right to record frame times too: the recorder measures nothing, and the runner does not ask for it.
        let recorder = runner::Runner::to_record(&project, std::env::current_exe().ok().as_deref(), format!("route-{stamp}"))?;
        fs::create_dir_all(routes::own_folder(&project)).map_err(|err| format!("Could not create the folder for routes: {}", err))?;
        prepare(sink_for_prepare, parts_for_prepare, slug, fps_cap, true, None, false, None, None, Some(Arc::new(recorder)))
    }).await.map_err(|err| err.to_string())?;
    let flight = match prepared { Ok(flight) => Flight { lock, ..flight }, Err(message) => return refuse(message) };
    {
        let mut active = parts.build_active.lock().map_err(|_| "Meridian's run state is broken. Restart Meridian.".to_string())?;
        if let Err(message) = may_start(parts.job_pid.lock().ok().and_then(|pid| *pid), *active) { return refuse(message.to_string()); }
        *active = true;
    }
    let (orders, inbox) = tokio::sync::mpsc::unbounded_channel();
    if let Ok(mut recorder) = state.recorder.lock() { *recorder = Some(orders); }
    tokio::spawn(flight.record(console, inbox));
    Ok(json!({"ok": true}))
}

/// `what`: "record", "end", "save", "discard" or "stop". `name` is for "save".
#[tauri::command]
pub(crate) fn tell_recorder(state: State<'_, AppState>, what: String, name: String) -> Value {
    let sent = routes::order(&what, &name).and_then(|order| {
        let recorder = state.recorder.lock().map_err(|err| err.to_string())?;
        recorder.as_ref().and_then(|orders| orders.send(order).ok()).ok_or_else(|| "The route recorder is not running.".to_string())
    });
    match sent { Ok(()) => json!({"ok": true}), Err(message) => json!({"ok": false, "message": message}) }
}

/// The flight folder that the page named. Only one of Meridian's own flights, so the page cannot reach another folder.
pub(crate) fn own_flight(root: &Path, dir: &str) -> Result<PathBuf, String> {
    let flight = PathBuf::from(dir.trim());
    let real = |path: &Path| fs::canonicalize(path).ok();
    if real(root).is_none() || flight.parent().and_then(real) != real(root) || !flight.join("freecam.json").is_file() {
        return Err(format!("Not a freecam flight: {}", display_path(&flight)));
    }
    Ok(flight)
}

/// Packs the results of a flight that has no ZIP, such as one an older Meridian flew.
#[tauri::command]
pub(crate) async fn zip_flight(dir: String) -> Value {
    let project = active_project(&read_state()).clone();
    let root = flights_root(&project);
    let packed = tokio::task::spawn_blocking(move || flight_zip::write(&own_flight(&root, &dir)?, &project)).await.unwrap_or_else(|err| Err(err.to_string()));
    match packed {
        Ok((zip, _)) => json!({"ok": true, "zip": display_path(&zip)}),
        Err(message) => json!({"ok": false, "message": message}),
    }
}

/// `consoles`: "series-s", "series-x" or "both". Refuses with a message when something is wrong.
#[tauri::command]
pub(crate) async fn start_freecam(app: AppHandle, state: State<'_, AppState>, slug: String, consoles: String, fps_cap: u32, skip_warmup: bool, repeats: u32, wait_idle: bool) -> Result<Value, String> {
    start_freecam_with(Arc::new(app), AppStateParts::from(&*state), slug, consoles, fps_cap, skip_warmup, repeats, wait_idle).await
}

/// Starts a Freecam flight for the native egui front end, with its own event sink.
pub(crate) async fn start_freecam_for_egui(sink: Arc<dyn EventSink>, state: &AppState, slug: String, consoles: String, fps_cap: u32, skip_warmup: bool, repeats: u32, wait_idle: bool) -> Result<Value, String> {
    start_freecam_with(sink, AppStateParts::from(state), slug, consoles, fps_cap, skip_warmup, repeats, wait_idle).await
}

async fn start_freecam_with(sink: Arc<dyn EventSink>, parts: AppStateParts, slug: String, consoles: String, fps_cap: u32, skip_warmup: bool, repeats: u32, wait_idle: bool) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    if parts.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false) { return refuse("A run is already active.".into()); }
    let consoles = match consoles.as_str() {
        "both" => vec![Console::S, Console::X],
        one => match Console::parse(one) {
            Ok(console) => vec![console],
            Err(message) => return refuse(message),
        },
    };
    let (pid, active) = (parts.job_pid.lock().ok().and_then(|pid| *pid), parts.build_active.lock().map(|active| *active).unwrap_or(false));
    if let Err(message) = may_start(pid, active) { return refuse(message.to_string()); }
    if let Ok(mut flag) = parts.abort_flag.lock() { *flag = false; }
    launch_flight(sink, parts, slug, consoles, fps_cap, skip_warmup, (repeats, wait_idle), None, false).await
}

/// Ends the active flight for the native egui front end, as `abort_active_run` does for Tauri.
pub(crate) async fn abort_flight(state: &AppState) -> Result<Value, String> {
    if let Some(run) = run_record::runs().elsewhere() {
        // A build does not look for the cancel file.
        return Ok(match run["run_id"].as_str().filter(|_| run["kind"] == "freecam" || run["kind"] == "kit") {
            Some(id) => match run_record::runs().request_cancel(id) {
                Ok(()) => json!({"ok": true, "message": "Abort requested"}),
                Err(err) => json!({"ok": false, "message": format!("Could not ask the other run to stop: {}", err)}),
            },
            None => json!({"ok": false, "message": "This was not started in this window, and Abort cannot reach it now. Stop it where it was started."}),
        });
    }
    let again = state.abort_flag.lock().map(|flag| *flag).unwrap_or(false);
    if let Ok(mut ab) = state.abort_flag.lock() { *ab = true; }
    if let Ok(mut q) = state.queue_running.lock() { *q = false; }
    let flying = state.job_pid.lock().ok().is_some_and(|pid| pid.is_some())
        && state.job_status.lock().ok().is_some_and(|status| flight_is_stopped_by_itself(&status));
    // The flight sees the flag and asks its runner to stop, which keeps the zones that are done and closes the
    // game. Ended from here, all of the flight is lost. A second Abort ends it at once.
    if flying && !again {
        return Ok(json!({"ok": true, "message": "Abort requested. The flight closes the game; press Abort again to end it at once."}));
    }
    let pids = [state.job_pid.lock().ok().and_then(|g| *g), state.build_pid.lock().ok().and_then(|g| *g)];
    for pid in pids.into_iter().flatten() { kill_tree(pid).await; }
    if let Ok(mut guard) = state.job_pid.lock() { *guard = None; }
    if let Ok(mut st) = state.job_status.lock() { *st = json!({}); }
    if let Ok(mut started) = state.started_at.lock() { *started = None; }
    Ok(json!({"ok": true, "message": "Abort requested"}))
}

/// The names of the logs that are longer than what is read of them.
pub(crate) fn cut_logs(files: &[PathBuf]) -> Vec<String> {
    files.iter().filter(|file| fs::metadata(file).is_ok_and(|meta| meta.len() > LOG_TAIL_BYTES))
        .filter_map(|file| Some(file.file_name()?.to_string_lossy().into_owned())).collect()
}

/// Says of each of these logs that only its end was read. `which`: "Warm-up flight", "Measured flight".
fn cut_notes(which: &str, cut: &[String]) -> Vec<String> {
    cut.iter().map(|name| format!("{which}: only the last {} MB of {name} was read, as the file is longer. What the build printed before that was not checked.",
        LOG_TAIL_BYTES >> 20)).collect()
}

/// Starts a queued freecam flight with the default console settings, 240 fps cap and warm-up.
pub(crate) async fn start_selected_flight(app: AppHandle, state: &AppState, item: Value, queue_mode: bool, console: Console) -> Result<Value, String> {
    let slug = text(&item, "slug").to_string();
    launch_flight(Arc::new(app), AppStateParts::from(state), slug, vec![console], 240, false, (1, false), Some(item), queue_mode).await
}

async fn launch_flight(sink: Arc<dyn EventSink>, parts: AppStateParts, slug: String, consoles: Vec<Console>, fps_cap: u32, skip_warmup: bool, (repeats, wait_idle): (u32, bool), selected: Option<Value>, queue_mode: bool) -> Result<Value, String> {
    let refuse = |message: String| Ok(json!({"ok": false, "message": message}));
    if parts.job_pid.lock().map(|pid| pid.is_some()).unwrap_or(false) { return refuse("A run is already active.".into()); }
    let queue_item_id = selected.as_ref().and_then(|item| item.get("id")).and_then(|v| v.as_str())
        .filter(|id| !id.is_empty()).map(|id| id.to_string());
    let lock = match run_record::lock_for_app() {
        Ok(lock) => lock,
        Err(message) => {
            set_queue_status(queue_item_id.as_deref(), "error", &message);
            return refuse(message);
        }
    };
    let mut flight = {
        let parts_for_prepare = parts.clone();
        let item_id_for_prepare = queue_item_id.clone();
        match tokio::task::spawn_blocking(move || prepare(sink, parts_for_prepare, slug, fps_cap, skip_warmup, selected, queue_mode, item_id_for_prepare, None, None)).await.map_err(|err| err.to_string())? {
            Ok(flight) => flight,
            Err(message) => {
                if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "error", &message); }
                return refuse(message);
            }
        }
    };
    flight.lock = lock;
    flight.repeats = repeats.clamp(1, MOST_REPEATS);
    flight.wait_idle = wait_idle;
    // Abort while the checks above ran.
    if parts.abort_flag.lock().map(|flag| *flag).unwrap_or(false) {
        set_queue_status(queue_item_id.as_deref(), "cancelled", "Cancelled.");
        return refuse("Cancelled.".into());
    }
    {
        let mut active = parts.build_active.lock().map_err(|_| "Meridian's run state is broken. Restart Meridian.".to_string())?;
        let running = parts.job_pid.lock().ok().and_then(|pid| *pid);
        if let Err(message) = may_start(running, *active) {
            drop(active);
            if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "error", message); }
            return refuse(message.to_string());
        }
        *active = true;
    }
    if let Some(id) = queue_item_id.as_deref() { set_queue_status(Some(id), "running", ""); }
    let name = flight.name.clone();
    let message = format!("Freecam started for {}", name);
    tokio::spawn(flight.run(run_record::runs(), consoles, None));
    Ok(json!({"ok": true, "message": message, "name": name}))
}

/// The shared parts of `AppState`, so the checks can run off the async thread.
#[derive(Clone)]
pub(crate) struct AppStateParts {
    job_pid: Arc<Mutex<Option<u32>>>,
    job_status: Arc<Mutex<Value>>,
    queue_running: Arc<Mutex<bool>>,
    abort_flag: Arc<Mutex<bool>>,
    started_at: Arc<Mutex<Option<Instant>>>,
    build_active: Arc<Mutex<bool>>,
}

impl From<&AppState> for AppStateParts {
    fn from(state: &AppState) -> Self {
        Self { job_pid: state.job_pid.clone(), job_status: state.job_status.clone(), queue_running: state.queue_running.clone(),
            abort_flag: state.abort_flag.clone(), started_at: state.started_at.clone(), build_active: state.build_active.clone() }
    }
}

/// The flight of the command line: one build, with the console settings, cap and warm-up of a queued flight.
/// `route`: the name of the track or route for this flight, or None for the project's own.
pub(crate) fn prepare_for_cli(sink: Arc<dyn EventSink>, slug: String, route: Option<String>, repeats: u32, wait_idle: bool, lock: Arc<RunLock>) -> Result<Flight, String> {
    let flight = prepare(sink, AppStateParts::from(&AppState::default()), slug, 240, false, None, false, None, route, None)?;
    Ok(Flight { lock: Some(lock), repeats: repeats.clamp(1, MOST_REPEATS), wait_idle, ..flight })
}

/// `route`: the name of what flies in place of the project's track or route. `backend`: the route recorder.
/// A single queued flight. The native queue owns the run lock and advances after run() returns.
pub(crate) fn queued_flight(sink: Arc<dyn EventSink>, state: &AppState, item: Value, id: String) -> Result<Flight, String> {
    prepare(sink, AppStateParts::from(state), String::new(), 240, false, Some(item), false, Some(id), None, None)
}

fn prepare(sink: Arc<dyn EventSink>, state: AppStateParts, slug: String, fps_cap: u32, skip_warmup: bool, selected: Option<Value>, queue_mode: bool, queue_item_id: Option<String>, route: Option<String>, backend: Option<Arc<dyn FlightBackend>>) -> Result<Flight, String> {
    let st = read_state();
    let project = active_project(&st);
    let mut slug = slug.trim().to_string();
    if slug.is_empty() && selected.is_none() { return Err("Choose a build first.".into()); }
    let item = match selected {
        Some(item) => {
            if slug.is_empty() { slug = text(&item, "slug").trim().to_string(); }
            if slug.is_empty() { return Err("Choose a build first.".into()); }
            item
        }
        None => choose_run_item(project, Some(slug.clone()), false)?,
    };
    let name = project_builds(project).iter().find(|card| text(card, "slug") == slug)
        .map(|card| text(card, "name").to_string()).filter(|name| !name.is_empty()).unwrap_or_else(|| slug.clone());
    let source = build_source_for(project, &item, &slug);
    if let Some(reason) = blocked_build_reason(&slug, &name, &source) { return Err(reason); }
    let program = std::env::current_exe().ok();
    let build_exe = PathBuf::from(resolve_executable_path(project, &item, &slug));
    if !build_exe.is_file() { return Err(format!("'{}' is not built yet. Press Build first.", name)); }
    let backend: Arc<dyn FlightBackend> = match backend {
        Some(backend) => backend,
        None => {
            // The runner would refuse too, but it cannot name the button that helps.
            if !session_user::may_record_frames() { return Err(NO_CAPTURE_RIGHT.into()); }
            let runner = runner::Runner::to_fly(project, program.as_deref(), route.as_deref())?;
            #[cfg(target_os = "linux")]
            let runner = runner.for_linux_build(&build_exe)?;
            log(&*sink, "stdout", format!("Freecam: {}.", runner.what_flies()));
            Arc::new(runner)
        }
    };
    let game_exe = PathBuf::from(text(project, "game"));
    if !game_exe.is_file() { return Err("Set the game's exe in Settings first.".into()); }
    let work = work_dir(project);
    let root = flights_root(project);
    if root.as_os_str().is_empty() { return Err("Set the build destination in Settings first.".into()); }
    let family = family::resolve_family(&[&family::exe_stem(&build_exe.to_string_lossy()), &slug, &name, &source]);
    let problems = pre_run_findings(&build_exe, &game_exe, family);
    if let Some(stop) = problems.iter().find(|p| matches!(p.level, preflight::Level::Block)) { return Err(stop.message.clone()); }
    for problem in &problems { log(&*sink, "stderr", format!("Note: {}", problem.message)); }
    let fair_dir = kit_fair_dir(project).ok_or("The Activity Kit's console profiles were not found.")?;
    let switches = fs::read_to_string(fair_dir.join("switches.json")).ok()
        .and_then(|raw| serde_json::from_str(raw.trim_start_matches('\u{feff}')).ok())
        .ok_or("The Activity Kit's switches.json could not be read.")?;
    let prefixes = settings_prefixes(&work, &slug, &build_exe, family);
    if prefixes.is_empty() {
        log(&*sink, "stderr", "Note: Meridian could not find the settings names of this build, so the console settings may not reach it.".into());
    }
    let shader_replace = if family == "cnf" { build_exe.parent().and_then(|dir| preflight::resolve_shader_replace(dir, None)) } else { None };
    let victory_env = if is_victory(&work, &slug, &name, &source, family) {
        let fsr = freecam::fsr_folder(&work);
        if fsr.is_none() {
            log(&*sink, "stderr", "Note: AMD's FSR files are not in the build destination (runtimes\\fsr). Setup downloads them. A build that needs them for the Series S picture, such as ReVIve, can't fly as a Series S without them.".into());
        }
        let mut env = freecam::victory_environment(&prefixes, fsr.as_deref());
        if freecam::is_qfv(&name, &source) { env.extend(freecam::qfv_environment(game_exe.parent())); }
        env
    } else { Vec::new() };
    // Last, so a flight that is refused changes nothing in the driver.
    let nvidia_heap = ensure_nvidia_heap(resolve_build_config(project, &item, &slug).nvidia_heap_mb, &build_exe);
    if let Some(heap) = &nvidia_heap { log(&*sink, if heap["state"] == "active" { "stdout" } else { "stderr" }, nv_heap::log_line(heap)); }
    Ok(Flight { sink, backend, lock: None, record: None, project: project.clone(), nvidia_heap, job_pid: state.job_pid, job_status: state.job_status, queue_running: state.queue_running,
        abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active,
        queue_mode, queue_item_id, slug, name, build_exe, game_exe, prefixes, shader_replace, victory_env, root, fair_dir, switches,
        fps_cap: if fps_cap == 0 { 240 } else { fps_cap.min(1000) }, skip_warmup, repeats: 1, wait_idle: false, series: Value::Null, warm: Arc::default() })
}

/// Read-only checks of the chosen files. Kit runs show them as notes and go on; freecam stops at a block.
pub(crate) fn pre_run_findings(build_exe: &Path, game_exe: &Path, family: &str) -> Vec<preflight::Finding> {
    let mods = build_exe.parent().map(|dir| dir.join("mods")).filter(|dir| dir.is_dir());
    let mut findings = preflight::check(&preflight::Input { build_exe, game_exe, mods_dir: mods.as_deref(), family, shader_replace: None });
    // The kit names each engine exe after its build (`shadder-run\shadder.exe`), so such a name says nothing there.
    if made_by_kit(build_exe) { findings.retain(|finding| finding.code != "gui_launcher"); }
    if crate::clean_room::shadow_enabled() {
        let legacy: Vec<crate::clean_room::LegacyFindingView<'_>> = findings
            .iter()
            .map(|finding| crate::clean_room::LegacyFindingView {
                code: finding.code,
                block: matches!(finding.level, preflight::Level::Block),
            })
            .collect();
        crate::clean_room::maybe_shadow_preflight(build_exe, game_exe, &legacy);
    }
    findings
}

/// True for `<slug>-run\<slug>.exe`, where the kit puts the engine it built.
fn made_by_kit(exe: &Path) -> bool {
    let name = |part: Option<&std::ffi::OsStr>| part.map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    let stem = name(exe.file_stem());
    !stem.is_empty() && name(exe.parent().and_then(Path::file_name)) == format!("{}-run", stem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flight_backend::Landed;

    #[derive(Default)]
    struct Heard(Mutex<Vec<(String, Value)>>);

    impl EventSink for Heard {
        fn send(&self, event: &str, payload: Value) { self.0.lock().unwrap().push((event.to_string(), payload)); }
        fn continue_queue(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> { Box::pin(async {}) }
    }

    /// Stands in for meridian-runner.exe: runs a command line and says that all zones flew.
    struct Pretend { tool: freecam::Tool, line: &'static str }

    impl FlightBackend for Pretend {
        fn program(&self) -> &'static str { "pretend.exe" }
        fn tool(&self) -> &freecam::Tool { &self.tool }
        fn command(&self, _: &freecam::Plan) -> tokio::process::Command {
            let mut command = tokio::process::Command::new("cmd");
            command.args(["/D", "/C", self.line]);
            command
        }
        fn progress(&self, line: &str) -> Option<freecam::Progress> {
            let (zone, zones) = line.strip_prefix("zone ")?.trim().split_once('/')?;
            let (zone, zones) = (zone.parse().ok()?, zones.parse().ok()?);
            Some(freecam::Progress { zone, zones, phase: "Recorded".into(), fraction: f64::from(zone) / f64::from(zones) })
        }
        fn live_log(&self, _: &Path) -> Option<PathBuf> { None }
        fn describe(&self, _: &mut Value) {}
        fn explain_exit(&self, _: i32) -> Option<&'static str> { None }
        fn read(&self, _: &Path, _: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
            let pass = |index| freecam::Pass { index, name: String::new(), status: "complete".into(), fps: Some(60.0), low1: None, p50_ms: None,
                p95_ms: None, p99_ms: None, frames: 10, disturbances: Vec::new() };
            Ok(Landed { exit_note, log: String::new(), cut: Vec::new(), report: freecam::Report { virage_version: None, zones: 6, status: "complete".into(), reason: None,
                failure_code: None, game_exit_code: None, track_sha256: None, passes: (1..=6).map(pass).collect(), fps: Some(60.0), low1: None,
                p50_ms: None, p95_ms: None, p99_ms: None, frames: 60, defender_samples: 0, froze: false } })
        }
    }

    fn flight(dir: &Path, sink: Arc<Heard>, backend: Arc<dyn FlightBackend>) -> Flight {
        let state = AppStateParts::from(&AppState::default());
        let fair_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/activity-kit/fair");
        Flight { sink, backend, lock: None, record: None, project: json!({}), job_pid: state.job_pid, job_status: state.job_status,
            queue_running: state.queue_running, abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active,
            queue_mode: false, queue_item_id: None, slug: "demo".into(), name: "Demo".into(), build_exe: dir.join("demo.exe"), game_exe: dir.join("game.exe"),
            prefixes: vec!["DEMO_".into()], shader_replace: Some(dir.join("shaders")), victory_env: vec![("DEMO_RESOLUTION".into(), "from-victory".into())],
            root: dir.join("freecam"), switches: serde_json::from_str(&fs::read_to_string(fair_dir.join("switches.json")).unwrap()).unwrap(), fair_dir,
            fps_cap: 240, skip_warmup: true, repeats: 1, wait_idle: false, series: Value::Null, warm: Arc::default(), nvidia_heap: None }
    }

    fn tool() -> freecam::Tool { freecam::Tool { exe: PathBuf::from("D:/Meridian/runner/meridian-runner.exe"), version: Some("0.1.0".into()), verified: true } }

    #[test]
    fn a_flight_sets_the_environment_of_the_build() {
        let dir = build_repairs::ScratchFolder::new("freecam-environment").unwrap();
        fs::create_dir_all(&dir.0).unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        let plan = freecam::Plan { build_exe: flight.build_exe.clone(), game_exe: flight.game_exe.clone(), console: Console::X, prefixes: vec!["DEMO_".into()],
            title_settings: Some(dir.0.join("settings")), save: None, cache_dir: dir.0.join("cache"), runs_dir: dir.0.join("runs") };
        let command = flight.command(&Console::X, &plan, &dir.0);
        let set: std::collections::HashMap<String, Option<String>> = command.as_std().get_envs()
            .map(|(name, value)| (name.to_string_lossy().into_owned(), value.map(|v| v.to_string_lossy().into_owned()))).collect();
        for (name, value) in freecam::environment(&flight.switches, &flight.prefixes, &Console::X, 240) {
            if name != "DEMO_RESOLUTION" { assert_eq!(set.get(&name), Some(&value), "{name}"); }
        }
        assert_eq!(set["DEMO_RESOLUTION"].as_deref(), Some("from-victory"), "the build's own values go last");
        assert_eq!(set["LARP_SHADER_REPLACE"], Some(dir.0.join("shaders").to_string_lossy().into_owned()));
    }

    #[test]
    fn a_flight_writes_the_titles_profile_settings_with_its_settings() {
        let dir = build_repairs::ScratchFolder::new("profile-settings").unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        let (_, _, settings) = flight.console_files(&Console::S, &dir.0.join("flight")).unwrap();
        let expected = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../assets/activity-kit/saves/openworld/7952987A/storage/settings/settings.xml")).unwrap();
        assert_eq!(fs::read_to_string(settings.join("storage").join("settings").join("settings.xml")).unwrap(), expected);
        assert!(settings.join("settings.ini").is_file());
    }

    #[test]
    fn the_page_sees_a_flight_before_its_game_starts() {
        let dir = build_repairs::ScratchFolder::new("flight-pending").unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        // It ends before anything is started.
        *flight.abort_flag.lock().unwrap() = true;
        let ended = tokio::runtime::Runtime::new().unwrap().block_on(flight.fly_console(Console::S, &dir.0.join("flight"), "2026-01-01T00:00:00Z"));
        assert_eq!(ended.unwrap_err(), "Cancelled.");
        let status = flight.job_status.lock().unwrap().clone();
        assert_eq!((&status["running"], &status["state"], &status["scene"]), (&json!(true), &json!("FREECAM"), &json!("Preparing")));
        assert!(flight.job_pid.lock().unwrap().is_none(), "no game runs yet");
        flight.release();
        assert_eq!(*flight.job_status.lock().unwrap(), json!({}));
    }

    /// A backend that panics when the flight asks it to get ready, before anything is started.
    struct Breaks(Pretend);

    impl FlightBackend for Breaks {
        fn program(&self) -> &'static str { self.0.program() }
        fn tool(&self) -> &freecam::Tool { self.0.tool() }
        fn command(&self, plan: &freecam::Plan) -> tokio::process::Command { self.0.command(plan) }
        fn progress(&self, line: &str) -> Option<freecam::Progress> { self.0.progress(line) }
        fn prepare(&self, _: &freecam::Plan) -> Result<(), String> { panic!("a backend that breaks") }
        fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { self.0.live_log(runs_dir) }
        fn describe(&self, summary: &mut Value) { self.0.describe(summary) }
        fn explain_exit(&self, exit: i32) -> Option<&'static str> { self.0.explain_exit(exit) }
        fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String> { self.0.read(runs_dir, exit, exit_note) }
    }

    /// The task of a flight that panics never gets to `release`. The run slot must be free all the same, or every
    /// later start is refused until Meridian is started again.
    #[test]
    fn a_flight_that_panics_gives_the_run_slot_back() {
        let dir = build_repairs::ScratchFolder::new("flight-panics").unwrap();
        // The task outlives this function as far as the compiler knows, like the one of the window.
        let runs: &'static Runs = Box::leak(Box::new(Runs::new(dir.0.join("runs"))));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Breaks(Pretend { tool: tool(), line: "echo ok" })));
        flight.lock = runs.acquire().ok();
        flight.queue_mode = true;
        let (build_active, queue_running, job_status) = (flight.build_active.clone(), flight.queue_running.clone(), flight.job_status.clone());
        // As the start of a queued flight leaves them.
        (*build_active.lock().unwrap(), *queue_running.lock().unwrap()) = (true, true);
        let ended = tokio::runtime::Runtime::new().unwrap().block_on(async { tokio::spawn(flight.run(runs, vec![Console::S], None)).await });
        assert!(ended.is_err_and(|err| err.is_panic()), "the backend did not panic");
        assert!(!*build_active.lock().unwrap(), "the next run can start");
        assert!(!*queue_running.lock().unwrap(), "the queue does not go on, so it is not running");
        assert_eq!(*job_status.lock().unwrap(), json!({}), "the window shows no flight");
    }

    /// A panic while the backend runs leaves its process to Abort: the window still shows it, with its PID.
    #[test]
    fn a_slot_given_back_by_a_panic_keeps_a_program_that_still_runs() {
        let dir = build_repairs::ScratchFolder::new("flight-panics-running").unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        flight.set_live("Series S", false, "Starting");
        (*flight.build_active.lock().unwrap(), *flight.job_pid.lock().unwrap()) = (true, Some(4242));
        drop(flight.release_on_drop());
        assert!(!*flight.build_active.lock().unwrap());
        assert_eq!((*flight.job_pid.lock().unwrap(), &flight.job_status.lock().unwrap()["running"]), (Some(4242), &json!(true)));
        // After `release` the slot can be the next run's, so nothing is taken from it.
        *flight.build_active.lock().unwrap() = true;
        let mut slot = flight.release_on_drop();
        slot.released = true;
        drop(slot);
        assert!(*flight.build_active.lock().unwrap());
    }

    /// `std::env::vars` panics on a variable that is not valid Unicode, and a flight reads the environment at its start.
    #[cfg(windows)]
    #[test]
    fn a_variable_that_is_not_unicode_does_not_stop_a_flight() {
        use std::os::windows::ffi::OsStringExt;
        let dir = build_repairs::ScratchFolder::new("freecam-odd-variable").unwrap();
        fs::create_dir_all(&dir.0).unwrap();
        let flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        let plan = freecam::Plan { build_exe: flight.build_exe.clone(), game_exe: flight.game_exe.clone(), console: Console::X, prefixes: vec!["DEMO_".into()],
            title_settings: None, save: None, cache_dir: dir.0.join("cache"), runs_dir: dir.0.join("runs") };
        // A name that a flight takes out of the environment, ending in one half of a surrogate pair.
        let odd = std::ffi::OsString::from_wide(&"BENCH_MERIDIAN_TEST_".encode_utf16().chain([0xD800]).collect::<Vec<u16>>());
        std::env::set_var(&odd, "1");
        let command = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| flight.command(&Console::X, &plan, &dir.0)));
        std::env::remove_var(&odd);
        let command = command.expect("reading the environment panicked");
        assert!(command.as_std().get_envs().any(|(name, value)| name == odd && value.is_none()), "it is not handed to the game");
    }

    /// A build whose printed output is longer than what is read of it.
    struct Long(Pretend);

    impl FlightBackend for Long {
        fn program(&self) -> &'static str { self.0.program() }
        fn tool(&self) -> &freecam::Tool { self.0.tool() }
        fn command(&self, plan: &freecam::Plan) -> tokio::process::Command { self.0.command(plan) }
        fn progress(&self, line: &str) -> Option<freecam::Progress> { self.0.progress(line) }
        fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { self.0.live_log(runs_dir) }
        fn describe(&self, summary: &mut Value) { self.0.describe(summary) }
        fn explain_exit(&self, exit: i32) -> Option<&'static str> { self.0.explain_exit(exit) }
        fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
            self.0.read(runs_dir, exit, exit_note).map(|landed| Landed { cut: vec!["game-stdout.txt".to_string()], ..landed })
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_log_that_is_read_only_at_its_end_is_named_in_the_run_log_and_the_receipt() {
        let dir = build_repairs::ScratchFolder::new("cut-log").unwrap();
        let (runs, sink) = (Runs::new(dir.0.join("runs")), Arc::new(Heard::default()));
        let mut flight = flight(&dir.0, sink.clone(), Arc::new(Long(Pretend { tool: tool(), line: "echo zone 6/6" })));
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], Some(begun))));
        let note = "Measured flight: only the last 16 MB of game-stdout.txt was read, as the file is longer. What the build printed before that was not checked.";
        assert!(sink.0.lock().unwrap().iter().any(|(event, data)| event == "run:log" && data["line"] == format!("Freecam: {note}")));
        let read = |file: &str| serde_json::from_str::<Value>(&fs::read_to_string(dir.0.join("freecam").join(&id).join(file)).unwrap()).unwrap();
        assert_eq!((&read("gate_receipt.json")["cut_logs"], &read("freecam.json")["check"]["cut_logs"]), (&json!([note]), &json!([note])));
    }

    #[test]
    fn a_log_read_only_at_its_end_changes_no_gate_and_follows_the_warm_up_through_a_series() {
        let dir = build_repairs::ScratchFolder::new("cut-series").unwrap();
        let mut flight = flight(&dir.0, Arc::new(Heard::default()), Arc::new(Pretend { tool: tool(), line: "echo" }));
        flight.series = json!({"id": "a", "index": 1, "count": 2});
        let flown = |cut: &[&str]| {
            let landed = flight.backend.read(Path::new(""), 0, None).unwrap();
            Flown { report: Some(landed.report), log: "readback #1: frame_rate=60\n".into(), cut: cut.iter().map(|name| name.to_string()).collect(),
                exit_note: None, guard_stop: None, closest: Vec::new(), settings_sha256: None, settings_tampered: None }
        };
        let save = |name: &str, warmup: Option<&Flown>, measured: &Flown| {
            let folder = dir.0.join(name);
            fs::create_dir_all(&folder).unwrap();
            flight.save(&Console::S, &folder, "2026-12-27T10:00:00Z", warmup, Some(measured), Some(true));
            let read = |file: &str| serde_json::from_str::<Value>(&fs::read_to_string(folder.join(file)).unwrap()).unwrap();
            (read("gate_receipt.json"), read("freecam.json"))
        };
        let (whole, _) = save("whole", Some(&flown(&[])), &flown(&[]));
        let (first, summary) = save("first", Some(&flown(&["game-stdout.txt"])), &flown(&["game-stdout.txt", "game-stderr.txt"]));
        // The second flight of a series has no warm-up of its own: it is judged with the first one's.
        let (second, _) = save("second", None, &flown(&[]));

        assert_eq!(whole["cut_logs"], json!([]));
        let named: Vec<&str> = first["cut_logs"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(named.len(), 3, "{named:?}");
        assert!(named[0].starts_with("Warm-up flight: only the last 16 MB of game-stdout.txt was read"), "{named:?}");
        assert!(named[2].starts_with("Measured flight: only the last 16 MB of game-stderr.txt was read"), "{named:?}");
        assert_eq!(second["cut_logs"], json!([named[0]]));
        assert_eq!(summary["check"]["cut_logs"], first["cut_logs"]);
        // No verdict follows from it, and it is no finding.
        for part in ["overall", "gates", "parity", "findings", "manualReviewRequired"] { assert_eq!(first[part], whole[part], "{part}"); }
    }

    #[cfg(windows)]
    #[test]
    fn a_flight_reports_to_its_record_and_saves_its_results() {
        let dir = build_repairs::ScratchFolder::new("flight").unwrap();
        let (runs, sink) = (Runs::new(dir.0.join("runs")), Arc::new(Heard::default()));
        let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "echo zone 6/6" }));
        flight.skip_warmup = false;
        flight.victory_env = freecam::qfv_environment(None);
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], Some(begun))));
        let record = runs.read(&id).unwrap();
        assert_eq!((&record["state"], &record["progress"], &record["message"]), (&json!("completed"), &json!(1.0), &Value::Null));
        for file in ["freecam.json", "gate_receipt.json", "warmup", "measured"] { assert!(dir.0.join("freecam").join(&id).join(file).exists(), "{file}"); }
        let receipt = fs::read_to_string(dir.0.join("freecam").join(&id).join("gate_receipt.json")).unwrap();
        assert!(receipt.contains("Temporary workaround for QFV: ASYNC_PIPELINES=1"), "{receipt}");
        let heard = sink.0.lock().unwrap();
        let last = heard.last().unwrap();
        assert_eq!((last.0.as_str(), &last.1["ok"], last.1["zips"].as_array().unwrap().len()), ("run:completed", &json!(true), 1));
        assert!(heard.iter().any(|(event, data)| event == "run:telemetry" && data["scene"] == "Measured zone 6/6, Recorded"));
        assert!(!heard.iter().any(|(event, data)| event != "run:telemetry" && data.to_string().contains("zone 6/6")), "progress lines stay out of the log");
    }

    #[cfg(windows)]
    #[test]
    fn repeated_flights_share_one_warm_up_and_name_their_series() {
        let dir = build_repairs::ScratchFolder::new("series").unwrap();
        let (runs, sink) = (Runs::new(dir.0.join("runs")), Arc::new(Heard::default()));
        let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "echo zone 6/6" }));
        (flight.skip_warmup, flight.repeats) = (false, 3);
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let first = begun.run_id().to_string();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], Some(begun))));
        let mut flown: Vec<(i64, String, bool)> = fs::read_dir(dir.0.join("freecam")).unwrap().flatten().filter_map(|entry| {
            let summary: Value = serde_json::from_str(&fs::read_to_string(entry.path().join("freecam.json")).ok()?).ok()?;
            Some((summary["series"]["index"].as_i64()?, summary["series"]["id"].as_str()?.to_string(), entry.path().join("warmup").exists()))
        }).collect();
        flown.sort();
        assert_eq!(flown, [(1, first.clone(), true), (2, first.clone(), false), (3, first, false)]);
        let heard = sink.0.lock().unwrap();
        assert_eq!(heard.last().unwrap().1["zips"].as_array().unwrap().len(), 3);
    }

    /// A build whose log says that it does not offer one of the console's values.
    struct Picky(Pretend);

    impl FlightBackend for Picky {
        fn program(&self) -> &'static str { self.0.program() }
        fn tool(&self) -> &freecam::Tool { self.0.tool() }
        fn command(&self, plan: &freecam::Plan) -> tokio::process::Command { self.0.command(plan) }
        fn progress(&self, line: &str) -> Option<freecam::Progress> { self.0.progress(line) }
        fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { self.0.live_log(runs_dir) }
        fn describe(&self, summary: &mut Value) { self.0.describe(summary) }
        fn explain_exit(&self, exit: i32) -> Option<&'static str> { self.0.explain_exit(exit) }
        fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
            let log = "`0.8` is not a value of grass_lod (default, 0.25, 0.5, 0.75, 1), ignored\nreadback #1: grass_lod=1 frame_rate=60\n".to_string();
            self.0.read(runs_dir, exit, exit_note).map(|landed| Landed { log, ..landed })
        }
    }

    /// A program that waits for a line on its stdin, writes it down and ends, as the runner does for `stop`.
    struct Listens(Pretend);

    impl FlightBackend for Listens {
        fn program(&self) -> &'static str { self.0.program() }
        fn tool(&self) -> &freecam::Tool { self.0.tool() }
        fn command(&self, _: &freecam::Plan) -> tokio::process::Command {
            let mut command = tokio::process::Command::new("powershell");
            command.args(["-NoProfile", "-NonInteractive", "-Command", "$said = [Console]::In.ReadLine(); Set-Content -LiteralPath said.txt -Value $said"]);
            command
        }
        fn progress(&self, line: &str) -> Option<freecam::Progress> { self.0.progress(line) }
        fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { self.0.live_log(runs_dir) }
        fn describe(&self, summary: &mut Value) { self.0.describe(summary) }
        fn explain_exit(&self, exit: i32) -> Option<&'static str> { self.0.explain_exit(exit) }
        fn stop_line(&self) -> Option<&'static str> { Some("stop") }
        fn read(&self, runs_dir: &Path, exit: i32, exit_note: Option<&'static str>) -> Result<Landed, String> { self.0.read(runs_dir, exit, exit_note) }
    }

    /// Abort asks the runner to stop and lets it end by itself: ended from outside, it cannot keep the zones
    /// that are done or close the game the normal way.
    #[cfg(windows)]
    #[test]
    fn a_cancelled_flight_asks_its_backend_to_stop_before_it_ends_it() {
        let dir = build_repairs::ScratchFolder::new("cancel-stop").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Listens(Pretend { tool: tool(), line: "" })));
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        let started = Instant::now();
        let finished = tokio::runtime::Runtime::new().unwrap().block_on(async {
            // The flight has started its backend by then.
            let ask = async { tokio::time::sleep(Duration::from_secs(8)).await; runs.request_cancel(&id).unwrap(); };
            tokio::join!(flight.run(&runs, vec![Console::S], Some(begun)), ask).0
        });
        assert!(!finished);
        assert!(started.elapsed() < Duration::from_secs(30), "it ended by itself: {:?}", started.elapsed());
        assert_eq!(runs.read(&id).unwrap()["state"], "cancelled");
        let said = fs::read_to_string(dir.0.join("freecam").join(&id).join("said.txt")).expect("the backend was ended before it could answer");
        assert_eq!(said.trim(), "stop");
    }

    /// The flights of a series are one run flown several times: the ones without a warm-up use the closest value
    /// that the first one found, not the console's value that the build refused.
    #[cfg(windows)]
    #[test]
    fn repeated_flights_all_fly_with_the_closest_value_of_the_first() {
        let dir = build_repairs::ScratchFolder::new("series-closest").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Picky(Pretend { tool: tool(), line: "echo zone 6/6" })));
        (flight.skip_warmup, flight.repeats) = (false, 3);
        flight.lock = runs.acquire().ok();
        assert!(tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], None)));
        let mut flown: Vec<(i64, Value)> = fs::read_dir(dir.0.join("freecam")).unwrap().flatten().filter_map(|entry| {
            let summary: Value = serde_json::from_str(&fs::read_to_string(entry.path().join("freecam.json")).ok()?).ok()?;
            Some((summary["series"]["index"].as_i64()?, summary["closest_values"].clone()))
        }).collect();
        flown.sort_by_key(|(index, _)| *index);
        let closest = json!([{"key": "grass_lod", "want": "0.8", "used": "0.75"}]);
        assert_eq!(flown, [(1, closest.clone()), (2, closest.clone()), (3, closest)]);
    }

    #[cfg(windows)]
    #[test]
    fn a_series_ends_when_its_first_flight_fails() {
        let dir = build_repairs::ScratchFolder::new("series-fails").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "echo ok" }));
        // A folder where the results should go cannot be made below a file.
        (flight.root, flight.repeats) = (dir.0.join("file").join("freecam"), 3);
        fs::write(dir.0.join("file"), "").unwrap();
        flight.lock = runs.acquire().ok();
        assert!(!tokio::runtime::Runtime::new().unwrap().block_on(flight.run(&runs, vec![Console::S], None)));
        let records = fs::read_dir(dir.0.join("runs")).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|kind| kind == "json") && e.file_name() != "active.json").count();
        assert_eq!(records, 1, "the second and third did not start");
    }

    #[cfg(windows)]
    #[test]
    fn a_cancel_file_ends_the_flight_and_the_next_console() {
        let dir = build_repairs::ScratchFolder::new("cancel").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let mut flight = flight(&dir.0, Arc::default(), Arc::new(Pretend { tool: tool(), line: "ping -n 60 127.0.0.1" }));
        flight.lock = runs.acquire().ok();
        let begun = flight.begin(&runs, Console::S);
        let id = begun.run_id().to_string();
        let started = Instant::now();
        let finished = tokio::runtime::Runtime::new().unwrap().block_on(async {
            let ask = async { tokio::time::sleep(Duration::from_secs(6)).await; runs.request_cancel(&id).unwrap(); };
            tokio::join!(flight.run(&runs, vec![Console::S, Console::X], Some(begun)), ask).0
        });
        assert!(!finished);
        assert!(started.elapsed() < Duration::from_secs(30), "{:?}", started.elapsed());
        assert_eq!(runs.read(&id).unwrap()["state"], "cancelled");
        assert_eq!(fs::read_dir(dir.0.join("freecam")).unwrap().flatten().filter(|e| e.path().join("measured").is_dir()).count(), 1, "the Series X did not fly");
    }

    #[cfg(windows)]
    #[test]
    fn the_recorder_gets_its_orders_and_reports_to_the_page() {
        let dir = build_repairs::ScratchFolder::new("recorder").unwrap();
        fs::write(dir.0.join("say.cmd"), "@echo off\r\necho {\"phase\":\"ready\"}\r\nset /p a=\r\necho {\"phase\":\"%a%\"}\r\nexit %code%\r\n").unwrap();
        for (code, ok) in [("0", true), ("1", false)] {
            let sink = Arc::new(Heard::default());
            // It starts in <root>\recordings\<flight>.
            let mut flight = flight(&dir.0, sink.clone(), Arc::new(Pretend { tool: tool(), line: "..\\..\\..\\say.cmd" }));
            flight.victory_env.push(("code".into(), code.into()));
            let (build_active, job_pid) = (flight.build_active.clone(), flight.job_pid.clone());
            *build_active.lock().unwrap() = true;
            let (orders, inbox) = tokio::sync::mpsc::unbounded_channel();
            orders.send("save my pier".to_string()).unwrap();
            tokio::runtime::Runtime::new().unwrap().block_on(flight.record(Console::S, inbox));
            let heard = sink.0.lock().unwrap();
            let said: Vec<&Value> = heard.iter().filter(|(event, _)| event == "recorder:state").map(|(_, said)| said).collect();
            assert_eq!(said.iter().map(|said| said["phase"].as_str().unwrap()).collect::<Vec<_>>(), ["ready", "save my pier", "closed"]);
            assert_eq!((said[2]["ok"].as_bool(), said[2]["error"].is_null()), (Some(ok), ok));
            assert!(!*build_active.lock().unwrap() && job_pid.lock().unwrap().is_none(), "the next run can start");
        }
    }

    #[test]
    fn a_kit_folder_that_cannot_be_read_is_passed_over() {
        let dir = build_repairs::ScratchFolder::new("fairdir").unwrap();
        let (own, bundled) = (dir.0.join("own"), dir.0.join("bundled"));
        for folder in [&own, &bundled] { fs::create_dir_all(folder.join("profiles")).unwrap(); }
        // A folder in place of the file: it is there, but reading it fails, as without the rights.
        fs::create_dir(own.join("switches.json")).unwrap();
        fs::write(bundled.join("switches.json"), "{}").unwrap();
        assert_eq!(readable_fair_dir([Some(own.clone()), Some(bundled.clone())]), Some(bundled.clone()));
        fs::remove_dir(own.join("switches.json")).unwrap();
        fs::write(own.join("switches.json"), "{}").unwrap();
        assert_eq!(readable_fair_dir([Some(own.clone()), Some(bundled)]), Some(own));
        assert_eq!(readable_fair_dir([None, None]), None);
    }

    #[test]
    fn kit_built_engines_are_not_taken_for_launchers() {
        let root = std::env::temp_dir().join(format!("dora-freecam-launcher-{}", std::process::id()));
        let game = root.join("game/game.exe");
        let launcher = |exe: &Path| pre_run_findings(exe, &game, "shadder").iter().any(|f| f.code == "gui_launcher");
        for dir in ["game", "shadder-run", "download"] { fs::create_dir_all(root.join(dir)).unwrap(); }
        for exe in [&game, &root.join("shadder-run/shadder.exe"), &root.join("download/shadder.exe")] { fs::write(exe, "MZ").unwrap(); }
        assert!(!launcher(&root.join("shadder-run/shadder.exe")));
        assert!(launcher(&root.join("download/shadder.exe")));
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn live_sample_uses_only_the_newest_plausible_line() {
        let log = "a 58.2 fps, 17 ms/frame, 80 draws/frame\nloading\n61.75 fps, 16 ms/frame\n99999 fps";
        let metrics = flight_metrics(last_sample(log), Some(1024));
        assert_eq!(metrics, json!({"fps":"61.8", "frametime":"16 ms", "draws":"-", "vram":"1024 MB"}));
        let metrics = flight_metrics(last_sample("é 30 FPS, 33.3 ms/frame, 120 draws/frame"), None);
        assert_eq!(metrics, json!({"fps":"30.0", "frametime":"33.3 ms", "draws":"120", "vram":"-"}));
        assert_eq!(last_sample("99999 fps\n no number fps"), None);
        assert_eq!(last_sample(""), None);
    }

    #[test]
    fn victory_builds_are_known_by_record_or_name() {
        let dir = build_repairs::ScratchFolder::new("victoryenv").unwrap();
        fs::create_dir_all(dir.0.join("build-info")).unwrap();
        for (id, family) in [("own-fork", "victory"), ("other", "larp")] {
            fs::write(dir.0.join(format!("build-info/{id}.json")), format!("{{\"family\":\"{family}\"}}")).unwrap();
        }
        assert!(is_victory(&dir.0, "own-fork", "Own fork", "", "unknown"));
        assert!(!is_victory(&dir.0, "other", "Other", "", "larp"));
        assert!(is_victory(&dir.0, "added", "ReVIve", "", "victory"));
        assert!(!is_victory(&dir.0, "added", "JAXE", "", "jaxe"));
    }

    #[test]
    fn prefixes_come_from_build_info_then_the_family() {
        let work = std::env::temp_dir().join(format!("dora-freecam-prefix-{}", std::process::id()));
        fs::create_dir_all(work.join("build-info")).unwrap();
        fs::write(work.join("build-info/a.json"), "\u{feff}{\"prefixes\":[\"LARP\",\"larp_\",\"\"],\"envPrefix\":\"MOTHERCORE\"}").unwrap();
        let missing = work.join("none.exe");
        assert_eq!(settings_prefixes(&work, "a", &missing, "larp"), ["LARP_", "MOTHERCORE_"]);
        assert_eq!(settings_prefixes(&work, "b", &missing, "vodka"), ["VODKA_"]);
        assert!(settings_prefixes(&work, "b", &missing, "unknown").is_empty());
        fs::remove_dir_all(&work).unwrap();
    }

    #[test]
    fn prefix_env_clearing_strips_custom_and_family_prefixes() {
        let vars = vec![
            ("LARP_UPSCALER".to_string(), "dlss".to_string()),
            ("larp_draw_scale".to_string(), "20%".to_string()),
            ("CUSTOM_FRAME_GENERATION".to_string(), "4x".to_string()),
            ("PATH".to_string(), "C:\\Windows".to_string()),
        ];
        let cleared = prefix_env_names_to_clear(vars, &["LARP_".into(), "CUSTOM_".into()]);
        assert_eq!(cleared, vec!["LARP_UPSCALER", "larp_draw_scale", "CUSTOM_FRAME_GENERATION"]);
    }

    #[test]
    fn runtime_settings_verification_catches_mid_run_edits_and_deletions() {
        let dir = build_repairs::ScratchFolder::new("freecam-settings-verify").unwrap();
        let settings_dir = dir.0.join("settings").join("7952987A");
        fs::create_dir_all(&settings_dir).unwrap();
        let canonical = "[picture]\nupscaler = default\ndraw_scale = default\n";
        fs::write(settings_dir.join("settings.ini"), canonical).unwrap();
        let expected = enforced_settings_sha256(&settings_dir).expect("expected sha256");
        assert_eq!(expected.len(), 64);

        let runs_dir = dir.0.join("measured");
        let live_title = runs_dir.join("data").join("7952987A");
        fs::create_dir_all(&live_title).unwrap();
        fs::write(live_title.join("settings.ini"), canonical).unwrap();
        assert_eq!(verify_runtime_settings(&runs_dir, &settings_dir, &expected), None);

        // Mid-run edit (e.g. F10 menu or external tamper) is caught.
        fs::write(live_title.join("settings.ini"), "[picture]\nupscaler = dlss\ndraw_scale = 20%\n").unwrap();
        let tampered = verify_runtime_settings(&runs_dir, &settings_dir, &expected).expect("edit must fail");
        assert!(tampered.contains("changed during the flight"));

        // Mid-run deletion is caught.
        fs::remove_file(live_title.join("settings.ini")).unwrap();
        let removed = verify_runtime_settings(&runs_dir, &settings_dir, &expected).expect("removal must fail");
        assert!(removed.contains("removed during the flight"));
    }

    #[test]
    fn warmup_settings_tampering_invalidates_measured_receipt_and_summary() {
        let dir = build_repairs::ScratchFolder::new("warmup-tamper").unwrap();
        let flight = flight(&dir.0, Arc::new(Heard::default()), Arc::new(Pretend { tool: tool(), line: "echo" }));
        let landed = flight.backend.read(Path::new(""), 0, None).unwrap();
        let warmup = Flown {
            report: Some(landed.report.clone()),
            log: "readback #1: frame_rate=60\n".into(),
            cut: Vec::new(),
            exit_note: None,
            guard_stop: None,
            closest: Vec::new(),
            settings_sha256: Some("a".repeat(64)),
            settings_tampered: Some("settings.ini changed during the flight (expected aaa, got bbb)".into()),
        };
        let measured = Flown {
            report: Some(landed.report),
            log: "readback #1: frame_rate=60\n".into(),
            cut: Vec::new(),
            exit_note: None,
            guard_stop: None,
            closest: Vec::new(),
            settings_sha256: Some("a".repeat(64)),
            settings_tampered: None,
        };
        let folder = dir.0.join("run");
        fs::create_dir_all(&folder).unwrap();
        flight.save(&Console::S, &folder, "2027-01-01T10:00:00Z", Some(&warmup), Some(&measured), Some(true));
        let read = |file: &str| serde_json::from_str::<Value>(&fs::read_to_string(folder.join(file)).unwrap()).unwrap();
        let summary = read("freecam.json");
        let receipt = read("gate_receipt.json");
        assert_eq!(summary["settings_enforced"], json!(false));
        assert_eq!(summary["comparable"], json!(false));
        assert!(summary["settings_tampered"].as_str().unwrap().starts_with("warm-up: "));
        assert_eq!(receipt["settings_enforced"], json!(false));
        assert_eq!(receipt["comparable"], json!(false));
        assert_eq!(summary["check"]["valid"], json!(false));
    }

    #[test]
    fn runner_tree_cleanup_ignores_unrelated_instances_with_same_exe_name() {
        let snapshot = vec![
            memguard::ProcInfo { pid: 100, parent_pid: 1, name: "meridian-runner.exe".into() },
            memguard::ProcInfo { pid: 200, parent_pid: 100, name: "leila.exe".into() },
            memguard::ProcInfo { pid: 300, parent_pid: 1, name: "leila.exe".into() },
        ];
        let mut owned = std::collections::BTreeSet::new();
        collect_runner_owned_pids(&snapshot, 100, &["leila.exe".into()], &mut owned);
        assert!(owned.contains(&200), "runner child must be tracked");
        assert!(!owned.contains(&300), "separate user game session must not be touched");
        assert!(!owned.contains(&100), "runner pid itself is excluded");
    }
}
