//! What flies in freecam: `meridian-runner`, Meridian's own program. It flies one track or route file and measures the
//! frames with PresentMon, so it can also measure builds that use Vulkan. `CONTRACT.md` of that program describes its
//! options, its exit codes and its `result.json`.
use super::*;
use crate::flight_backend::{FlightBackend, Landed};
use crate::freecam::{self, Pass, Report, Tool};
use crate::routes::Route;

const EXE: &str = "meridian-runner.exe";
const CLEAN_ROOM_EXE: &str = "flight-runner.exe";
/// The folder of one start below `Plan::runs_dir`. The runner wants it to be empty or missing.
pub(crate) const OUT: &str = "run";
/// The game's own saves and settings. `flight_zip` leaves a folder of this name out.
const DATA: &str = "data";

pub(crate) struct Runner {
    tool: Tool,
    job: Job,
}

enum Job {
    Fly(Route),
    /// A person flies the camera by hand. The finished route goes into the folder `routes`.
    Record { name: String, routes: PathBuf },
}

/// The runner in the `runner` folder beside Meridian, or in the folder of the setting `freecam_runner`.
/// Prefers the clean-room `flight-runner.exe` package when complete, falling back to `meridian-runner.exe`.
pub(crate) fn find_tool(project: &Value, program: Option<&Path>) -> Result<Tool, String> {
    let folder = match project["freecam_runner"].as_str().unwrap_or("").trim() {
        "" => program.and_then(Path::parent).map(|dir| dir.join("runner")).unwrap_or_default(),
        own => PathBuf::from(own),
    };
    let clean_exe = folder.join(CLEAN_ROOM_EXE);
    if clean_exe.is_file() {
        let part = folder.join("flight_part.dll");
        let cfg = folder.join("runner-config.json");
        let pm = folder.join("PresentMon.exe");
        #[cfg(target_os = "linux")]
        let clean_required: [&Path; 3] = [&clean_exe, &part, &cfg];
        #[cfg(not(target_os = "linux"))]
        let clean_required: [&Path; 4] = [&clean_exe, &part, &cfg, &pm];
        #[cfg(target_os = "linux")]
        let _ = &pm;
        if clean_required.iter().all(|p| p.is_file()) {
            return Ok(Tool { exe: clean_exe, version: None, verified: false });
        }
    }
    let exe = folder.join(EXE);
    let dll = folder.join("runner_camera.dll");
    let pm = folder.join("tools").join("PresentMon.exe");
    #[cfg(target_os = "linux")]
    let required: [&Path; 2] = [&exe, &dll];
    #[cfg(not(target_os = "linux"))]
    let required: [&Path; 3] = [&exe, &dll, &pm];
    #[cfg(target_os = "linux")]
    let _ = &pm;
    for needed in required {
        if !needed.is_file() { return Err(format!("Meridian's own flight program is not complete: {} is missing.", display_path(needed))); }
    }
    Ok(Tool { exe, version: None, verified: false })
}

impl Runner {
    /// For a flight along the track or route with the name `wanted`, or along the chosen one.
    pub(crate) fn to_fly(project: &Value, program: Option<&Path>, wanted: Option<&str>) -> Result<Self, String> {
        let tool = find_tool(project, program)?;
        let routes = routes::list(project, Some(&tool.exe));
        let route = match wanted {
            Some(name) => routes::named(&routes, name).ok_or_else(|| format!("Unknown track or route '{name}'. There are: {}.",
                routes.iter().filter_map(|route| route["name"].as_str()).collect::<Vec<_>>().join(", ")))?,
            None => routes::chosen(project, &routes).ok_or("There is no route yet. Record one first.")?,
        };
        Ok(Self { tool, job: Job::Fly(route) })
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn for_linux_build(mut self, build: &Path) -> Result<Self, String> {
        use std::io::Read;
        let mut magic = [0; 4];
        fs::File::open(build).and_then(|mut f| f.read_exact(&mut magic))
            .map_err(|e| format!("Cannot inspect {}: {e}", build.display()))?;
        if magic.starts_with(b"MZ") { return Ok(self); }
        if magic != *b"\x7fELF" {
            return Err("Select the PengVIn ELF binary directly for native Freecam.".into());
        }
        self.tool.exe.set_file_name("libmeridian_camera.so");
        if !self.tool.exe.is_file() {
            return Err(format!("Native Freecam plugin missing at {}", self.tool.exe.display()));
        }
        Ok(self)
    }

    fn native(&self) -> bool {
        cfg!(target_os = "linux") && self.tool.exe.ends_with("libmeridian_camera.so")
    }

    fn is_clean_room(&self) -> bool {
        self.tool.exe.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.eq_ignore_ascii_case(CLEAN_ROOM_EXE))
    }

    /// The track or route in words, for the Live Console.
    pub(crate) fn what_flies(&self) -> String {
        match &self.job {
            Job::Fly(route) if route.track => format!("track {}, {} zones", route.name, route.zones),
            Job::Fly(route) => format!("route {}", route.name),
            Job::Record { name, .. } => format!("recording {name}"),
        }
    }

    /// For a new route. `name` is the name it gets when it is saved without one.
    pub(crate) fn to_record(project: &Value, program: Option<&Path>, name: String) -> Result<Self, String> {
        Ok(Self { tool: find_tool(project, program)?, job: Job::Record { name, routes: routes::own_folder(project) } })
    }
}

impl FlightBackend for Runner {
    fn program(&self) -> &'static str {
        if self.native() { "PengVIn native Freecam" }
        else if self.is_clean_room() { CLEAN_ROOM_EXE }
        else { EXE }
    }

    fn tool(&self) -> &Tool { &self.tool }

    fn command(&self, plan: &freecam::Plan) -> tokio::process::Command {
        #[cfg(target_os = "linux")]
        {
            if let Job::Fly(route) = &self.job {
                if self.native() {
                    let mut command = tokio::process::Command::new("python3");
                    crate::appimage::as_host_async(&mut command);
                    command.args(["-u", "-c", include_str!("native_flight.py")])
                        .arg("--build").arg(&plan.build_exe).arg("--game").arg(&plan.game_exe)
                        .arg("--route").arg(&route.file).arg("--plugin").arg(&self.tool.exe)
                        .arg("--console").arg(plan.console.id())
                        .arg("--out").arg(plan.runs_dir.join(OUT))
                        .arg("--data").arg(plan.runs_dir.join(DATA))
                        .arg("--cache").arg(&plan.cache_dir);
                    return command;
                }
            }
            let to_wine = |p: &Path| {
                let s = p.to_string_lossy();
                if s.starts_with('/') {
                    format!("Z:{}", s.replace('/', "\\"))
                } else {
                    s.into_owned()
                }
            };
            let proton = crate::linux_setup::proton_path().unwrap_or_else(|| PathBuf::from("proton"));
            let mangohud_dir = plan.runs_dir.join("mangohud");
            let proton_dir = plan.runs_dir.join("proton");
            let mut command = tokio::process::Command::new(&proton);
            crate::appimage::as_host_async(&mut command);
            command.arg("run").arg(std::path::absolute(&self.tool.exe).unwrap_or_else(|_| self.tool.exe.clone()));
            command.env("STEAM_COMPAT_DATA_PATH", &proton_dir);
            command.env("STEAM_COMPAT_CLIENT_INSTALL_PATH", crate::linux_setup::steam_root());
            command.env("MANGOHUD", "1");
            command.env(
                "MANGOHUD_CONFIG",
                format!(
                    "output_folder={},autostart_log=1,log_duration=0,log_interval=0,alpha=0,background_alpha=0",
                    mangohud_dir.display()
                ),
            );
            match &self.job {
                Job::Fly(route) => {
                    command.arg("fly").arg(if route.track { "--track" } else { "--route" }).arg(to_wine(&route.file));
                    command.arg("--mangohud").arg(to_wine(&mangohud_dir));
                }
                Job::Record { name, routes } => {
                    command.arg("--record-route").arg(name).arg("--routes").arg(to_wine(routes));
                }
            }
            command.arg("--build").arg(to_wine(&plan.build_exe)).arg("--game").arg(to_wine(&plan.game_exe))
                .arg("--console").arg(plan.console.id())
                .arg("--cache").arg(to_wine(&plan.cache_dir)).arg("--data").arg(to_wine(&plan.runs_dir.join(DATA)))
                .arg("--out").arg(to_wine(&plan.runs_dir.join(OUT)));
            for prefix in &plan.prefixes { command.arg("--prefix").arg(prefix); }
            if let Some(settings) = &plan.title_settings { command.arg("--settings").arg(to_wine(&settings.join("settings.ini"))); }
            return command;
        }
        #[cfg(not(target_os = "linux"))]
        {
            let mut command = tokio::process::Command::new(&self.tool.exe);
            match &self.job {
                Job::Fly(route) => command.arg("fly").arg(if route.track { "--track" } else { "--route" }).arg(&route.file),
                Job::Record { name, routes } => command.arg("--record-route").arg(name).arg("--routes").arg(routes),
            };
            command.arg("--build").arg(&plan.build_exe).arg("--game").arg(&plan.game_exe)
                .arg("--console").arg(plan.console.id())
                .arg("--cache").arg(&plan.cache_dir).arg("--data").arg(plan.runs_dir.join(DATA)).arg("--out").arg(plan.runs_dir.join(OUT));
            for prefix in &plan.prefixes { command.arg("--prefix").arg(prefix); }
            if let Some(settings) = &plan.title_settings { command.arg("--settings").arg(settings.join("settings.ini")); }
            if self.is_clean_room() { command.arg("--terms-accepted"); }
            command
        }
    }

    /// The runner starts the game with exactly this data folder and adds only `settings.ini` to it.
    fn prepare(&self, plan: &freecam::Plan) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        if !self.native() {
            use std::os::unix::fs::PermissionsExt;
            let proton = crate::linux_setup::proton_path().ok_or("Install Proton through Steam before starting Freecam.")?;
            for path in [&proton, &self.tool.exe] {
                if !path.is_file() { return Err(format!("Missing Freecam executable {}", path.display())); }
            }
            if proton.metadata().map_err(|e| e.to_string())?.permissions().mode() & 0o111 == 0 {
                return Err(format!("Proton is not executable at {}", proton.display()));
            }
            for dir in ["proton", "mangohud", OUT] {
                let path = plan.runs_dir.join(dir);
                fs::create_dir_all(&path).map_err(|e| format!("Cannot create {}: {e}", path.display()))?;
            }
        }
        let save = plan.save.as_ref().ok_or("The Activity Kit's open-world save was not found, and the game cannot start without a save. Unpack Meridian's ZIP again.")?;
        let data = plan.runs_dir.join(DATA);
        copy_tree(save, &data)?;
        let Some(settings) = &plan.title_settings else { return Ok(()) };
        let title = data.join(settings.file_name().unwrap_or_default());
        let from = settings.join("storage");
        if from.is_dir() { copy_tree(&from, &title.join("storage"))?; }
        let ini = settings.join("settings.ini");
        if ini.is_file() {
            fs::create_dir_all(&title).map_err(|e| format!("Cannot create {}: {e}", title.display()))?;
            fs::copy(&ini, title.join("settings.ini"))
                .map_err(|e| format!("Cannot copy {}: {e}", ini.display()))?;
        }
        Ok(())
    }

    fn progress(&self, line: &str) -> Option<freecam::Progress> {
        let said: Value = serde_json::from_str(line.trim()).ok()?;
        let phase = match said["phase"].as_str()? {
            "starting" => "Starting",
            // This can take many minutes, so it is told apart from a game that hangs.
            "loading" if said["text"].as_str().is_some_and(|text| text.starts_with("compiling shaders")) => "Compiling shaders",
            "loading" => "Loading",
            "moving" => "Loading the start of the route",
            "route" => "Flying",
            "closing" => "Closing the game",
            "done" => "Recorded",
            _ => return None,
        };
        let fraction = match phase { "Closing the game" | "Recorded" => 1.0, _ => said["progress"].as_f64().unwrap_or(0.0).clamp(0.0, 1.0) };
        // A single route has no zones in its lines.
        let count = |key: &str| said[key].as_u64().map_or(1, |count| count.clamp(1, 999) as u32);
        Some(freecam::Progress { zone: count("zone"), zones: count("zones"), phase: phase.to_string(), fraction })
    }

    fn stop_line(&self) -> Option<&'static str> { Some("stop") }

    fn explain_exit(&self, exit: i32) -> Option<&'static str> {
        if self.native() && exit != 0 { return Some("Native Freecam failed. Check the PengVIn launch log."); }
        if cfg!(target_os = "linux") && matches!(exit, 1 | 2) {
            return Some("Proton or the Freecam runner failed. Check the launch log above.");
        }
        Some(match exit {
            1 => "The flight failed one of the runner's own checks. The reason is in result.json in the run folder.",
            2 => "The runner refused to start the game. The reason is in result.json in the run folder.",
            3 => "The flight was stopped before its end.",
            4 => "The game ended by itself during the flight.",
            _ => return None,
        })
    }

    fn read(&self, runs_dir: &Path, _: i32, exit_note: Option<&'static str>) -> Result<Landed, String> {
        let out = runs_dir.join(OUT);
        let file = out.join("result.json");
        let raw = fs::read_to_string(&file).map_err(|err| format!("Could not read {}: {}", display_path(&file), err))?;
        let result: Value = serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|err| format!("{} is not valid: {}", display_path(&file), err))?;
        if result["schema"] != 1 { return Err(format!("{} is from a newer runner than this Meridian knows.", display_path(&file))); }
        let report = report(&result);
        let logs = ["game-stdout.txt", "game-stderr.txt"].map(|name| out.join(name));
        let log = logs.iter()
            .filter_map(|file| audit::read_log_tail(file, freecam_run::LOG_TAIL_BYTES).ok()).collect::<Vec<_>>().join("\n");
        let cut = freecam_run::cut_logs(&logs);
        // The runner's own reason says more than its exit code.
        let exit_note = exit_note.filter(|_| report.reason.is_none());
        Ok(Landed { report, log, cut, exit_note })
    }

    fn live_log(&self, runs_dir: &Path) -> Option<PathBuf> { Some(runs_dir.join(OUT).join("game-stdout.txt")) }

    fn describe(&self, summary: &mut Value) {
        let Job::Fly(route) = &self.job else { return };
        summary["backend"] = json!(if self.is_clean_room() { "flight-runner" } else { "meridian-runner" });
        summary["track"] = json!(route.name);
        summary["zones"] = json!(route.zones);
        // Flights are compared per track or route (`track_sha256`), so every finished one counts.
        summary["comparable"] = summary["complete"].clone();
        if self.native() {
            summary["backend"] = json!("pengvin-linux-native");
            summary["comparable"] = json!(false);
        }
    }
}

/// A track has one entry in `zones` for each zone it started, and a single route is one zone. A value that was not measured
/// is null in `result.json` and stays None.
fn report(result: &Value) -> Report {
    let words = |value: &Value| value.as_str().filter(|text| !text.trim().is_empty()).map(str::to_string);
    let status = |value: &Value| match value["status"].as_str() {
        Some("ok") => "complete",
        Some("stopped") => "cancelled",
        _ => "failed",
    }.to_string();
    let number = |capture: &Value, key: &str| capture[key].as_f64();
    let frames = |capture: &Value| capture["frames"].as_u64().unwrap_or(0);
    let pass = |index: usize, name: &Value, zone: &Value| {
        let capture = &zone["capture"];
        Pass { index: index as u32 + 1, name: words(name).unwrap_or_default(), status: status(zone), fps: number(capture, "fps"), low1: number(capture, "low_1pct_fps"),
            p50_ms: number(capture, "p50_ms"), p95_ms: number(capture, "p95_ms"), p99_ms: number(capture, "p99_ms"), frames: frames(capture), disturbances: Vec::new() }
    };
    let zones = result["zones"].as_array();
    let passes: Vec<Pass> = match zones {
        Some(zones) => zones.iter().enumerate().map(|(index, zone)| pass(index, &zone["name"], zone)).collect(),
        None => vec![pass(0, &result["route"]["name"], result)],
    }.into_iter().filter(|pass| pass.frames > 0).collect();
    let all = &result["capture"];
    let flown = if zones.is_some() { &result["track"] } else { &result["route"] };
    Report { virage_version: None, zones: zones.map_or(1, Vec::len), reason: words(&result["reason"]), failure_code: None, game_exit_code: result["game_exit_code"].as_i64(),
        track_sha256: words(&flown["sha256"]), fps: number(all, "fps"), low1: number(all, "low_1pct_fps"), p50_ms: number(all, "p50_ms"),
        p95_ms: number(all, "p95_ms"), p99_ms: number(all, "p99_ms"), frames: frames(all), defender_samples: 0, froze: false, passes, status: status(result) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn route(name: &str, zones: usize) -> Route { Route { file: format!("D:/routes/{name}.json").into(), name: name.into(), track: zones > 1, zones } }

    fn runner() -> Runner {
        Runner { tool: Tool { exe: PathBuf::from("D:/r/meridian-runner.exe"), version: None, verified: false }, job: Job::Fly(route("pier", 1)) }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn native_freecam_selects_elf_only_and_keeps_results_separate() {
        let dir = build_repairs::ScratchFolder::new("native-flight").unwrap();
        let build = dir.0.join("pengvin");
        let make = || {
            let mut r = runner();
            r.tool.exe = dir.0.join(EXE);
            r
        };
        fs::write(&build, b"MZ00").unwrap();
        assert!(!make().for_linux_build(&build).unwrap().native());
        fs::write(&build, b"#!/bin/sh").unwrap();
        assert!(make().for_linux_build(&build).is_err());
        fs::write(&build, b"\x7fELF").unwrap();
        assert!(make().for_linux_build(&build).is_err());
        fs::write(dir.0.join("libmeridian_camera.so"), b"fixture").unwrap();
        let r = make().for_linux_build(&build).unwrap();
        assert!(r.native());
        let mut summary = json!({"complete":true});
        r.describe(&mut summary);
        assert_eq!(summary["comparable"], false);
        assert_eq!(summary["backend"], "pengvin-linux-native");
    }

    fn landed(result: Value, exit: i32) -> Landed {
        let dir = build_repairs::ScratchFolder::new("runner-read").unwrap();
        fs::create_dir_all(dir.0.join(OUT)).unwrap();
        fs::write(dir.0.join(OUT).join("result.json"), result.to_string()).unwrap();
        fs::write(dir.0.join(OUT).join("game-stderr.txt"), "from the game").unwrap();
        runner().read(&dir.0, exit, runner().explain_exit(exit)).unwrap()
    }

    #[test]
    fn it_needs_all_its_files_and_a_route_to_fly() {
        let dir = build_repairs::ScratchFolder::new("runner-find").unwrap();
        let program = dir.0.join("Meridian.exe");
        let project = json!({"build_dir": dir.0.join("work").to_string_lossy()});
        fs::create_dir_all(dir.0.join("runner/tools")).unwrap();
        for file in [EXE, "runner_camera.dll", "tools/PresentMon.exe"] {
            assert!(find_tool(&project, Some(&program)).unwrap_err().contains(Path::new(file).file_name().unwrap().to_str().unwrap()), "{file}");
            fs::write(dir.0.join("runner").join(file), "MZ").unwrap();
        }
        assert!(Runner::to_fly(&project, Some(&program), None).err().unwrap().contains("Record one first"));
        assert!(Runner::to_record(&project, Some(&program), "pier".into()).is_ok());
        fs::create_dir(dir.0.join("runner/routes")).unwrap();
        fs::write(dir.0.join("runner/routes/station-pan.json"), r#"{"schema": 1, "samples": [{"t": 60.0}]}"#).unwrap();
        assert_eq!(Runner::to_fly(&project, Some(&program), None).unwrap().what_flies(), "route station-pan");
        assert!(Runner::to_fly(&project, Some(&program), Some("station-pan")).is_ok());
        assert_eq!(Runner::to_fly(&project, Some(&program), Some("v2")).err().unwrap(), "Unknown track or route 'v2'. There are: station-pan.");
    }

    #[test]
    fn it_gets_the_options_of_the_contract() {
        let plan = freecam::Plan { build_exe: "D:/b/victory.exe".into(), game_exe: "D:/g/game.exe".into(), console: freecam::Console::S,
            prefixes: vec!["VICTORY_".into()], title_settings: Some("D:/f/settings/7952987A".into()), save: None, cache_dir: "D:/c".into(), runs_dir: "D:/f/measured".into() };
        let command = runner().command(&plan);
        let args: Vec<String> = command.as_std().get_args().map(|arg| arg.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(args, ["fly", "--route", "D:/routes/pier.json", "--build", "D:/b/victory.exe", "--game", "D:/g/game.exe", "--console", "series-s",
            "--cache", "D:/c", "--data", "D:/f/measured/data", "--out", "D:/f/measured/run", "--prefix", "VICTORY_", "--settings", "D:/f/settings/7952987A/settings.ini"]);
        let track = Runner { job: Job::Fly(route("city", 6)), ..runner() };
        assert_eq!(track.what_flies(), "track city, 6 zones");
        let flown: Vec<String> = track.command(&plan).as_std().get_args().take(3).map(|arg| arg.to_string_lossy().into_owned()).collect();
        assert_eq!(flown, ["fly", "--track", "D:/routes/city.json"]);
        let recorder = Runner { job: Job::Record { name: "my pier".into(), routes: "D:/w/routes".into() }, ..runner() }.command(&plan);
        let recorded: Vec<String> = recorder.as_std().get_args().map(|arg| arg.to_string_lossy().replace('\\', "/")).collect();
        assert_eq!(recorded[..5], ["--record-route", "my pier", "--routes", "D:/w/routes", "--build"]);
        assert_eq!(recorded[4..], args[3..]);
    }

    #[test]
    fn the_game_starts_from_a_copy_of_the_save() {
        let dir = build_repairs::ScratchFolder::new("runner-save").unwrap();
        let (save, settings) = (dir.0.join("openworld"), dir.0.join("settings").join("7952987A"));
        fs::create_dir_all(save.join("7952987A/saves")).unwrap();
        fs::write(save.join("7952987A/saves/0"), "progress").unwrap();
        fs::create_dir_all(settings.join("storage/settings")).unwrap();
        fs::write(settings.join("storage/settings/settings.xml"), "console").unwrap();
        let mut plan = freecam::Plan { build_exe: "b.exe".into(), game_exe: "g.exe".into(), console: freecam::Console::S, prefixes: Vec::new(),
            title_settings: Some(settings), save: Some(save.clone()), cache_dir: dir.0.join("cache"), runs_dir: dir.0.join("warmup") };
        runner().prepare(&plan).unwrap();
        let copy = dir.0.join("warmup").join(DATA).join("7952987A");
        assert_eq!(fs::read_to_string(copy.join("saves/0")).unwrap(), "progress");
        assert_eq!(fs::read_to_string(copy.join("storage/settings/settings.xml")).unwrap(), "console");
        fs::write(copy.join("saves/0"), "played").unwrap();
        assert_eq!(fs::read_to_string(save.join("7952987A/saves/0")).unwrap(), "progress");
        plan.save = None;
        assert!(runner().prepare(&plan).unwrap_err().contains("save"));
    }

    #[test]
    fn its_progress_lines_are_read() {
        let read = |line: &str| runner().progress(line).map(|p| (p.phase, p.fraction));
        assert_eq!(read(r#"{"phase":"route","progress":0.5,"text":""}"#), Some(("Flying".into(), 0.5)));
        assert_eq!(read(r#"{"phase":"done","progress":0.0}"#), Some(("Recorded".into(), 1.0)));
        assert_eq!(read(r#"{"phase":"loading","progress":0.0,"text":"compiling shaders (2 min since start)"}"#), Some(("Compiling shaders".into(), 0.0)));
        assert_eq!(read(r#"{"phase":"loading","progress":0.0,"text":"waiting for the end of loading; no camera is put"}"#), Some(("Loading".into(), 0.0)));
        assert_eq!(read(r#"{"phase":"new"}"#), None);
        assert_eq!(read("not JSON"), None);
        let zone = runner().progress(r#"{"phase":"route","progress":0.5,"zone":2,"zones":6,"zone_name":"house"}"#).unwrap();
        assert_eq!((zone.zone, zone.zones), (2, 6));
    }

    #[test]
    fn a_finished_flight_is_complete_and_a_failed_one_is_not() {
        let mut result = json!({"schema": 1, "status": "ok", "reason": null, "route": {"name": "pier", "sha256": "ab"}, "game_exit_code": 0,
            "capture": {"frames": 3000, "fps": 50.0, "low_1pct_fps": 40.0, "p50_ms": 20.0, "p95_ms": 22.0, "p99_ms": null}});
        let flown = landed(result.clone(), 0);
        assert!(flown.report.complete());
        assert_eq!((flown.report.fps, flown.report.low1, flown.report.p99_ms, flown.report.frames), (Some(50.0), Some(40.0), None, 3000));
        assert!(flown.log.contains("from the game"));

        result["status"] = json!("failed");
        result["reason"] = json!("the camera left the route");
        let flown = landed(result.clone(), 1);
        assert!(!flown.report.complete());
        assert_eq!((flown.report.reason.as_deref(), flown.exit_note), (Some("the camera left the route"), None));

        // Frames of a flight that could not be judged are no result.
        result["status"] = json!("not_judged");
        result["reason"] = Value::Null;
        let flown = landed(result, 1);
        assert!(!flown.report.complete() && flown.exit_note.is_some());
    }

    #[test]
    fn a_log_that_is_longer_than_what_is_read_is_named() {
        let dir = build_repairs::ScratchFolder::new("runner-cut").unwrap();
        let out = dir.0.join(OUT);
        fs::create_dir_all(&out).unwrap();
        fs::write(out.join("result.json"), json!({"schema": 1, "status": "ok", "reason": null, "route": {"name": "pier", "sha256": "ab"}, "game_exit_code": 0,
            "capture": {"frames": 3000, "fps": 50.0, "low_1pct_fps": 40.0, "p50_ms": 20.0, "p95_ms": 22.0, "p99_ms": null}}).to_string()).unwrap();
        // One line more than is read: the gates do not see the first line.
        let (mut long, line) = (String::from("the first line\n"), "x".repeat(1023) + "\n");
        while long.len() as u64 <= freecam_run::LOG_TAIL_BYTES { long.push_str(&line); }
        fs::write(out.join("game-stdout.txt"), &long).unwrap();
        fs::write(out.join("game-stderr.txt"), "from the game").unwrap();
        let flown = runner().read(&dir.0, 0, None).unwrap();
        assert_eq!(flown.cut, ["game-stdout.txt"]);
        assert!(!flown.log.contains("the first line") && flown.log.contains("from the game"));
    }

    #[test]
    fn a_track_has_a_pass_for_each_measured_zone() {
        let capture = |frames: u64, fps: f64| json!({"frames": frames, "fps": fps, "low_1pct_fps": 40.0});
        let mut result = json!({"schema": 1, "status": "ok", "reason": null, "route": {"sha256": null}, "track": {"name": "city", "sha256": "cd"}, "game_exit_code": 0,
            "capture": capture(6000, 50.0), "zones": [{"name": "coast", "status": "ok", "capture": capture(3600, 60.0)}, {"name": "house", "status": "ok", "capture": capture(2400, 40.0)}]});
        let flown = landed(result.clone(), 0).report;
        assert!(flown.complete());
        assert_eq!((flown.fps, flown.frames, flown.zones, flown.track_sha256.as_deref()), (Some(50.0), 6000, 2, Some("cd")));
        assert_eq!(flown.passes.iter().map(|pass| (pass.index, pass.name.as_str(), pass.fps)).collect::<Vec<_>>(), [(1, "coast", Some(60.0)), (2, "house", Some(40.0))]);

        result["status"] = json!("failed");
        result["reason"] = json!("zone 2 (house): the world did not load");
        result["zones"][1] = json!({"name": "house", "status": "failed", "capture": {"frames": null}});
        let flown = landed(result, 1).report;
        assert!(!flown.complete());
        assert_eq!((flown.passes.len(), flown.passes[0].status.as_str()), (1, "complete"), "a measured zone stays");
    }

    #[test]
    fn a_summary_names_the_runner_and_its_route() {
        let mut summary = json!({"complete": true});
        runner().describe(&mut summary);
        assert_eq!(summary, json!({"complete": true, "comparable": true, "track": "pier", "zones": 1, "backend": "meridian-runner"}));
    }

    #[test]
    fn prepare_overwrites_stale_settings_ini_in_data_folder() {
        let dir = build_repairs::ScratchFolder::new("runner-prepare-settings").unwrap();
        let save = dir.0.join("save");
        let stale_title = save.join("7952987A");
        fs::create_dir_all(&stale_title).unwrap();
        fs::write(stale_title.join("settings.ini"), "[picture]\ndraw_scale = 20%\n").unwrap();

        let settings = dir.0.join("enforced").join("7952987A");
        fs::create_dir_all(&settings).unwrap();
        let canonical = "[picture]\ndraw_scale = default\n";
        fs::write(settings.join("settings.ini"), canonical).unwrap();

        let runs_dir = dir.0.join("measured");
        fs::create_dir_all(&runs_dir).unwrap();
        let plan = freecam::Plan {
            build_exe: dir.0.join("build.exe"),
            game_exe: dir.0.join("game.exe"),
            console: freecam::Console::S,
            prefixes: vec!["LARP_".into()],
            title_settings: Some(settings),
            save: Some(save),
            cache_dir: dir.0.join("cache"),
            runs_dir: runs_dir.clone(),
        };
        runner().prepare(&plan).unwrap();
        let live = fs::read_to_string(runs_dir.join(DATA).join("7952987A").join("settings.ini")).unwrap();
        assert_eq!(live, canonical);
    }

    #[test]
    fn clean_room_flight_runner_is_preferred_and_gets_terms_accepted() {
        let dir = build_repairs::ScratchFolder::new("runner-clean-room").unwrap();
        let program = dir.0.join("Meridian.exe");
        let project = json!({"build_dir": dir.0.join("work").to_string_lossy()});
        fs::create_dir_all(dir.0.join("runner/tools")).unwrap();
        // Legacy runner present: selected when flight-runner is absent.
        for file in [EXE, "runner_camera.dll", "tools/PresentMon.exe"] {
            fs::write(dir.0.join("runner").join(file), "MZ").unwrap();
        }
        assert_eq!(find_tool(&project, Some(&program)).unwrap().exe.file_name().unwrap(), EXE);

        // Clean-room flight-runner present: preferred over legacy meridian-runner.
        for file in [CLEAN_ROOM_EXE, "flight_part.dll", "runner-config.json", "PresentMon.exe"] {
            fs::write(dir.0.join("runner").join(file), "MZ").unwrap();
        }
        let tool = find_tool(&project, Some(&program)).unwrap();
        assert_eq!(tool.exe.file_name().unwrap(), CLEAN_ROOM_EXE);

        let clean = Runner { tool, job: Job::Fly(route("pier", 1)) };
        assert_eq!(clean.program(), CLEAN_ROOM_EXE);
        let plan = freecam::Plan {
            build_exe: "D:/b/victory.exe".into(),
            game_exe: "D:/g/game.exe".into(),
            console: freecam::Console::S,
            prefixes: vec!["VICTORY_".into()],
            title_settings: Some("D:/f/settings/7952987A".into()),
            save: None,
            cache_dir: "D:/c".into(),
            runs_dir: "D:/f/measured".into(),
        };
        let args: Vec<String> = clean.command(&plan).as_std().get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|a| a == "--terms-accepted"), "expected --terms-accepted in {args:?}");

        let mut summary = json!({"complete": true});
        clean.describe(&mut summary);
        assert_eq!(summary["backend"], "flight-runner");
    }
}
