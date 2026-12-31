//! `meridian-cli`: starts a freecam flight and reads its state and log check, as one line of JSON on stdout.
//! It uses the builds, settings and results of the app. Everything else it says goes to stderr.
use super::*;
use crate::cache_clean::{self, Scope};
use crate::flight_backend::EventSink;
use crate::freecam::Console;
use crate::run_record::LockError;
use std::future::Future;
use std::io::Write;
use std::pin::Pin;
use std::sync::LazyLock;

const USAGE: &str = "Usage:
  meridian-cli flight run --build <slug or name> [--console series-s|series-x] [--track <name>] [--repeat <1 to 10>] [--wait-idle] [--mcp] [--json]
  meridian-cli kit run --build <slug or name> [--console both|series-s|series-x] [--mcp] [--no-elevate] [--json]
  meridian-cli status [--run-id <id>] [--json]
  meridian-cli parity --run-id <id> [--json]
  meridian-cli verify --zip <results ZIP of a flight> [--json]
  meridian-cli cache clean [--all | --build <slug or name>] [--dry-run] [--json]
  meridian-cli info | builds | queue | tracks | runs [--build <slug or name>] [--limit <1 to 500>] [--json]

`info` shows the active kit, the chosen track, the active run and how much is in Meridian. `builds`, `queue` and `tracks`
list what Meridian has, `runs` the past runs with the ids for `status` and `parity`, newest first (20 without --limit).
These five print a table to read. With --json they print one line of JSON as all others do.

Prints one line of JSON. `flight run` and `kit run` print it when the run starts and end with the run.
`flight run` flies Freecam once. `kit run` does the whole Activity Kit (Series S and Series X by default,
or one console) and leaves a results ZIP. On Windows, `kit run` prompts for admin rights (UAC) when started
from a non-admin shell so frame times and NVIDIA/RTSS/Process Lasso settings apply; pass --no-elevate to skip.
--track is for this flight only: the name of a track or route as the Freecam page shows it, such as meridian-city.
Without it the flight uses the one chosen in Meridian. Only flights along the same track or route can be compared.
`verify` checks a results ZIP from anyone: whether files were changed, and whether the results follow from the raw frames.
It ends with 1 when a check fails.
--repeat flies that often, with the warm-up only before the first flight, so that the spread between equal runs shows.
--wait-idle waits up to 10 minutes before each flight until other programs are quiet.
`cache clean` deletes shader caches of builds that are no longer in Meridian or cannot run, and those not changed for
30 days. --all takes the caches of every build, --build those of one. --dry-run only shows the sizes. Games, saves,
builds and results always stay. The next run of a build makes its shaders again, so it takes longer to start.
--mcp says that meridian-mcp asks. Meridian then only starts when its setting for that is on.
Exit codes: 0 done, 1 run failed or cancelled, 2 wrong arguments, 3 another run is active,
4 unknown build or run, 5 cannot start, or no report, 6 internal error.";

const USAGE_ERROR: i32 = 2;
const BUSY: i32 = 3;
const UNKNOWN: i32 = 4;
const REFUSED: i32 = 5;
const INTERNAL: i32 = 6;

/// An answer that is an error: the exit code and the JSON.
#[derive(Debug, PartialEq)]
struct Refusal(i32, Value);

fn refusal(exit: i32, code: &str, message: &str) -> Refusal {
    Refusal(exit, json!({"schema": 1, "error": {"code": code, "message": without_paths(message)}}))
}

fn mcp_disabled() -> Refusal {
    refusal(REFUSED, "mcp_disabled", "Meridian does not let AI assistants start flights and kit runs. The user can allow it in Meridian under CLI & MCP.")
}

#[derive(Debug, PartialEq)]
enum Request {
    Flight { build: String, console: Console, track: Option<String>, repeats: u32, wait_idle: bool, mcp: bool },
    Kit { build: String, console: CliKitConsole, mcp: bool, no_elevate: bool, reply_file: Option<PathBuf> },
    Status { run_id: Option<String> },
    Parity { run_id: String },
    Verify { zip: PathBuf },
    CleanCache { scope: Scope, dry_run: bool },
    HeapSet { exe: String, mb: u32, reply_file: Option<PathBuf> },
    Show { what: Show, json: bool },
}

/// What can be listed.
#[derive(Debug, PartialEq)]
enum Show { Info, Builds, Queue, Tracks, Runs { build: Option<String>, limit: usize } }

fn parse(args: &[String]) -> Result<Request, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (command, options) = match words.as_slice() {
        [kind @ ("flight" | "kit"), "run", rest @ ..] => (*kind, rest),
        ["status", rest @ ..] => ("status", rest),
        ["parity", rest @ ..] => ("parity", rest),
        ["verify", rest @ ..] => ("verify", rest),
        ["cache", "clean", rest @ ..] => ("cache", rest),
        ["heap", "set", rest @ ..] => ("heap", rest),
        [what @ ("info" | "builds" | "queue" | "tracks" | "runs"), rest @ ..] => (*what, rest),
        _ => return Err("Unknown command.".into()),
    };
    let (mut build, mut console, mut track, mut backend, mut run_id, mut reply_file, mut zip, mut repeat, mut limit) = (None, None, None, None, None, None, None, None, None);
    let (mut exe, mut mb) = (None, None);
    let (mut mcp, mut no_elevate, mut all, mut dry_run, mut wait_idle, mut as_json) = (false, false, false, false, false, false);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        // The output of runs is always JSON. There the option only says so in scripts.
        if *option == "--json" { as_json = true; continue; }
        if matches!((command, *option), ("flight" | "kit", "--mcp")) { mcp = true; continue; }
        if matches!((command, *option), ("flight", "--wait-idle")) { wait_idle = true; continue; }
        if matches!((command, *option), ("kit", "--no-elevate")) { no_elevate = true; continue; }
        if matches!((command, *option), ("cache", "--all")) { all = true; continue; }
        if matches!((command, *option), ("cache", "--dry-run")) { dry_run = true; continue; }
        let slot = match (command, *option) {
            ("flight" | "kit" | "cache" | "runs", "--build") => &mut build,
            ("runs", "--limit") => &mut limit,
            ("flight" | "kit", "--console") => &mut console,
            ("flight", "--track") => &mut track,
            ("flight", "--backend") => &mut backend,
            ("flight", "--repeat") => &mut repeat,
            ("kit" | "heap", "--reply-file") => &mut reply_file,
            ("status" | "parity", "--run-id") => &mut run_id,
            ("verify", "--zip") => &mut zip,
            ("heap", "--exe") => &mut exe,
            ("heap", "--mb") => &mut mb,
            _ => return Err(format!("Unknown option: {option}")),
        };
        let value = options
            .next()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty() && !matches!(*value, "--help" | "-h"))
            .ok_or(format!("{option} needs a value."))?;
        if slot.replace(value.to_string()).is_some() { return Err(format!("{option} is there twice.")); }
    }
    match command {
        "flight" => Ok(Request::Flight {
            build: build.ok_or("--build is missing.")?,
            console: console.map_or(Ok(Console::DEFAULT), |id| Console::parse(&id))?,
            track,
            repeats: match repeat.as_deref().map(str::parse::<u32>) {
                None => 1,
                Some(Ok(count)) if (1..=freecam_run::MOST_REPEATS).contains(&count) => count,
                Some(_) => return Err(format!("--repeat is a number from 1 to {}.", freecam_run::MOST_REPEATS)),
            },
            wait_idle,
            // Scripts for v0.3 may still say it. There is one flight program, so it changes nothing.
            mcp: match backend.as_deref() { None | Some("native") => mcp, Some(_) => return Err("--backend is native.".into()) },
        }),
        "kit" => Ok(Request::Kit {
            build: build.ok_or("--build is missing.")?,
            console: console.map_or(Ok(CliKitConsole::Both), |id| CliKitConsole::parse(&id))?,
            mcp,
            no_elevate,
            reply_file: reply_file.map(PathBuf::from),
        }),
        "status" => Ok(Request::Status { run_id }),
        "info" => Ok(Request::Show { what: Show::Info, json: as_json }),
        "builds" => Ok(Request::Show { what: Show::Builds, json: as_json }),
        "queue" => Ok(Request::Show { what: Show::Queue, json: as_json }),
        "tracks" => Ok(Request::Show { what: Show::Tracks, json: as_json }),
        "runs" => Ok(Request::Show { json: as_json, what: Show::Runs { build, limit: match limit.as_deref().map(str::parse::<usize>) {
            None => 20,
            Some(Ok(count)) if (1..=500).contains(&count) => count,
            Some(_) => return Err("--limit is a number from 1 to 500.".into()),
        } } }),
        "verify" => Ok(Request::Verify { zip: zip.ok_or("--zip is missing.")?.into() }),
        "cache" => Ok(Request::CleanCache {
            scope: match (all, build) {
                (true, Some(_)) => return Err("Use --all or --build, not both.".into()),
                (true, None) => Scope::All,
                (false, Some(build)) => Scope::Build(build),
                (false, None) => Scope::Inactive,
            },
            dry_run,
        }),
        "heap" => {
            let exe = exe.ok_or("--exe is missing.")?;
            let mb = mb.ok_or("--mb is missing.")?.parse::<u32>().map_err(|_| "--mb must be a number.")?;
            if !(256..=65536).contains(&mb) { return Err("--mb is out of range.".into()); }
            Ok(Request::HeapSet { exe, mb, reply_file: reply_file.map(PathBuf::from) })
        }
        _ => Ok(Request::Parity { run_id: run_id.ok_or("--run-id is missing.")? }),
    }
}

/// `--help`, `-h` or `help` prints the usage and exits 0 only at top-level or in an option position
/// of a recognized command (never for unknown commands or as an option value like `--build --help`).
fn wants_help(args: &[String]) -> bool {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    let (command, options) = match words.as_slice() {
        ["--help" | "-h" | "help"] => return true,
        ["help", "flight" | "kit" | "status" | "parity" | "verify" | "cache" | "heap" | "info" | "builds" | "queue" | "tracks" | "runs", ..] => return true,
        ["flight" | "kit" | "cache" | "heap", "--help" | "-h"] => return true,
        [kind @ ("flight" | "kit"), "run", rest @ ..] => (*kind, rest),
        ["status", rest @ ..] => ("status", rest),
        ["parity", rest @ ..] => ("parity", rest),
        ["verify", rest @ ..] => ("verify", rest),
        ["cache", "clean", rest @ ..] => ("cache", rest),
        ["heap", "set", rest @ ..] => ("heap", rest),
        [what @ ("info" | "builds" | "queue" | "tracks" | "runs"), rest @ ..] => (*what, rest),
        _ => return false,
    };
    let mut iter = options.iter();
    while let Some(&tok) = iter.next() {
        if matches!(tok, "--help" | "-h") {
            return true;
        }
        let takes_value = matches!(
            (command, tok),
            ("flight" | "kit" | "cache" | "runs", "--build")
                | ("runs", "--limit")
                | ("flight" | "kit", "--console")
                | ("flight", "--track" | "--backend" | "--repeat")
                | ("kit" | "heap", "--reply-file")
                | ("status" | "parity", "--run-id")
                | ("verify", "--zip")
                | ("heap", "--exe" | "--mb")
        );
        if takes_value {
            // Consume the value token without treating it as a help flag.
            let _ = iter.next();
        }
    }
    false
}

/// What the command line does with `args`. Returns the exit code.
pub fn cli_main(args: Vec<String>) -> i32 {
    if wants_help(&args) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{USAGE}").and_then(|_| out.flush());
        return 0;
    }
    let request = match parse(&args) {
        Ok(request) => request,
        Err(message) => {
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            return answer(Err(refusal(USAGE_ERROR, "invalid_input", &message)));
        }
    };
    let reply_file = match &request {
        Request::Kit { reply_file, .. } | Request::HeapSet { reply_file, .. } => reply_file.as_deref(),
        _ => None,
    };
    let state = read_state();
    if let Some(message) = state.get(LOAD_ERROR).and_then(|v| v.as_str()) {
        return answer_to(reply_file, Err(refusal(INTERNAL, "settings_unreadable", message)));
    }
    let roots = flight_roots(&state);
    match request {
        Request::Flight { mcp: true, .. } | Request::Kit { mcp: true, .. } if !mcp_flights_allowed(&state) => {
            answer_to(reply_file, Err(mcp_disabled()))
        }
        Request::Kit { build, console, mcp, no_elevate, reply_file } => {
            run_kit(active_project(&state), &build, console, mcp, no_elevate, reply_file.as_deref())
        }
        Request::Flight { build, console, track, repeats, wait_idle, .. } => fly(active_project(&state), &build, console, track, repeats, wait_idle),
        Request::Status { run_id } => answer(status(run_record::runs(), &roots, run_id.as_deref())),
        Request::Verify { zip } => {
            let found = crate::verify::zip(&zip).map_err(|message| refusal(REFUSED, "no_report", &message));
            let failed = found.as_ref().is_ok_and(|found| found["overall"] == "FAIL");
            let exit = answer(found);
            if failed { 1 } else { exit }
        }
        Request::Parity { run_id } => answer(parity(run_record::runs(), &roots, &run_id)),
        Request::Show { what, json } => match show(run_record::runs(), &state, &what) {
            Ok(value) if !json => {
                let _ = write!(std::io::stdout().lock(), "{}", table(&value));
                0
            }
            result => answer(result),
        },
        Request::CleanCache { scope, dry_run } => answer(clean_cache(run_record::runs(), &state, scope, dry_run)),
        Request::HeapSet { exe, mb, reply_file } => answer_to(reply_file.as_deref(), heap_set(&exe, mb)),
    }
}

/// Writes one NVIDIA shader heap value for an executable and verifies readback.
/// Used by the elevated helper the app starts after UAC.
fn heap_set(exe: &str, mb: u32) -> Result<Value, Refusal> {
    let path = PathBuf::from(exe.trim());
    if !path.is_file() {
        return Err(refusal(REFUSED, "preflight_failed", "The build's executable was not found."));
    }
    crate::nv_heap::write_now(&path, mb).map_err(|message| refusal(REFUSED, "start_failed", &message))?;
    let after = crate::nv_heap::status_after_write(&path, mb, None);
    if after.get("state").and_then(Value::as_str) != Some("active") {
        let detail = after
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or("The driver did not keep the new NVIDIA shader heap value.");
        return Err(refusal(REFUSED, "readback_mismatch", detail));
    }
    Ok(json!({"ok": true, "heap": after}))
}

/// Prints the one line. A reader that is gone must not end a flight.
fn answer(result: Result<Value, Refusal>) -> i32 {
    answer_to(None, result)
}

/// Prints the one line to stdout, and when running as an elevated child also hands it back via `reply_file`.
fn answer_to(reply_file: Option<&Path>, result: Result<Value, Refusal>) -> i32 {
    let (exit, value) = match result { Ok(value) => (0, value), Err(Refusal(exit, value)) => (exit, value) };
    let line = value.to_string();
    if let Some(path) = reply_file {
        let _ = write_reply_file_safely(path, &format!("{exit}\n{line}\n"));
    }
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}").and_then(|_| out.flush());
    exit
}

/// Returns true when `path` exists as a symlink or (on Windows) a reparse point.
pub(crate) fn is_symlink_or_reparse(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    false
}

/// Generates 16 random bytes as 32 lowercase hex characters.
pub(crate) fn random_reply_nonce() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    #[cfg(windows)]
    {
        #[link(name = "bcrypt")]
        unsafe extern "system" {
            fn BCryptGenRandom(algorithm: *mut std::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
        }
        // SAFETY: `bytes` is a valid writable 16-byte buffer; BCRYPT_USE_SYSTEM_PREFERRED_RNG = 2.
        let status = unsafe {
            BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), bytes.len() as u32, 0x0000_0002)
        };
        if status < 0 {
            return Err(format!("Could not generate a reply name (BCryptGenRandom {status:#x})."));
        }
    }
    #[cfg(not(windows))]
    {
        use std::io::Read;
        let mut urandom = fs::File::open("/dev/urandom")
            .map_err(|err| format!("Could not open /dev/urandom: {err}"))?;
        urandom
            .read_exact(&mut bytes)
            .map_err(|err| format!("Could not read random bytes: {err}"))?;
    }
    let mut hex = String::with_capacity(32);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

/// Creates a fresh random subdirectory under `base` and returns `(slot_dir, reply_path)`.
/// Refuses symlink/reparse `base` or newly created `slot_dir`.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn create_reply_slot(base: &Path, prefix: &str) -> Result<(PathBuf, PathBuf), String> {
    if is_symlink_or_reparse(base) {
        return Err(format!("Refusing reply directory through a symlink or reparse point: {}", base.display()));
    }
    let nonce = random_reply_nonce()?;
    let dir = base.join(format!("{prefix}-{nonce}"));
    fs::create_dir(&dir).map_err(|err| format!("Could not create reply directory: {err}"))?;
    if is_symlink_or_reparse(&dir) {
        let _ = fs::remove_dir(&dir);
        return Err("Refusing reply directory that resolved to a symlink or reparse point.".into());
    }
    let reply = dir.join("reply.txt");
    Ok((dir, reply))
}

/// Reads `reply_path` only if it is a regular non-symlink/non-reparse file.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn read_reply_file_safely(reply_path: &Path) -> Option<String> {
    if is_symlink_or_reparse(reply_path) {
        return None;
    }
    let meta = fs::symlink_metadata(reply_path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    fs::read_to_string(reply_path).ok()
}

/// Removes a reply slot created by `create_reply_slot` without following symlinks/reparse points.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn cleanup_reply_slot(slot_dir: &Path, reply_path: &Path) {
    if !is_symlink_or_reparse(reply_path) {
        let _ = fs::remove_file(reply_path);
    }
    if !is_symlink_or_reparse(slot_dir) {
        let _ = fs::remove_dir(slot_dir);
    }
}

/// Writes an elevated helper reply safely: rejects UNC/device paths, symlink/reparse
/// parent directories, and symlink/reparse/directory targets; stages via a randomized
/// `create_new(true)` sibling temp file instead of a predictable `<stem>.tmp`.
fn write_reply_file_safely(path: &Path, content: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};

    let raw = path.to_string_lossy();
    if raw.starts_with(r"\\") {
        return Err(Error::new(ErrorKind::InvalidInput, "Refusing UNC or device reply path."));
    }
    if path.file_name().is_none() {
        return Err(Error::new(ErrorKind::InvalidInput, "Reply path has no file name."));
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "Reply path has no parent directory."))?;
    let parent_meta = fs::symlink_metadata(parent)?;
    if is_symlink_or_reparse(parent) || !parent_meta.file_type().is_dir() {
        return Err(Error::new(ErrorKind::PermissionDenied, "Refusing reply parent that is not a real directory."));
    }
    if let Ok(target_meta) = fs::symlink_metadata(path) {
        if is_symlink_or_reparse(path) || !target_meta.file_type().is_file() {
            return Err(Error::new(ErrorKind::PermissionDenied, "Refusing reply target that is not a regular file."));
        }
    }

    let nonce = random_reply_nonce().map_err(|msg| Error::new(ErrorKind::Other, msg))?;
    let tmp = parent.join(format!(".reply-{}-{nonce}.tmp", std::process::id()));
    let write_res = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(content.as_bytes())?;
        file.flush()?;
        drop(file);
        if let Ok(target_meta) = fs::symlink_metadata(path) {
            if is_symlink_or_reparse(path) || !target_meta.file_type().is_file() {
                return Err(Error::new(ErrorKind::PermissionDenied, "Refusing reply target that is not a regular file."));
            }
        }
        fs::rename(&tmp, path)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    write_res
}

/// Text without account names and folders of this PC.
fn without_paths(text: &str) -> String {
    static PATH: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r#"(?i)(?:\b[a-z]:[\\/]|\\\\[^\\\s]|/(?:home|mnt|run/media|media|var|tmp|opt|root|Users)/)[^"'<>|\r\n:;,*?()]*(?:<user>[^"'<>|\r\n:;,*?()]*)*"#
        ).expect("fixed pattern")
    });
    PATH.replace_all(&issue_report::clean_copy(text), "<path>").into_owned()
}

fn clean_strings(value: &mut Value) {
    match value {
        Value::String(text) => *text = without_paths(text),
        Value::Array(items) => items.iter_mut().for_each(clean_strings),
        Value::Object(fields) => fields.values_mut().for_each(clean_strings),
        _ => {}
    }
}

/// The freecam folders of all projects, because the active one can change after a flight.
fn flight_roots(state: &Value) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = state["projects"].as_array().into_iter().flatten().map(freecam_run::flights_root)
        .filter(|root| !root.as_os_str().is_empty()).collect();
    roots.sort();
    roots.dedup();
    roots
}

/// The results folder of a flight. The id is compared with the names there and never made into a path.
fn flight_folder(roots: &[PathBuf], id: &str) -> Option<PathBuf> {
    roots.iter().filter_map(|root| fs::read_dir(root).ok()).flat_map(|entries| entries.flatten())
        .find(|entry| entry.file_name() == id && entry.path().join("freecam.json").is_file()).map(|entry| entry.path())
}

/// A build by its slug, or else by a name that only one build has.
fn find_build(cards: &[Value], wanted: &str) -> Result<(String, String), Refusal> {
    let field = |card: &Value, key: &str| card[key].as_str().unwrap_or("").to_string();
    let named: Vec<&Value> = cards.iter().filter(|card| field(card, "name") == wanted).collect();
    match cards.iter().find(|card| field(card, "slug") == wanted).or(if named.len() == 1 { Some(named[0]) } else { None }) {
        Some(card) => Ok((field(card, "slug"), field(card, "name"))),
        None => {
            let list = |cards: Vec<&Value>| cards.into_iter().map(|card| json!({"slug": field(card, "slug"), "name": field(card, "name")})).collect::<Vec<_>>();
            let (code, message, builds) = if named.is_empty() {
                ("unknown_build", "Meridian has no such build.", list(cards.iter().collect()))
            } else {
                ("ambiguous_build", "Several builds have this name. Use the slug.", list(named))
            };
            let mut refused = refusal(UNKNOWN, code, message);
            refused.1["error"]["available"] = json!(builds);
            Err(refused)
        }
    }
}

fn busy(active: Option<Value>) -> Refusal {
    let active = active.unwrap_or(Value::Null);
    let mut refused = refusal(BUSY, "busy", "A run is already active.");
    refused.1["error"]["active"] = json!({"run_id": active["run_id"], "kind": active["kind"].as_str().unwrap_or("unknown"), "started_utc": active["started_utc"]});
    refused
}

/// Shows what the Live Console shows.
struct Stderr;

impl EventSink for Stderr {
    fn send(&self, event: &str, payload: Value) {
        if event == "run:log" { let _ = writeln!(std::io::stderr(), "{}", payload["line"].as_str().unwrap_or("")); }
    }

    fn continue_queue(&self) -> Pin<Box<dyn Future<Output = ()> + Send>> { Box::pin(async {}) }
}

/// The lock for a run of the command line.
fn lock_for_run(runs: &Runs) -> Result<Arc<RunLock>, Refusal> {
    let lock = runs.acquire().map_err(|err| match err {
        LockError::Busy => busy(runs.active()),
        LockError::Unavailable(message) => refusal(INTERNAL, "start_failed", &message),
    })?;
    Ok(lock)
}

fn new_runtime() -> Result<tokio::runtime::Runtime, Refusal> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().map_err(|err| refusal(INTERNAL, "start_failed", &err.to_string()))
}

/// Runs `work` to its end. Dropping the runtime would wait for every read of a child's output that is still open, and
/// a program that a run left behind can keep one open for ever.
fn run_to_the_end<T>(runtime: tokio::runtime::Runtime, work: impl Future<Output = T>) -> T {
    let answer = runtime.block_on(work);
    runtime.shutdown_background();
    answer
}

/// What both kinds of run print when they start.
fn started(id: &str, slug: &str, name: &str, console: &str) -> Value {
    json!({"schema": 1, "run_id": id, "state": "running", "build": {"slug": slug, "name": name}, "console": console})
}

/// Ctrl+C ends the game too.
async fn cancel_on_ctrl_c(runs: &Runs, id: String) {
    while tokio::signal::ctrl_c().await.is_ok() { let _ = runs.request_cancel(&run_to_cancel(runs, &id)); }
}

/// The run that this process flies now. Each flight of `--repeat` has an id of its own, and a cancel file for the
/// first one is read by nobody once the second flies. `first`: the id that was printed, for the time before a record.
fn run_to_cancel(runs: &Runs, first: &str) -> String {
    runs.active().and_then(|run| Some(run["run_id"].as_str()?.to_string())).unwrap_or_else(|| first.to_string())
}

/// Quotes one argument for Windows `CommandLineToArgvW` (used by `Start-Process -ArgumentList`).
#[cfg(any(windows, test))]
pub(crate) fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| c.is_whitespace() || c == '"') {
        return arg.to_string();
    }
    let mut out = String::from('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes * 2 + 1));
                out.push('"');
                backslashes = 0;
            }
            _ => {
                out.extend(std::iter::repeat_n('\\', backslashes));
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    out.extend(std::iter::repeat_n('\\', backslashes * 2));
    out.push('"');
    out
}

#[cfg(any(windows, test))]
fn elevated_kit_args(build: &str, console: CliKitConsole, mcp: bool, reply_file: &Path) -> Vec<String> {
    let mut args = vec![
        "kit".into(), "run".into(),
        "--build".into(), build.into(),
        "--console".into(), console.id().into(),
    ];
    if mcp { args.push("--mcp".into()); }
    args.push("--no-elevate".into());
    args.push("--reply-file".into());
    args.push(reply_file.to_string_lossy().into_owned());
    args.push("--json".into());
    args
}

/// The id of the run in the line that a started run prints. None for a refusal, which is the whole answer.
#[cfg(any(windows, test))]
fn started_run(exit: i32, line: &str) -> Option<String> {
    let reply: Value = serde_json::from_str(line).ok().filter(|_| exit == 0)?;
    if reply["state"] != "running" { return None; }
    reply["run_id"].as_str().map(str::to_string)
}

/// Stays until a run that another process does has ended, and ends as that process does: 0 only for a kit run
/// that left a results ZIP. `pause`: the time between two looks at the record.
#[cfg(any(windows, test))]
fn stay_until_it_ends(runs: &Runs, id: &str, pause: Duration) -> i32 {
    let mut missing = 0;
    loop {
        match runs.read(id) {
            Some(record) if record["state"] == "running" => missing = 0,
            // A kit run without a results ZIP is `completed` too, and its record says so in its message.
            Some(record) => return i32::from(!(record["state"] == "completed" && record["message"].is_null())),
            // The record is replaced as a whole when it changes, so one look that finds none says nothing yet.
            None => {
                missing += 1;
                if missing >= 10 { return 1; }
            }
        }
        std::thread::sleep(pause);
    }
}

/// What is left for the command that asked for elevation once the elevated copy has started the run: it stays
/// as long as the run, so that a script which waits for it goes on only when there are results. Ctrl+C here
/// stops the run, whose own window is hidden.
#[cfg(windows)]
fn follow_elevated(runs: &'static Runs, id: String) -> i32 {
    let wait = {
        let id = id.clone();
        move || stay_until_it_ends(runs, &id, Duration::from_millis(500))
    };
    match new_runtime() {
        Ok(runtime) => run_to_the_end(runtime, async move {
            tokio::spawn(cancel_on_ctrl_c(runs, id));
            tokio::task::spawn_blocking(wait).await.unwrap_or(INTERNAL)
        }),
        // Then without Ctrl+C.
        Err(_) => wait(),
    }
}

/// Re-launches `meridian-cli kit run` elevated via Windows UAC, forwards its one-line JSON reply and stays until
/// that run has ended.
#[cfg(windows)]
fn run_kit_elevated(build: &str, console: CliKitConsole, mcp: bool) -> i32 {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => return answer(Err(refusal(INTERNAL, "start_failed", &err.to_string()))),
    };
    let runs_dir = app_data_dir().join("runs");
    let _ = fs::create_dir_all(&runs_dir);
    let (slot_dir, reply_path) = match create_reply_slot(&runs_dir, "elevate-kit") {
        Ok(pair) => pair,
        Err(err) => return answer(Err(refusal(INTERNAL, "start_failed", &err))),
    };

    let arg_line = elevated_kit_args(build, console, mcp, &reply_path)
        .iter()
        .map(|arg| quote_windows_arg(arg))
        .collect::<Vec<_>>()
        .join(" ");

    let mut launcher = std::process::Command::new(crate::hw_meta::system_binary(r"WindowsPowerShell\v1.0\powershell.exe"));
    launcher
        .args([
            "-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command",
            "Start-Process -FilePath $env:MERIDIAN_ELEVATE_EXE -Verb RunAs -WindowStyle Hidden -ArgumentList $env:MERIDIAN_ELEVATE_ARGS",
        ])
        .env("MERIDIAN_ELEVATE_EXE", &exe)
        .env("MERIDIAN_ELEVATE_ARGS", &arg_line)
        .env_remove("PSModulePath")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    let output = match launcher.output() {
        Ok(output) => output,
        Err(err) => {
            cleanup_reply_slot(&slot_dir, &reply_path);
            return answer(Err(refusal(INTERNAL, "start_failed", &err.to_string())));
        }
    };
    if !output.status.success() {
        cleanup_reply_slot(&slot_dir, &reply_path);
        return answer(Err(refusal(
            REFUSED,
            "elevation_cancelled",
            "Administrator permission was not granted. Accept the UAC prompt to run the Activity Kit with frame capture and tuning, or pass --no-elevate.",
        )));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if let Some(text) = read_reply_file_safely(&reply_path) {
            cleanup_reply_slot(&slot_dir, &reply_path);
            let mut lines = text.lines();
            let exit = lines.next().and_then(|line| line.trim().parse::<i32>().ok()).unwrap_or(INTERNAL);
            if let Some(json_line) = lines.next() {
                {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{json_line}").and_then(|_| out.flush());
                }
                return match started_run(exit, json_line) {
                    Some(id) => follow_elevated(run_record::runs(), id),
                    None => exit,
                };
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    cleanup_reply_slot(&slot_dir, &reply_path);
    answer(Err(refusal(INTERNAL, "start_failed", "The elevated Activity Kit did not reply in time. Check `meridian-cli status`.")))
}

/// Everything before the kit starts, with the refusals of the window.
fn prepare_kit(project: &Value, slug: &str, console: CliKitConsole) -> Result<PreparedRun, String> {
    if let Some(problem) = capture_problem(project, session_user::may_record_frames()) { return Err(problem); }
    let mut prepared = prepare_run_for_opts(Some(slug.to_string()), false, None, Some(console))?;
    // The window runs Build first. That can take long and change files, so here the user decides.
    if stale_setup(&prepared, None, false).is_some() {
        return Err(format!("{} was set up by an older kit. Press Build for it in Meridian first.", prepared.name));
    }
    prepared.pre_run_notes.extend(clear_old_stop(&prepared.guard_stop_root)?);
    Ok(prepared)
}

/// Starts the Activity Kit for one build (both consoles by default, or one), prints the id of the run and stays until it ends.
fn run_kit(project: &Value, build: &str, console: CliKitConsole, mcp: bool, no_elevate: bool, reply_file: Option<&Path>) -> i32 {
    let runs = run_record::runs();
    #[cfg(windows)]
    if !no_elevate && !session_user::is_admin() {
        if let Err(refused) = find_build(&project_builds(project), build) {
            return answer_to(reply_file, Err(refused));
        }
        if let Some(active) = runs.active() {
            return answer_to(reply_file, Err(busy(Some(active))));
        }
        return run_kit_elevated(build, console, mcp);
    }
    #[cfg(not(windows))]
    let _ = (mcp, no_elevate);

    let prepared = find_build(&project_builds(project), build).and_then(|(slug, name)| {
        // First the lock: the preparation writes to the kit.
        let lock = lock_for_run(runs)?;
        let prepared = prepare_kit(project, &slug, console).map_err(|message| refusal(REFUSED, "preflight_failed", &message))?;
        Ok((prepared, lock, new_runtime()?, slug, name))
    });
    let (prepared, lock, runtime, slug, name) = match prepared { Ok(parts) => parts, Err(refused) => return answer_to(reply_file, Err(refused)) };
    run_to_the_end(runtime, async move {
        match start_kit(Arc::new(Stderr), prepared, lock, &name) {
            Ok((id, run)) => {
                answer_to(reply_file, Ok(started(&id, &slug, &name, console.id())));
                tokio::spawn(cancel_on_ctrl_c(runs, id));
                i32::from(!run.await)
            }
            Err(message) => answer_to(reply_file, Err(refusal(INTERNAL, "start_failed", &message))),
        }
    })
}

/// Starts a prepared kit run. Returns its id and the rest of the run, which ends with true when there is a results ZIP.
fn start_kit(sink: Arc<dyn EventSink>, mut prepared: PreparedRun, lock: Arc<RunLock>, name: &str) -> Result<(String, impl Future<Output = bool>), String> {
    for note in &prepared.pre_run_notes { sink.send("run:log", json!({"stream": "stderr", "line": note})); }
    let state = AppState::default();
    let child = spawn_run_under_lock(&state.abort_flag, &state.build_active, &state.job_pid, &mut prepared.command)?;
    if let Ok(mut status) = state.job_status.lock() { *status = json!({}); }
    let record = begin_record("kit", &prepared.target_slug, name, prepared.console);
    let id = record.id().to_string();
    let ctx = RunContext {
        sink, app: None, job_pid: state.job_pid, job_status: state.job_status, queue_running: state.queue_running,
        abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active, _lock: Some(lock),
    };
    Ok((id, async move { run_task_loop(ctx, child, prepared, false, Some(record)).await == RunEnd::Complete }))
}

/// Starts the flight, prints its id and stays until it ends.
fn fly(project: &Value, build: &str, console: Console, track: Option<String>, repeats: u32, wait_idle: bool) -> i32 {
    let runs = run_record::runs();
    let prepared = find_build(&project_builds(project), build).and_then(|(slug, name)| {
        // First the lock: the checks can change the driver.
        let lock = lock_for_run(runs)?;
        let flight = freecam_run::prepare_for_cli(Arc::new(Stderr), slug.clone(), track.clone(), repeats, wait_idle, lock).map_err(|message| refusal(REFUSED, "preflight_failed", &message))?;
        Ok((flight, new_runtime()?, slug, name))
    });
    let (flight, runtime, slug, name) = match prepared { Ok(parts) => parts, Err(refused) => return answer(Err(refused)) };
    let begun = flight.begin(runs, console);
    let id = begun.run_id().to_string();
    answer(Ok(started(&id, &slug, &name, console.id())));
    let finished = run_to_the_end(runtime, async {
        tokio::spawn(cancel_on_ctrl_c(runs, id));
        flight.run(runs, vec![console], Some(begun)).await
    });
    i32::from(!finished)
}

/// The numbers and the verdict of a saved flight.
fn flight_result(flight: &Value, folder: &Path) -> Value {
    let measured = &flight["measured"];
    json!({
        "outcome": outcome::of_flight(flight),
        "complete": flight["complete"] == true,
        "comparable": flight["comparable"] == true,
        "track": flight["track"], "zones": flight["zones"], "track_sha256": measured["track_sha256"],
        "fps": measured["fps"], "low_1pct_fps": measured["low_1pct_fps"], "frames": measured["frames"],
        "has_parity_report": folder.join("gate_receipt.json").is_file(),
    })
}

/// The state of a run. Without an id: of the active run, or `idle`.
fn status(runs: &Runs, roots: &[PathBuf], id: Option<&str>) -> Result<Value, Refusal> {
    let record = match id {
        Some(id) => runs.read(id),
        None => match runs.active() { Some(active) => Some(active), None => return Ok(json!({"schema": 1, "state": "idle"})) },
    };
    let folder = id.and_then(|id| flight_folder(roots, id));
    let flight = folder.as_deref().and_then(freecam::past_flight);
    let mut answer = match (&record, &flight) {
        (Some(record), _) => {
            let keys = ["run_id", "kind", "state", "build", "console", "started_utc", "updated_utc", "phase", "scene", "progress", "live_fps", "message"];
            Value::Object(keys.iter().map(|key| (key.to_string(), record[*key].clone())).collect())
        }
        // A flight from before there were records.
        (None, Some(flight)) => {
            let code = outcome::of_flight(flight)["code"].clone();
            let state = if code == "cancelled" { "cancelled" } else if flight["complete"] == true { "completed" } else { "failed" };
            json!({"run_id": id, "kind": "freecam", "state": state, "build": flight["build"], "console": flight["console"], "started_utc": flight["started_utc"]})
        }
        (None, None) => return Err(refusal(UNKNOWN, "unknown_run", "Meridian has no such run.")),
    };
    answer["schema"] = json!(1);
    answer["result"] = match (&flight, &folder) {
        (Some(flight), Some(folder)) if answer["state"] != "running" => flight_result(flight, folder),
        // A kit run keeps its result in its record.
        _ => record.as_ref().filter(|record| id.is_some() && record["state"] != "running").map_or(Value::Null, |record| record["result"].clone()),
    };
    clean_strings(&mut answer);
    Ok(answer)
}

/// What Meridian has, for reading only.
fn show(runs: &Runs, state: &Value, what: &Show) -> Result<Value, Refusal> {
    let project = active_project(state);
    let routes = || {
        let tool = crate::runner::find_tool(project, std::env::current_exe().ok().as_deref()).ok();
        let routes = crate::routes::list(project, tool.as_ref().map(|tool| tool.exe.as_path()));
        let chosen = crate::routes::chosen(project, &routes).map(|route| route.name);
        (routes, chosen)
    };
    let kit = project["test_kit"].as_str().unwrap_or(KIT_KEY);
    let kit = json!({"key": normalize_kit(kit), "name": kit_label(kit)});
    let mut answer = match what {
        Show::Info => json!({
            "version": env!("CARGO_PKG_VERSION"), "kit": kit, "track": routes().1, "builds": project_builds(project).len(), "queued": queue_rows(project).len(),
            "ai_may_start_runs": mcp_flights_allowed(state),
            "active_run": runs.active().map(|run| json!({"run_id": run["run_id"], "kind": run["kind"], "build": run["build"], "console": run["console"], "phase": run["phase"]})),
        }),
        Show::Builds => json!({"kit": kit, "builds": project_builds(project).iter().map(|card| {
            let mut row = json!({"slug": card["slug"], "name": card["name"], "revision": card["revision"], "status": card["status"], "queued": card["queued"]});
            if card["blocked"] == true { row["status"] = json!("BLOCKED"); row["reason"] = card["unsafeReason"].clone(); }
            row
        }).collect::<Vec<_>>()}),
        Show::Queue => json!({"kit": kit, "queue": queue_rows(project).iter().enumerate().map(|(at, item)| json!({
            "position": at + 1, "slug": item["slug"], "name": item["name"], "revision": item["revision"], "kit": item["testKit"], "status": item["status"], "last_result": item["lastResult"],
        })).collect::<Vec<_>>()}),
        Show::Tracks => {
            let (routes, chosen) = routes();
            json!({"tracks": routes.iter().map(|route| json!({"name": route["name"], "kind": if route["track"] == true { "track" } else { "route" }, "zones": route["zones"],
                "seconds": route["seconds"], "chosen": route["name"].as_str() == chosen.as_deref()})).collect::<Vec<_>>()})
        }
        Show::Runs { build, limit } => {
            // A build that is no longer in Meridian can still have runs, so a name without a match is taken as it is.
            let wanted = build.as_ref().map(|build| (build.clone(), find_build(&project_builds(project), build).map_or(build.clone(), |found| found.1)));
            let rows = past_runs(runs, &flight_roots(state)).into_iter()
                .filter(|row| wanted.as_ref().is_none_or(|(typed, name)| row["slug"] == typed.as_str() || (row["slug"].is_null() || typed == name) && row["build"] == name.as_str()));
            json!({"runs": rows.take(*limit).collect::<Vec<_>>()})
        }
    };
    answer["schema"] = json!(1);
    clean_strings(&mut answer);
    Ok(answer)
}

/// The flights with their results, and the kit runs that still have a record. Newest first.
fn past_runs(runs: &Runs, roots: &[PathBuf]) -> Vec<Value> {
    let mut rows: Vec<Value> = roots.iter().flat_map(|root| freecam::history(root)).map(|flight| {
        let result = flight_result(&flight, Path::new(""));
        json!({"run_id": flight["dir"].as_str().and_then(|dir| Path::new(dir).file_name()).map(|name| name.to_string_lossy()), "kind": "freecam", "slug": flight["slug"], "build": flight["build"],
            "console": flight["console"], "track": result["track"], "started_utc": flight["started_utc"], "result": result["outcome"]["label"], "fps": result["fps"],
            "low_1pct_fps": result["low_1pct_fps"], "gates": flight["check"]["overall"]})
    }).collect();
    rows.extend(runs.all().into_iter().filter(|record| record["kind"] == "kit").map(|record| json!({
        "run_id": record["run_id"], "kind": "kit", "slug": null, "build": record["build"], "console": record["console"], "track": null, "started_utc": record["started_utc"],
        "result": record["state"], "fps": record["result"]["fps"], "low_1pct_fps": null, "gates": record["gate_receipt"]["overall"]})));
    rows.sort_by(|a, b| b["started_utc"].as_str().cmp(&a["started_utc"].as_str()));
    rows
}

/// The columns of the tables from left to right. A new one goes to the end until it is here.
const COLUMNS: [&str; 24] = ["position", "started_utc", "slug", "name", "build", "revision", "kind", "console", "kit", "track", "status", "result", "fps", "low_1pct_fps", "gates", "queued",
    "zones", "seconds", "chosen", "last_result", "reason", "run_id", "version", "active_run"];

/// The same answer for people: single values as lines, a list as a table.
fn table(answer: &Value) -> String {
    let cell = |value: &Value| match value {
        Value::Null => "-".to_string(),
        Value::Bool(yes) => if *yes { "yes" } else { "no" }.to_string(),
        Value::Number(number) if number.is_f64() => format!("{:.1}", number.as_f64().unwrap_or(0.0)),
        Value::String(text) => if text.is_empty() { "-".to_string() } else { text.clone() },
        // The kit by its name, the active run by its id.
        Value::Object(fields) => ["name", "run_id"].iter().find_map(|key| fields.get(*key)?.as_str()).unwrap_or("-").to_string(),
        other => other.to_string(),
    };
    let mut out = String::new();
    for (key, value) in answer.as_object().into_iter().flatten().filter(|(key, value)| *key != "schema" && !value.is_array()) {
        out.push_str(&format!("{:<19}{}\n", key.replace('_', " "), cell(value)));
    }
    for (key, rows) in answer.as_object().into_iter().flatten().filter_map(|(key, value)| Some((key, value.as_array()?))) {
        if rows.is_empty() { out.push_str(&format!("No {key}.\n")); continue; }
        let mut names: Vec<&String> = Vec::new();
        for name in rows.iter().filter_map(Value::as_object).flat_map(|row| row.keys()) { if !names.contains(&name) { names.push(name); } }
        names.sort_by_key(|name| COLUMNS.iter().position(|known| known == name).unwrap_or(COLUMNS.len()));
        let lines: Vec<Vec<String>> = std::iter::once(names.iter().map(|name| name.replace('_', " ").to_uppercase()).collect())
            .chain(rows.iter().map(|row| names.iter().map(|name| cell(&row[name.as_str()])).collect())).collect();
        let widths: Vec<usize> = (0..names.len()).map(|at| lines.iter().map(|line| line[at].chars().count()).max().unwrap_or(0)).collect();
        for line in lines {
            let text: Vec<String> = line.iter().zip(&widths).map(|(text, width)| format!("{text:<width$}")).collect();
            out.push_str(text.join("  ").trim_end());
            out.push('\n');
        }
    }
    out
}

/// Deletes shader caches, or only says how large they are. Neither while something runs: it would disturb the measurement.
fn clean_cache(runs: &Runs, state: &Value, scope: Scope, dry_run: bool) -> Result<Value, Refusal> {
    let _lock = lock_for_run(runs)?;
    let scope = match scope {
        // A build that is no longer in Meridian can still have caches.
        Scope::Build(name) if !cache_clean::has_cache_of(state, &name) => Scope::Build(find_build(&project_builds(active_project(state)), &name)?.0),
        scope => scope,
    };
    let mut report = cache_clean::clean(state, &scope, dry_run);
    report["schema"] = json!(1);
    clean_strings(&mut report);
    Ok(report)
}

/// Strips legacy G0-G6 verdict fields so `parity` returns objective receipt/environment metadata only.
fn strip_gate_verdict_fields(value: &mut Value) {
    if let Some(obj) = value.as_object_mut() {
        obj.remove("overall");
        obj.remove("gates");
        obj.remove("verdict");
        obj.remove("manualReviewRequired");
    }
}

/// The saved objective receipt & environment metadata of a flight or a kit run.
fn parity(runs: &Runs, roots: &[PathBuf], id: &str) -> Result<Value, Refusal> {
    let record = runs.read(id);
    if let Some(record) = &record {
        if record["kind"] != "freecam" && record["kind"] != "kit" { return Err(refusal(REFUSED, "wrong_kind", "This is not a freecam flight or a kit run.")); }
        if record["state"] == "running" { return Err(refusal(REFUSED, "not_finished", "The run has not ended yet.")); }
        if record["kind"] == "kit" {
            let mut receipt = record["gate_receipt"].clone();
            if !receipt.is_object() { return Err(refusal(REFUSED, "no_report", "The run left no receipt.")); }
            strip_gate_verdict_fields(&mut receipt);
            clean_strings(&mut receipt);
            return Ok(receipt);
        }
    }
    let Some(folder) = flight_folder(roots, id) else {
        return Err(if record.is_some() { refusal(REFUSED, "no_report", "The flight left no results.") } else { refusal(UNKNOWN, "unknown_run", "Meridian has no such run.") });
    };
    let mut receipt: Value = fs::read(folder.join("gate_receipt.json")).ok().and_then(|text| serde_json::from_slice(&text).ok())
        .ok_or_else(|| refusal(REFUSED, "no_report", "The flight has no measured part, so its log was not checked."))?;
    strip_gate_verdict_fields(&mut receipt);
    if let Some(freecam) = fs::read(folder.join("freecam.json")).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok()) {
        if let Some(obj) = receipt.as_object_mut() {
            for (dst, src) in [
                ("console", "console"),
                ("hardware", "hardware"),
                ("settings", "settings"),
                ("quality", "quality"),
            ] {
                if !obj.contains_key(dst) {
                    if let Some(val) = freecam.get(src).filter(|v| !v.is_null()) {
                        obj.insert(dst.to_string(), val.clone());
                    }
                }
            }
        }
    }
    clean_strings(&mut receipt);
    Ok(receipt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> { line.split(' ').map(str::to_string).collect() }

    fn code(refused: Result<Value, Refusal>) -> (i32, String) {
        let Refusal(exit, value) = refused.unwrap_err();
        (exit, value["error"]["code"].as_str().unwrap().to_string())
    }

    #[test]
    fn help_exits_zero_and_unknown_commands_still_exit_two() {
        for help in ["--help", "-h", "help", "help flight", "flight --help", "flight run --help", "status -h"] {
            assert_eq!(cli_main(args(help)), 0, "{help}");
        }
        for wrong in ["not-a-command", "bogus --help", "bogus -h", "flight run --build --help", "flight run --build -h"] {
            assert_eq!(cli_main(args(wrong)), USAGE_ERROR, "{wrong}");
        }
    }

    #[test]
    fn arguments_are_read_or_refused() {
        assert_eq!(parse(&args("flight run --build larp --json")), Ok(Request::Flight { build: "larp".into(), console: Console::S, track: None, repeats: 1, wait_idle: false, mcp: false }));
        assert_eq!(parse(&args("flight run --console series-x --build larp")), Ok(Request::Flight { build: "larp".into(), console: Console::X, track: None, repeats: 1, wait_idle: false, mcp: false }));
        assert_eq!(parse(&args("flight run --build larp --mcp --json")), Ok(Request::Flight { build: "larp".into(), console: Console::S, track: None, repeats: 1, wait_idle: false, mcp: true }));
        assert_eq!(parse(&args("flight run --build larp --track meridian-city")), Ok(Request::Flight { build: "larp".into(), console: Console::S, track: Some("meridian-city".into()), repeats: 1, wait_idle: false, mcp: false }));
        assert_eq!(parse(&args("flight run --build larp --repeat 3 --wait-idle")), Ok(Request::Flight { build: "larp".into(), console: Console::S, track: None, repeats: 3, wait_idle: true, mcp: false }));
        for wrong in ["flight run --build larp --repeat 0", "flight run --build larp --repeat 11", "flight run --build larp --repeat x", "kit run --build larp --wait-idle"] { assert!(parse(&args(wrong)).is_err(), "{wrong}"); }
        assert_eq!(parse(&args("kit run --build larp")), Ok(Request::Kit { build: "larp".into(), console: CliKitConsole::Both, mcp: false, no_elevate: false, reply_file: None }));
        assert_eq!(parse(&args("kit run --build larp --console both --no-elevate")), Ok(Request::Kit { build: "larp".into(), console: CliKitConsole::Both, mcp: false, no_elevate: true, reply_file: None }));
        assert_eq!(parse(&args("kit run --build larp --console series-x --mcp --reply-file r.txt")), Ok(Request::Kit { build: "larp".into(), console: CliKitConsole::One(Console::X), mcp: true, no_elevate: false, reply_file: Some(PathBuf::from("r.txt")) }));
        assert_eq!(parse(&args("flight run --build larp --backend native")), Ok(Request::Flight { build: "larp".into(), console: Console::S, track: None, repeats: 1, wait_idle: false, mcp: false }));
        assert_eq!(parse(&args("status --json")), Ok(Request::Status { run_id: None }));
        assert_eq!(parse(&args("parity --run-id a --json")), Ok(Request::Parity { run_id: "a".into() }));
        assert_eq!(parse(&args("verify --zip a.zip")), Ok(Request::Verify { zip: "a.zip".into() }));
        assert!(parse(&args("verify")).is_err() && parse(&args("status --zip a.zip")).is_err());
        assert_eq!(parse(&args("cache clean")), Ok(Request::CleanCache { scope: Scope::Inactive, dry_run: false }));
        assert_eq!(parse(&args("cache clean --all --dry-run --json")), Ok(Request::CleanCache { scope: Scope::All, dry_run: true }));
        assert_eq!(parse(&args("cache clean --dry-run --build larp-1")), Ok(Request::CleanCache { scope: Scope::Build("larp-1".into()), dry_run: true }));
        for wrong in ["cache", "cache clean --all --build a", "cache clean --build", "cache clean --mcp", "cache clean all", "status --dry-run", "kit run --build a --all", "", "flight", "flight run", "flight run --build", "flight run --build a --build b", "flight run --build a --console ps5",
            "flight run --build a --console both", "flight run --build a --track", "flight run --build a --backend virage", "flight run --build a --backend runner", "kit run --build a --backend native", "kit run --build a --track meridian-city", "flight run --build a --no-elevate", "flight run --build a --reply-file x",
            "parity", "status --build a", "status --run-id", "status --mcp", "flight run --build a --exe x",
            "kit", "kit run", "kit --build a", "kit run --build a --console ps5", "build run --build a", "kit run --build a --run-id b"] {
            assert!(parse(&args(wrong)).is_err(), "{wrong}");
        }
    }

    #[test]
    fn lists_are_asked_for_with_or_without_json() {
        assert_eq!(parse(&args("info")), Ok(Request::Show { what: Show::Info, json: false }));
        assert_eq!(parse(&args("queue --json")), Ok(Request::Show { what: Show::Queue, json: true }));
        assert_eq!(parse(&args("runs")), Ok(Request::Show { what: Show::Runs { build: None, limit: 20 }, json: false }));
        assert_eq!(parse(&args("runs --build larp --limit 3 --json")), Ok(Request::Show { what: Show::Runs { build: Some("larp".into()), limit: 3 }, json: true }));
        for wrong in ["runs --limit 0", "runs --limit 501", "runs --limit x", "builds --build a", "queue --limit 3", "info all", "tracks --mcp"] { assert!(parse(&args(wrong)).is_err(), "{wrong}"); }
    }

    #[test]
    fn meridian_shows_its_kit_builds_queue_and_runs() {
        let dir = build_repairs::ScratchFolder::new("cli-show").unwrap();
        let work = dir.0.join("work");
        for (id, slug, fps) in [("20261224T100000Z-larp-1-series-s", "larp-1", 50.0), ("20261226T100000Z-other-2-series-x", "other-2", 61.26)] {
            let folder = work.join("freecam").join(id);
            fs::create_dir_all(&folder).unwrap();
            let started = format!("{}-{}-{}T10:00:00Z", &id[..4], &id[4..6], &id[6..8]);
            fs::write(folder.join("freecam.json"), json!({"slug": slug, "build": slug.to_uppercase(), "console": &id[id.len() - 8..], "started_utc": started, "complete": true, "comparable": true,
                "measured": {"fps": fps, "low_1pct_fps": 30.0}, "check": {"overall": "PASS"}}).to_string()).unwrap();
        }
        let state = json!({"active_project": 0, "mcp_flights": true, "projects": [{"build_dir": work, "test_kit": "freecam", "local_builds": [{"slug": "larp-1", "name": "Mine", "exe": r"D:\x\larp.exe"}],
            "run_queue": [{"id": "q", "slug": "larp-1", "name": "Mine", "test_kit": "activity-kit", "paused": true}]}]});
        let runs = Runs::new(dir.0.join("runs"));
        let lock = runs.acquire().unwrap();
        let kit = runs.begin("k", "kit", "Mine", Some("both"), "2026-12-25T10:00:00Z");
        kit.set(json!({"result": {"fps": 58.5}, "gate_receipt": {"overall": "HOLD"}}));
        kit.finish("completed", "");
        drop(lock);

        let info = show(&runs, &state, &Show::Info).unwrap();
        assert_eq!((&info["kit"]["key"], &info["builds"], &info["queued"], &info["ai_may_start_runs"], &info["active_run"]), (&json!("freecam"), &json!(1), &json!(1), &json!(true), &Value::Null));
        assert!(table(&info).contains("Freecam (Default)"));
        let queue = show(&runs, &state, &Show::Queue).unwrap();
        assert_eq!((&queue["queue"][0]["name"], &queue["queue"][0]["kit"], &queue["queue"][0]["status"]), (&json!("Mine"), &json!("Activity Kit"), &json!("Paused")));
        assert_eq!(show(&runs, &state, &Show::Builds).unwrap()["builds"][0]["slug"], "larp-1");

        let ids = |build: Option<&str>, limit| show(&runs, &state, &Show::Runs { build: build.map(str::to_string), limit }).unwrap()["runs"].as_array().unwrap().iter()
            .map(|row| row["run_id"].as_str().unwrap().to_string()).collect::<Vec<_>>();
        assert_eq!(ids(None, 20), ["20261226T100000Z-other-2-series-x", "k", "20261224T100000Z-larp-1-series-s"]);
        assert_eq!(ids(None, 1).len(), 1);
        assert_eq!(ids(Some("larp-1"), 20), ["k", "20261224T100000Z-larp-1-series-s"]);
        assert_eq!(ids(Some("other-2"), 20), ["20261226T100000Z-other-2-series-x"], "a build that is no longer in Meridian");
        let all = show(&runs, &state, &Show::Runs { build: None, limit: 20 }).unwrap();
        assert!(!all.to_string().contains(r"D:\"), "{all}");
        assert!(table(&all).lines().next().unwrap().contains("RUN ID") && table(&all).contains("61.3"));
        assert_eq!(table(&json!({"schema": 1, "queue": []})), "No queue.\n");
    }

    #[test]
    fn caches_are_cleaned_by_slug_or_name_and_never_during_a_run() {
        let dir = build_repairs::ScratchFolder::new("cli-cache").unwrap();
        let file = dir.0.join("work/cache/larp-1/shaders/a");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "x").unwrap();
        let state = json!({"active_project": 0, "projects": [{"build_dir": dir.0.join("work"), "local_builds": [{"slug": "larp-1", "name": "Mine", "exe": ""}, {"slug": "larp-2", "name": "Bare", "exe": ""}]}]});
        let runs = Runs::new(dir.0.join("runs"));
        let build = |name: &str| Scope::Build(name.into());
        assert_eq!(code(clean_cache(&runs, &state, build("nope"), true)), (UNKNOWN, "unknown_build".into()));
        assert_eq!(clean_cache(&runs, &state, build("Bare"), false).unwrap()["files"], 0);

        let other = Runs::new(dir.0.join("runs"));
        let lock = other.acquire().unwrap();
        for dry_run in [true, false] { assert_eq!(code(clean_cache(&runs, &state, Scope::All, dry_run)), (BUSY, "busy".into())); }
        drop(lock);

        let seen = clean_cache(&runs, &state, build("Mine"), true).unwrap();
        assert_eq!((&seen["schema"], &seen["files"], &seen["caches"][0]["build"]), (&json!(1), &json!(1), &json!("larp-1")));
        assert!(file.is_file());
        assert_eq!(clean_cache(&runs, &state, build("Mine"), false).unwrap()["freed_files"], 1);
        assert!(!file.exists());
    }

    #[test]
    fn elevation_quoting_and_reply_file_roundtrip() {
        assert_eq!(quote_windows_arg("simple"), "simple");
        assert_eq!(quote_windows_arg("two words"), "\"two words\"");
        assert_eq!(quote_windows_arg("a \"b\" \\"), "\"a \\\"b\\\" \\\\\"");
        let built = elevated_kit_args("my build", CliKitConsole::Both, true, Path::new("r.reply"));
        assert_eq!(built, ["kit", "run", "--build", "my build", "--console", "both", "--mcp", "--no-elevate", "--reply-file", "r.reply", "--json"]);

        let dir = build_repairs::ScratchFolder::new("cli-reply").unwrap();
        let reply = dir.0.join("out.reply");
        let exit = answer_to(Some(&reply), Ok(started("r1", "slug", "Name", "both")));
        assert_eq!(exit, 0);
        let text = fs::read_to_string(&reply).unwrap();
        let mut lines = text.lines();
        assert_eq!(lines.next(), Some("0"));
        let parsed: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!((&parsed["run_id"], &parsed["console"]), (&json!("r1"), &json!("both")));
    }

    #[test]
    fn answer_to_does_not_clobber_predictable_tmp_sibling() {
        let dir = build_repairs::ScratchFolder::new("cli-reply-tmp").unwrap();
        let reply = dir.0.join("out.reply");
        let predictable_tmp = reply.with_extension("tmp");
        fs::write(&predictable_tmp, "untouched sentinel").unwrap();

        let exit = answer_to(Some(&reply), Ok(started("r2", "slug", "Name", "both")));
        assert_eq!(exit, 0);
        assert_eq!(fs::read_to_string(&predictable_tmp).unwrap(), "untouched sentinel");
        assert!(fs::read_to_string(&reply).unwrap().contains("r2"));
    }

    #[cfg(unix)]
    #[test]
    fn answer_to_refuses_symlink_target_and_symlink_parent() {
        use std::os::unix::fs::symlink;

        let dir = build_repairs::ScratchFolder::new("cli-reply-symlink").unwrap();
        let victim = dir.0.join("victim.txt");
        fs::write(&victim, "keep me").unwrap();

        // Symlink target
        let target_link = dir.0.join("reply-link.txt");
        symlink(&victim, &target_link).unwrap();
        assert!(write_reply_file_safely(&target_link, "overwrite").is_err());
        let _ = answer_to(Some(&target_link), Ok(started("r3", "slug", "Name", "both")));
        assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me");

        // Symlink parent directory
        let real_sub = dir.0.join("real-sub");
        fs::create_dir(&real_sub).unwrap();
        let link_sub = dir.0.join("link-sub");
        symlink(&real_sub, &link_sub).unwrap();
        let through_link = link_sub.join("reply.txt");
        assert!(write_reply_file_safely(&through_link, "overwrite").is_err());
        assert!(!real_sub.join("reply.txt").exists());
        assert!(create_reply_slot(&link_sub, "elevate-test").is_err());
    }

    /// From a shell without administrator rights an elevated copy does the kit run. The command that was typed
    /// used to end with 0 as soon as that copy had started: a script took that for a finished run.
    #[test]
    fn the_command_that_asked_for_elevation_ends_with_the_run() {
        assert_eq!(started_run(0, &started("r1", "slug", "Name", "both").to_string()).as_deref(), Some("r1"));
        assert_eq!(started_run(BUSY, &busy(None).1.to_string()), None, "a refusal is the whole answer");
        assert_eq!(started_run(0, "no JSON"), None);

        let dir = build_repairs::ScratchFolder::new("cli-elevated").unwrap();
        // Two `Runs` of one folder stand for the two processes.
        let (elevated, asking) = (Runs::new(dir.0.join("runs")), Runs::new(dir.0.join("runs")));
        let pause = Duration::from_millis(20);
        let lock = elevated.acquire().unwrap();
        let ends = |id: &str, state: &str, message: &str| {
            let record = elevated.begin(id, "kit", "Game", Some("both"), "2026-12-27T10:00:00Z");
            std::thread::scope(|scope| {
                let waiting = scope.spawn(|| stay_until_it_ends(&asking, id, pause));
                std::thread::sleep(Duration::from_millis(200));
                assert!(!waiting.is_finished(), "{id}: the run has not ended yet");
                record.finish(state, message);
                waiting.join().unwrap()
            })
        };
        assert_eq!(ends("zip", "completed", ""), 0);
        assert_eq!(ends("no-zip", "completed", "The kit ended without a results ZIP."), 1);
        assert_eq!(ends("failed", "failed", "The run failed."), 1);
        assert_eq!(ends("stopped", "cancelled", ""), 1);
        // The elevated copy was ended from outside, so nothing wrote a last word.
        elevated.begin("lost", "kit", "Game", Some("both"), "2026-12-27T10:00:00Z");
        drop(lock);
        assert_eq!(stay_until_it_ends(&asking, "lost", pause), 1);
        assert_eq!(stay_until_it_ends(&asking, "never", pause), 1, "a run without a record");
    }

    #[test]
    fn mcp_flights_are_off_until_the_user_allows_them() {
        for state in [json!({}), json!({"mcp_flights": false}), json!({"mcp_flights": "yes"}), json!({"projects": [{"mcp_flights": true}]})] {
            assert!(!mcp_flights_allowed(&state), "{state}");
        }
        assert!(mcp_flights_allowed(&json!({"mcp_flights": true})));
        assert_eq!(code(Err(mcp_disabled())), (5, "mcp_disabled".into()));
    }

    #[test]
    fn a_build_is_found_by_slug_or_by_its_only_name() {
        let cards = [json!({"slug": "a", "name": "Same"}), json!({"slug": "b", "name": "Same"}), json!({"slug": "c", "name": "a"}), json!({"slug": "d", "name": "Own"})];
        assert_eq!(find_build(&cards, "a").unwrap(), ("a".into(), "Same".into()), "a slug goes before a name");
        assert_eq!(find_build(&cards, "Own").unwrap().0, "d");
        let Refusal(exit, value) = find_build(&cards, "Same").unwrap_err();
        assert_eq!((exit, &value["error"]["code"], value["error"]["available"].as_array().unwrap().len()), (4, &json!("ambiguous_build"), 2));
        let Refusal(_, value) = find_build(&cards, "D:/game.exe").unwrap_err();
        assert_eq!((&value["error"]["code"], value["error"]["available"].as_array().unwrap().len()), (&json!("unknown_build"), 4));
    }

    #[test]
    fn answers_name_no_folder() {
        assert_eq!(without_paths(r"Could not read D:\Game DEV\x\run.json: Access denied"), "Could not read <path>: Access denied");
        assert_eq!(without_paths(r#"at "\\server\share\a b", then"#), r#"at "<path>", then"#);
        assert_eq!(without_paths("zone 3/6 at 10:30, 59.9 fps"), "zone 3/6 at 10:30, 59.9 fps");
        assert!(!without_paths(r"no C:\Users\someone here\AppData\x.log").contains("someone"));
        assert_eq!(without_paths("Could not read /home/jane/games/run.json: denied"), "Could not read <path>: denied");
        assert_eq!(without_paths("at /mnt/fast/meridian/out.log"), "at <path>");
        assert_eq!(without_paths("from /run/media/alice/usb/build"), "from <path>");
    }

    #[test]
    fn status_and_parity_of_running_ended_and_older_runs() {
        let dir = build_repairs::ScratchFolder::new("cli").unwrap();
        let (runs, roots) = (Runs::new(dir.0.join("runs")), [dir.0.join("freecam")]);
        let root = &roots[0];
        assert_eq!(status(&runs, &roots, None).unwrap(), json!({"schema": 1, "state": "idle"}));
        assert_eq!(code(status(&runs, &roots, Some("a"))), (4, "unknown_run".into()));

        let lock = runs.acquire().unwrap();
        let record = runs.begin("a", "freecam", "Build A", Some("series-s"), "2026-12-23T10:00:00Z");
        let now = status(&runs, &roots, None).unwrap();
        assert_eq!((&now["run_id"], &now["state"], &now["phase"], &now["result"]), (&json!("a"), &json!("running"), &json!("starting"), &Value::Null));
        assert!(now.get("started_unix").is_none());
        assert_eq!(code(parity(&runs, &roots, "a")), (5, "not_finished".into()));
        record.finish("failed", r"Could not start D:\tools\meridian-runner.exe");
        assert_eq!(status(&runs, &roots, Some("a")).unwrap()["message"], "Could not start <path>");
        assert_eq!(code(parity(&runs, &roots, "a")), (5, "no_report".into()));
        runs.begin("b", "build", "Build", None, "2026-12-23T10:00:00Z").finish("completed", "");
        assert_eq!(code(parity(&runs, &roots, "b")), (5, "wrong_kind".into()));

        let kit = runs.begin("k", "kit", "Kit", Some("series-s"), "2026-12-23T10:00:00Z");
        assert_eq!(code(parity(&runs, &roots, "k")), (5, "not_finished".into()));
        kit.set(json!({"result": {"fps": 58.5, "zip": "k-ss.zip"}, "gate_receipt": {"overall": "HOLD", "runDir": r"D:\kit\results"}}));
        assert_eq!(status(&runs, &roots, Some("k")).unwrap()["result"], Value::Null, "not before the end");
        kit.finish("completed", "");
        assert_eq!(status(&runs, &roots, Some("k")).unwrap()["result"], json!({"fps": 58.5, "zip": "k-ss.zip"}));
        assert_eq!(parity(&runs, &roots, "k").unwrap(), json!({"runDir": "<path>"}));
        runs.begin("none", "kit", "Kit", None, "2026-12-23T10:00:00Z").finish("failed", "");
        assert_eq!(code(parity(&runs, &roots, "none")), (5, "no_report".into()));
        drop(lock);

        // A flight without a record.
        fs::create_dir_all(root.join("old")).unwrap();
        fs::write(root.join("old/freecam.json"), json!({"kind": "freecam", "build": "Old", "console": "series-x", "complete": true, "comparable": true,
            "status": "complete", "measured": {"fps": 60.0, "low_1pct_fps": 50.0, "frames": 100}}).to_string()).unwrap();
        assert_eq!(code(parity(&runs, &roots, "old")), (5, "no_report".into()));
        fs::write(root.join("old/gate_receipt.json"), json!({"schema": "activity/gate-receipt", "parity": {"status": "PASS", "detail": r"D:\x\y"}}).to_string()).unwrap();
        let old = status(&runs, &roots, Some("old")).unwrap();
        assert_eq!((&old["state"], &old["result"]["fps"], &old["result"]["outcome"]["code"], &old["result"]["has_parity_report"]),
            (&json!("completed"), &json!(60.0), &json!("ok"), &json!(true)));
        assert!(old["result"]["track"].is_null() && old["result"]["track_sha256"].is_null(), "not recorded, so not guessed");
        let result = flight_result(&json!({"track": "meridian-city", "zones": 6, "measured": {"track_sha256": "ab"}}), root);
        assert_eq!((&result["track"], &result["zones"], &result["track_sha256"]), (&json!("meridian-city"), &json!(6), &json!("ab")));
        assert_eq!(parity(&runs, &roots, "old").unwrap()["parity"], json!({"status": "PASS", "detail": "<path>"}));
        assert_eq!(code(parity(&runs, &roots, "../freecam/old")), (4, "unknown_run".into()));
    }

    /// A stand-in for the kit: a PowerShell command in place of Start-Bench.ps1.
    fn stand_in(script: &str, root: &Path) -> PreparedRun {
        let mut command = tokio::process::Command::new("powershell");
        command.args(["-NoProfile", "-Command", script]).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped());
        PreparedRun {
            command, item_id: None, name: "Game".into(), kit_label: String::new(), disk_guard_gb: 0.0, guard_roots: Vec::new(),
            guard_stop_root: root.to_path_buf(), reset_paths: Vec::new(), configured_heap_mb: None, target_slug: "game".into(), console: Some(Console::S),
            pre_run_notes: Vec::new(), game_names: Vec::new(),
        }
    }

    fn context() -> RunContext {
        let state = AppState::default();
        *state.job_status.lock().unwrap() = json!({});
        RunContext {
            sink: Arc::new(Stderr), app: None, job_pid: state.job_pid, job_status: state.job_status, queue_running: state.queue_running,
            abort_flag: state.abort_flag, started_at: state.started_at, build_active: state.build_active, _lock: None,
        }
    }

    /// The kit packs one ZIP per console and names each. Windows PowerShell writes a redirected console in the
    /// OEM code page, so a line with a letter outside ASCII is not UTF-8: the lines after it still count.
    #[test]
    fn a_kit_run_keeps_every_zip_and_reads_on_after_a_line_that_is_not_utf8() {
        assert_eq!(crate::decode_child_line("J\u{f6}rg\r\n".as_bytes()), "J\u{f6}rg");
        let read = crate::decode_child_line(b"FAIRBENCH_ZIP=D:\\Bench\\J\x94rg\\x-ss.zip\r\n");
        assert!(read.starts_with("FAIRBENCH_ZIP=D:\\Bench\\J") && read.ends_with("rg\\x-ss.zip"), "{read}");
        assert_eq!(read.chars().count(), "FAIRBENCH_ZIP=D:\\Bench\\Jxrg\\x-ss.zip".len(), "one letter for the one byte: {read}");

        let dir = build_repairs::ScratchFolder::new("cli-kit-zips").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let _lock = runs.acquire().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let mut kit = stand_in("$o = [Console]::OpenStandardOutput(); $b = [byte[]](0x4A,0x94,0x72,0x67,0x0D,0x0A); $o.Write($b, 0, $b.Length); $o.Flush(); \
                'FAIRBENCH_ZIP=D:\\zips\\game-ss.zip'; 'FAIRBENCH_ZIP=D:\\zips\\game-sx.zip'; 'FAIRBENCH_ZIP=D:\\zips\\game-sx.zip'", &dir.0);
            let (ctx, record) = (context(), runs.begin("z", "kit", "Game", None, "2026-12-25T10:00:00Z"));
            let mut child = kit.command.spawn().unwrap();
            let finished = monitor_child(&ctx, &mut child, &kit, &record).await;
            assert_eq!(finished.exit_code, 0);
            assert_eq!(finished.earlier_zips, ["D:\\zips\\game-ss.zip"]);
            assert_eq!(finished.zip_marker.as_deref(), Some("D:\\zips\\game-sx.zip"));
        });
    }

    /// On Windows a child's output is read by a thread that cannot be stopped.
    #[test]
    fn a_read_that_never_ends_does_not_keep_the_command_open() {
        let start = Instant::now();
        let code = run_to_the_end(new_runtime().ok().unwrap(), async {
            let (begun, reads) = tokio::sync::oneshot::channel();
            tokio::task::spawn_blocking(move || {
                let _ = begun.send(());
                std::thread::sleep(Duration::from_secs(60));
            });
            reads.await.unwrap();
            7
        });
        assert_eq!(code, 7);
        assert!(start.elapsed() < Duration::from_secs(30));
    }

    /// Ctrl+C in the second flight of a series must reach that flight.
    #[test]
    fn ctrl_c_cancels_the_flight_that_flies_now() {
        let dir = build_repairs::ScratchFolder::new("cli-ctrl-c").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        assert_eq!(run_to_cancel(&runs, "first"), "first", "nothing flies yet");
        let _lock = runs.acquire().unwrap();
        let first = runs.begin("first", "freecam", "Game", None, "2026-12-27T10:00:00Z");
        assert_eq!(run_to_cancel(&runs, "first"), "first");
        first.finish("completed", "");
        let second = runs.begin("second", "freecam", "Game", None, "2026-12-27T10:10:00Z");
        assert_eq!(run_to_cancel(&runs, "first"), "second");
        runs.request_cancel(&run_to_cancel(&runs, "first")).unwrap();
        assert!(second.cancel_requested());
    }

    #[test]
    fn a_kit_run_without_a_window_reports_and_can_be_cancelled() {
        let dir = build_repairs::ScratchFolder::new("cli-kit").unwrap();
        let runs = Runs::new(dir.0.join("runs"));
        let _lock = runs.acquire().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let mut kit = stand_in("'game-ss : pid 1'; 'fps=61.5'; 'FAIRBENCH_ZIP=D:\\zips\\game-ss.zip'; exit 3", &dir.0);
            let (ctx, record) = (context(), runs.begin("k", "kit", "Game", Some("series-s"), "2026-12-25T10:00:00Z"));
            let mut child = kit.command.spawn().unwrap();
            let finished = monitor_child(&ctx, &mut child, &kit, &record).await;
            assert_eq!((finished.exit_code, finished.zip_marker.as_deref()), (3, Some("D:\\zips\\game-ss.zip")));
            note_progress(&record, &ctx.job_status);
            let now = status(&runs, &[], None).unwrap();
            assert_eq!((&now["kind"], &now["phase"], &now["scene"], &now["live_fps"]), (&json!("kit"), &json!("measured"), &json!("game-ss"), &json!(61.5)));

            // Abort in the window asks through the cancel file.
            let mut kit = stand_in("Start-Sleep 60", &dir.0);
            let (ctx, record) = (context(), runs.begin("c", "kit", "Game", Some("series-s"), "2026-12-25T10:00:00Z"));
            let mut child = kit.command.spawn().unwrap();
            runs.request_cancel("c").unwrap();
            let start = Instant::now();
            monitor_child(&ctx, &mut child, &kit, &record).await;
            assert!(start.elapsed() < Duration::from_secs(30) && *ctx.abort_flag.lock().unwrap());
        });
    }
}
