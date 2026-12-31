//! Manual in-app updates for the portable Windows release.
//!
//! The Tauri updater plugin checks the signed update manifest and verifies the downloaded
//! archive. Meridian then swaps its own folder (exe, kit and flight runner) after it exits, because
//! the release is a portable ZIP rather than an installer.
//!
//! Up to v0.2.0-rc3a the app was called Dora Bench, and its updater only takes an archive with `Dora Bench/Dora-Bench.exe`
//! and starts that exe again. So the update archive has that layout, with Meridian.exe beside it.

use std::fs;
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
#[cfg(not(windows))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
#[cfg(not(windows))]
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use tauri_plugin_updater::UpdaterExt;

/// The folder in the archive: of the download, and of the update archive.
const RELEASE_ROOTS: [&str; 2] = ["Meridian", "Dora Bench"];
const RELEASE_EXE: &str = "Meridian.exe";
/// The name of the exe up to v0.2.0-rc3a. A folder that was updated from there still has it.
const OLD_EXE: &str = "Dora-Bench.exe";
const MAX_UPDATE_BYTES: usize = 512 * 1024 * 1024;
const STABLE_ENDPOINTS: [&str; 2] = [
    "https://raw.githubusercontent.com/ERROR890/meridian/updater/meridian-latest.json",
    "https://raw.githubusercontent.com/ERROR890/bench-rs/updater/meridian-latest.json",
];
const BETA_ENDPOINTS: [&str; 2] = [
    "https://raw.githubusercontent.com/ERROR890/meridian/updater/meridian-beta.json",
    "https://raw.githubusercontent.com/ERROR890/bench-rs/updater/meridian-beta.json",
];

fn endpoints_for_channel(beta: bool) -> Result<Vec<tauri::Url>, String> {
    let urls = if beta { BETA_ENDPOINTS } else { STABLE_ENDPOINTS };
    urls.iter()
        .map(|raw| tauri::Url::parse(raw).map_err(|err| format!("Invalid updater URL: {}", err)))
        .collect()
}
const UPDATE_HELPER: &str = concat!(r#"
$ErrorActionPreference = 'Stop'
"#, include_str!("safe_tree.ps1"), r#"
function Write-Log([string]$Message) {
    try {
        Add-Content -LiteralPath $Log -Value ("{0} {1}" -f (Get-Date -Format o), $Message)
    } catch { }
}
$Stage = $env:MERIDIAN_UPDATE_STAGE
$Sha256 = $env:MERIDIAN_UPDATE_SHA256
$Target = $env:MERIDIAN_UPDATE_TARGET
$Exe = $env:MERIDIAN_UPDATE_EXE
$WaitPid = [int]$env:MERIDIAN_UPDATE_WAIT_PID
$Log = $env:MERIDIAN_UPDATE_LOG
$ProtectTarget = $env:MERIDIAN_UPDATE_PROTECT_TARGET -eq '1'
$UntrustedSids = @()
if ($env:MERIDIAN_UPDATE_UNTRUSTED_SIDS) {
    $UntrustedSids = @($env:MERIDIAN_UPDATE_UNTRUSTED_SIDS -split ',' | Where-Object { $_ })
}
$LockWait = 30
try {
    if (-not $Stage -or -not (Test-Path -LiteralPath $Stage -PathType Container)) { throw "Staging folder is missing." }
    Assert-SafeTree $Stage
    Assert-NoUntrustedWrite -Path $Stage
    $archive = Join-Path $Stage "update.zip"
    $payloadDir = Join-Path $Stage "payload"
    Assert-SafeTree $archive
    Assert-SafeTree $Target
    Assert-SafeTree ([IO.Path]::GetDirectoryName($Log)) -ParentsOnly
    if (Test-Path -LiteralPath $Log) { Assert-SafeTree $Log }
    $safeLog = $true
    if ($ProtectTarget) {
        Assert-NoUntrustedWrite -Path $Target -ExtraSids $UntrustedSids
        if (Test-Path -LiteralPath $Exe) { Assert-NoUntrustedWrite -Path $Exe -ExtraSids $UntrustedSids }
    }
    Write-Log "waiting for process $WaitPid"
    try { Wait-Process -Id $WaitPid -Timeout 90 -ErrorAction Stop } catch { }
    Start-Sleep -Milliseconds 500
    if ($Sha256 -notmatch '^[0-9a-fA-F]{64}$') { throw "Invalid expected update hash." }
    if (-not (Test-Path -LiteralPath $archive -PathType Leaf)) { throw "Update archive is missing." }
    if (Test-Path -LiteralPath $payloadDir) { throw "Payload folder already exists." }
    $initial = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    if ($initial -ne $Sha256) { throw "Update archive changed after verification." }
    New-Item -ItemType Directory -Path $payloadDir | Out-Null
    Assert-SafeTree $payloadDir
    Assert-SafeTree $archive
    $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash
    if ($actual -ne $Sha256) { throw "Update archive changed before extraction." }
    Expand-Archive -LiteralPath $archive -DestinationPath $payloadDir -Force
    Assert-SafeTree $payloadDir
    $payload = @("Meridian", "Dora Bench") | ForEach-Object { Join-Path $payloadDir $_ } | Where-Object { Test-Path (Join-Path $_ "Meridian.exe") } | Select-Object -First 1
    if (-not $payload) { throw "Update archive has no Meridian.exe" }
    New-Item -ItemType Directory -Force -Path $Target | Out-Null
    # A program that is still open cannot be replaced. This is found out before any file changes: an update that
    # stops in the middle leaves the new kit and runner beside the old Meridian.exe.
    $payloadRoot = (Get-Item -LiteralPath $payload).FullName
    $locked = @(Get-ChildItem -LiteralPath $payloadRoot -Recurse -File | Where-Object { $_.Extension -in ".exe", ".dll" } |
        ForEach-Object { Join-Path $Target $_.FullName.Substring($payloadRoot.Length).TrimStart("\") } | Where-Object { Test-Path -LiteralPath $_ })
    for ($waited = 0; $locked; $waited++) {
        $locked = @($locked | Where-Object { try { [IO.File]::Open($_, "Open", "ReadWrite", "None").Close(); $false } catch { $true } })
        if (-not $locked) { break }
        if ($waited -ge $LockWait) { throw ("nothing was changed, because these are still in use: " + ($locked -join ", ")) }
        Start-Sleep -Seconds 1
    }
    Assert-SafeTree $Stage
    Assert-SafeTree $Target
    & "$env:SystemRoot\System32\robocopy.exe" $payload $Target /E /XJ /IS /IT /XF "Dora-Bench.exe" /R:2 /W:1 /NJH /NJS /NP | Out-Null
    $code = $LASTEXITCODE
    if ($code -ge 8) { throw "robocopy failed with exit code $code" }
    # Shortcuts to the old name must not start an old version.
    $old = Join-Path $Target "Dora-Bench.exe"
    if (Test-Path -LiteralPath $old) { Copy-Item -LiteralPath (Join-Path $Target "Meridian.exe") -Destination $old -Force }
    $Exe = Join-Path $Target "Meridian.exe"
    Assert-SafeTree $Exe
    if ($ProtectTarget) {
        Assert-NoUntrustedWrite -Path $Target -ExtraSids $UntrustedSids
        Assert-NoUntrustedWrite -Path $Exe -ExtraSids $UntrustedSids
    }
    Write-Log "updated $Target; starting $Exe"
    Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue
    Start-Process -FilePath $Exe -WorkingDirectory $Target
} catch {
    if (-not $safeLog) { exit 1 }
    Assert-SafeTree $Target
    Write-Log ("FAILED: " + $_.Exception.Message)
    try {
        if ($ProtectTarget) {
            Assert-NoUntrustedWrite -Path $Target -ExtraSids $UntrustedSids
            if (Test-Path -LiteralPath $Exe) { Assert-NoUntrustedWrite -Path $Exe -ExtraSids $UntrustedSids }
        }
        if (Test-Path -LiteralPath $Exe) { Assert-SafeTree $Exe } else { Assert-SafeTree ([IO.Path]::GetDirectoryName($Exe)) -ParentsOnly }
        Start-Process -FilePath $Exe -WorkingDirectory $Target
    } catch { }
    exit 1
} finally {
    if ($Stage -and (Test-Path -LiteralPath $Stage)) { Assert-SafeTree $Stage; Remove-Item -LiteralPath $Stage -Recurse -Force -ErrorAction SilentlyContinue }
}
"#);

/// The signed update archive is a Windows program.
fn only_on_windows() -> Result<(), String> {
    if cfg!(windows) { return Ok(()); }
    Err("In-app updates are for Windows. On Linux, download the new AppImage from GitHub Releases.".into())
}

fn error_text(err: impl std::fmt::Display) -> String {
    let text = err.to_string();
    if text.contains("404") || text.to_ascii_lowercase().contains("not found") {
        "No update manifest has been published yet.".to_string()
    } else {
        format!("Update check failed: {}", text)
    }
}

/// A downloaded release ZIP must be the portable Meridian archive and may not contain paths
/// that escape its one folder.
fn validate_portable_release_zip(bytes: &[u8]) -> Result<(), String> {
    const MAX_ENTRIES: usize = 2000;
    const MAX_UNCOMPRESSED: u64 = 1024 * 1024 * 1024;
    if bytes.len() > MAX_UPDATE_BYTES {
        return Err("The update package is larger than 512 MB.".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|err| format!("The update package is not a valid ZIP: {}", err))?;
    if archive.len() > MAX_ENTRIES {
        return Err("The update package has too many files.".into());
    }
    let mut has_exe = false;
    let mut root = None;
    let mut total_uncompressed: u64 = 0;
    let mut seen = std::collections::HashSet::new();
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(|err| format!("Could not read the update package: {}", err))?;
        let raw = file.name().map_err(|err| format!("Could not read the update package: {}", err))?.replace('\\', "/");
        if file.is_symlink() {
            return Err(format!("Symlink not allowed in update package: {}", raw));
        }
        let is_dir = raw.ends_with('/');
        let trimmed = raw.trim_end_matches('/');
        if !seen.insert(trimmed.to_ascii_lowercase()) {
            return Err(format!("Duplicate entry in the update package: {}", raw));
        }
        if is_dir && RELEASE_ROOTS.contains(&trimmed) {
            if root.get_or_insert_with(|| trimmed.to_string()) != trimmed {
                return Err(format!("Unexpected file in the update package: {}", raw));
            }
            continue;
        }
        let (folder, rel) = trimmed.split_once('/').filter(|(folder, _)| RELEASE_ROOTS.contains(folder))
            .ok_or_else(|| format!("Unexpected file in the update package: {}", raw))?;
        if root.get_or_insert_with(|| folder.to_string()) != folder {
            return Err(format!("Unexpected file in the update package: {}", raw));
        }
        if rel.is_empty()
            || rel.starts_with('/')
            || rel.contains(':')
            || rel.split('/').any(|part| part.is_empty() || part == "." || part == ".." || part.ends_with('.') || part.ends_with(' '))
        {
            return Err(format!("Unsafe path in the update package: {}", raw));
        }
        if is_dir { continue; }
        total_uncompressed = total_uncompressed.saturating_add(file.size());
        if total_uncompressed > MAX_UNCOMPRESSED {
            return Err("The update package expands past 1 GB.".into());
        }
        if rel == RELEASE_EXE { has_exe = true; }
    }
    if !has_exe {
        return Err("The update package has no Meridian.exe.".into());
    }
    Ok(())
}

fn ensure_writable_folder(dir: &Path) -> Result<(), String> {
    let probe = dir.join(format!(".meridian-update-probe-{}.tmp", std::process::id()));
    let opened = fs::OpenOptions::new().write(true).create_new(true).open(&probe);
    match opened {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            Ok(())
        }
        Err(err) => Err(format!("The Meridian folder {} cannot be updated: {}", dir.display(), err)),
    }
}

fn busy_message() -> &'static str {
    "Stop the active run or build before installing an update."
}

fn app_is_busy(state: &crate::AppState) -> bool {
    let job = state.job_pid.lock().ok().map(|pid| pid.is_some()).unwrap_or(false);
    let build = state.build_active.lock().map(|active| *active).unwrap_or(false);
    let build_pid = state.build_pid.lock().ok().map(|pid| pid.is_some()).unwrap_or(false);
    job || build || build_pid || crate::run_record::runs().elsewhere().is_some()
}

/// Where the archive, the helper and its log wait until Meridian has closed. The helper runs with Meridian's rights.
/// When Meridian runs elevated under another account than the person at the screen, its data folder is that
/// person's, who could then change the helper before it starts. So the files wait in the folder of Meridian's own
/// account. `own_local`: the LOCALAPPDATA of this process.
fn staging_folder(app_data: &Path, behind_elevation: bool, own_local: Option<&Path>) -> Result<PathBuf, String> {
    if !behind_elevation { return Ok(app_data.join("updates")); }
    match own_local.filter(|local| local.is_absolute()) {
        Some(local) => Ok(local.join("Meridian").join("updates")),
        // Never the shared folder instead: nothing is installed.
        None => Err("Meridian runs as an administrator and did not find the data folder of that account (LOCALAPPDATA), so the update was not installed. Download the latest ZIP from GitHub Releases.".into()),
    }
}

#[cfg(windows)]
fn system_powershell() -> PathBuf {
    #[link(name = "kernel32")]
    extern "system" {
        fn GetSystemDirectoryW(buffer: *mut u16, size: u32) -> u32;
    }
    let mut buf = [0u16; 260];
    let len = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if len > 0 && len < buf.len() {
        let candidate = PathBuf::from(String::from_utf16_lossy(&buf[..len]))
            .join(r"WindowsPowerShell\v1.0\powershell.exe");
        if candidate.is_file() { return candidate; }
    }
    PathBuf::from("powershell.exe")
}

#[cfg(not(windows))]
fn system_powershell() -> PathBuf { PathBuf::from("powershell.exe") }

/// Refuses a path when any ancestor or the path itself is a symlink or junction.
fn assert_safe_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err(format!("Update path is not absolute: {}", path.display()));
    }
    for part in path.ancestors().filter(|part| !part.as_os_str().is_empty()) {
        let meta = match fs::symlink_metadata(part) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("Could not inspect {}: {}", part.display(), err)),
        };
        if meta.file_type().is_symlink() {
            return Err(format!("Refusing update path through a link: {}", part.display()));
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const REPARSE_POINT: u32 = 0x400;
            if meta.file_attributes() & REPARSE_POINT != 0 {
                return Err(format!("Refusing update path through a reparse point: {}", part.display()));
            }
        }
    }
    Ok(())
}

#[cfg(windows)]
fn random_u128() -> Result<u128, String> {
    #[link(name = "bcrypt")]
    extern "system" {
        fn BCryptGenRandom(algorithm: *mut std::ffi::c_void, buffer: *mut u8, len: u32, flags: u32) -> i32;
    }
    let mut bytes = [0u8; 16];
    let status = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), bytes.as_mut_ptr(), bytes.len() as u32, 0x0000_0002)
    };
    if status < 0 {
        return Err(format!("Could not generate a staging name (BCryptGenRandom {status:#x})."));
    }
    Ok(u128::from_le_bytes(bytes))
}

#[cfg(not(windows))]
fn random_u128() -> Result<u128, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as u128;
    let count = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    Ok(nanos ^ (count << 64) ^ (u128::from(std::process::id()) << 32))
}

/// Checks the staging folder's ACL in a separate PowerShell process. The helper repeats this
/// check before it uses the folder, so a folder that another account can change is never used.
#[cfg(windows)]
fn assert_no_untrusted_write(path: &Path, extra_sids: &[String]) -> Result<(), String> {
    for sid in extra_sids {
        if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
            return Err("Invalid account SID for the update ACL check.".into());
        }
    }
    let extra = if extra_sids.is_empty() {
        "@()".to_string()
    } else {
        format!("@({})", extra_sids.iter().map(|sid| format!("'{}'", sid)).collect::<Vec<_>>().join(","))
    };
    let script = format!(
        "$ErrorActionPreference = 'Stop'\n{}\ntry {{ Assert-NoUntrustedWrite -Path $env:MERIDIAN_ACL_PATH -ExtraSids {} }} \
         catch {{ [Console]::Out.WriteLine($_.Exception.Message); exit 1 }}",
        include_str!("safe_tree.ps1"),
        extra
    );
    let mut command = Command::new(system_powershell());
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-EncodedCommand"])
        .arg(super::utf16le_base64(&script))
        .env("MERIDIAN_ACL_PATH", path)
        .env_remove("PSModulePath")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|err| format!("Could not check update path permissions: {}", err))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let detail = stdout
        .lines()
        .chain(stderr.lines())
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("#< CLIXML") && !line.starts_with("<Objs"))
        .unwrap_or("permission check failed");
    Err(detail.to_string())
}

#[cfg(not(windows))]
fn assert_no_untrusted_write(_path: &Path, _extra_sids: &[String]) -> Result<(), String> { Ok(()) }

fn assert_private_staging(path: &Path) -> Result<(), String> {
    assert_safe_path(path)?;
    assert_no_untrusted_write(path, &[])
}

/// Creates an unpredictable, new directory and verifies that another account cannot change it.
fn create_staging_folder(base: &Path) -> Result<PathBuf, String> {
    assert_safe_path(base)?;
    fs::create_dir_all(base).map_err(|err| format!("Could not create {}: {}", base.display(), err))?;
    assert_safe_path(base)?;
    for _ in 0..16 {
        let stage = base.join(format!("update-{:032x}", random_u128()?));
        match fs::create_dir(&stage) {
            Ok(()) => {
                if let Err(why) = assert_safe_path(&stage).and_then(|()| assert_private_staging(&stage)) {
                    let _ = fs::remove_dir(&stage);
                    return Err(why);
                }
                return Ok(stage);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("Could not create a staging folder in {}: {}", base.display(), err)),
        }
    }
    Err(format!("Could not create a unique staging folder in {}.", base.display()))
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| format!("Could not create {}: {}", path.display(), err))?;
    file.write_all(bytes).map_err(|err| format!("Could not write {}: {}", path.display(), err))?;
    file.sync_all().map_err(|err| format!("Could not flush {}: {}", path.display(), err))
}

fn elevated_target_sids() -> Result<Vec<String>, String> {
    let own = super::own_account().ok_or("Could not identify the Windows account running Meridian.")?;
    let own_sid = crate::session_user::sid_of(&own)
        .ok_or("Could not verify the Windows account running Meridian for an elevated update.")?;
    let mut sids = vec![own_sid];
    if let Some(user) = crate::session_user::behind_elevation() {
        let interactive = crate::session_user::sid_of(&user.account)
            .ok_or("Could not verify the signed-in user's Windows account for an elevated update.")?;
        if !sids.iter().any(|sid| sid.eq_ignore_ascii_case(&interactive)) {
            sids.push(interactive);
        }
    }
    Ok(sids)
}

/// An elevated helper must never replace or restart an executable from a folder that a
/// non-elevated or different account can change.
fn assert_elevated_target_safe(elevated: bool, target: &Path, exe: Option<&Path>, extra_sids: &[String]) -> Result<(), String> {
    if !elevated {
        return Ok(());
    }
    assert_safe_path(target)?;
    let refuse = |path: &Path, why: String| {
        Err(format!(
            "Meridian is running as an administrator from {}, which another or non-elevated account can change. \
             In-app updates will not replace or restart an elevated copy from there. Move Meridian to a protected \
             folder such as Program Files, or download the latest ZIP from GitHub Releases. ({why})",
            path.display()
        ))
    };
    if let Err(why) = assert_no_untrusted_write(target, extra_sids) {
        return refuse(target, why);
    }
    if let Some(exe) = exe.filter(|path| path.exists()) {
        if let Err(why) = assert_no_untrusted_write(exe, extra_sids) {
            return refuse(exe, why);
        }
    }
    Ok(())
}

/// The start of the update helper. The script is passed in memory with `-EncodedCommand`, not
/// as a file in the staging folder, so changing that folder cannot replace the helper code.
fn helper_command(
    script: &str,
    stage: &Path,
    sha256: &str,
    target: &Path,
    exe: &Path,
    wait_pid: u32,
    log: &Path,
    protect_target: bool,
    untrusted_sids: &[String],
) -> Command {
    let mut command = Command::new(system_powershell());
    command
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-WindowStyle", "Hidden", "-EncodedCommand"])
        .arg(super::utf16le_base64(script))
        .env("MERIDIAN_UPDATE_STAGE", stage)
        .env("MERIDIAN_UPDATE_SHA256", sha256)
        .env("MERIDIAN_UPDATE_TARGET", target)
        .env("MERIDIAN_UPDATE_EXE", exe)
        .env("MERIDIAN_UPDATE_WAIT_PID", wait_pid.to_string())
        .env("MERIDIAN_UPDATE_LOG", log)
        .env("MERIDIAN_UPDATE_PROTECT_TARGET", if protect_target { "1" } else { "0" })
        .env("MERIDIAN_UPDATE_UNTRUSTED_SIDS", untrusted_sids.join(","))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    // Started from PowerShell 7, the app has its module path, and Windows PowerShell cannot unpack the archive with those modules.
    command.env_remove("PSModulePath");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Not DETACHED_PROCESS: without a console, powershell.exe exits with code 0 and never runs the script.
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[tauri::command]
pub(crate) async fn check_for_app_update(app: AppHandle) -> Result<Value, String> {
    only_on_windows()?;
    let beta = crate::beta_updates_enabled(&crate::read_state());
    let channel = if beta { "beta" } else { "stable" };
    let endpoints = endpoints_for_channel(beta)?;
    let update = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(|err| error_text(err))?
        .build()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?;
    Ok(match update {
        None => json!({
            "ok": true,
            "available": false,
            "channel": channel,
            "currentVersion": env!("CARGO_PKG_VERSION"),
        }),
        Some(update) => json!({
            "ok": true,
            "available": true,
            "channel": channel,
            "version": update.version,
            "currentVersion": update.current_version,
            "notes": update.body.unwrap_or_default(),
            "date": update.date.map(|date| date.to_string()),
            "downloadUrl": update.download_url.as_str(),
        }),
    })
}

#[tauri::command]
pub(crate) async fn install_app_update(app: AppHandle) -> Result<Value, String> {
    only_on_windows()?;
    let state = app.state::<crate::AppState>();
    if app_is_busy(&state) { return Err(busy_message().into()); }

    let exe = std::env::current_exe().map_err(|err| format!("Could not find Meridian's exe: {}", err))?;
    if !exe.file_name().and_then(|name| name.to_str()).is_some_and(|name| [RELEASE_EXE, OLD_EXE].contains(&name)) {
        return Err("In-app updates are for the packaged Meridian release. Download the latest ZIP from GitHub Releases.".into());
    }
    let target = exe.parent().map(Path::to_path_buf)
        .ok_or("Could not find Meridian's folder.")?;
    let elevated = crate::session_user::is_admin();
    let untrusted_sids = if elevated { elevated_target_sids()? } else { Vec::new() };
    assert_elevated_target_safe(elevated, &target, Some(&exe), &untrusted_sids)?;
    ensure_writable_folder(&target)?;

    let beta = crate::beta_updates_enabled(&crate::read_state());
    let endpoints = endpoints_for_channel(beta)?;
    let update = app
        .updater_builder()
        .endpoints(endpoints)
        .map_err(|err| error_text(err))?
        .build()
        .map_err(|err| error_text(err))?
        .check()
        .await
        .map_err(|err| error_text(err))?
        .ok_or("Meridian is already up to date.")?;

    if update.download_url.scheme() != "https" {
        return Err("Refusing non-HTTPS update download URL.".into());
    }
    let bytes = update
        .download(|_chunk, _total| {}, || {})
        .await
        .map_err(|err| format!("Could not download the update: {}", err))?;
    validate_portable_release_zip(&bytes)?;

    if app_is_busy(&state) { return Err(busy_message().into()); }

    let own_local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let updates = staging_folder(&crate::app_data_dir(), crate::session_user::behind_elevation().is_some(), own_local.as_deref())?;
    let stage = create_staging_folder(&updates)?;
    let zip_path = stage.join("update.zip");
    let log_path = stage.join("apply-update.log");
    write_new_file(&zip_path, &bytes)?;
    let zip_sha256 = match crate::receipt::sha256_file(&zip_path) {
        Ok(digest) => digest,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("Could not hash the update: {}", err));
        }
    };
    if let Err(err) = write_new_file(&log_path, b"") {
        let _ = fs::remove_dir_all(&stage);
        return Err(err);
    }

    let mut command = helper_command(
        UPDATE_HELPER,
        &stage,
        &zip_sha256,
        &target,
        &exe,
        std::process::id(),
        &log_path,
        elevated,
        &untrusted_sids,
    );
    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) => {
            let _ = fs::remove_dir_all(&stage);
            return Err(format!("Could not start the updater: {}", err));
        }
    };
    drop(child);

    let exiting = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(600)).await;
        exiting.exit(0);
    });
    Ok(json!({
        "ok": true,
        "installing": true,
        "version": update.version,
        "message": format!("Installing Meridian {}. It will close and restart to finish.", update.version),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn release_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, body) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn accepts_the_download_and_the_update_archive() {
        for root in RELEASE_ROOTS {
            let names = ["Meridian.exe", "activity-kit/Start-Bench.ps1", "runner/CREDITS.md"].map(|name| format!("{root}/{name}"));
            assert!(validate_portable_release_zip(&release_zip(&names.each_ref().map(|name| (name.as_str(), "MZ")))).is_ok(), "{root}");
        }
    }

    #[test]
    fn rejects_unexpected_or_unsafe_entries() {
        let refused = |entries: &[(&str, &str)]| validate_portable_release_zip(&release_zip(entries)).unwrap_err();
        assert!(refused(&[("freecam.json", "{}"), ("Meridian/Meridian.exe", "MZ")]).contains("Unexpected file"));
        assert!(refused(&[("Other/Meridian.exe", "MZ")]).contains("Unexpected file"));
        assert!(refused(&[("Meridian/Meridian.exe", "MZ"), ("Dora Bench/Dora-Bench.exe", "MZ")]).contains("Unexpected file"), "one folder only");
        assert!(refused(&[("Meridian/../evil.txt", "x"), ("Meridian/Meridian.exe", "MZ")]).contains("Unsafe path"));
        assert!(refused(&[("Meridian/../escape/", ""), ("Meridian/Meridian.exe", "MZ")]).contains("Unsafe path"));
        assert!(refused(&[("Meridian/activity-kit/Start-Bench.ps1", "# kit")]).contains("Meridian.exe"));
        assert!(refused(&[("Dora Bench/Dora-Bench.exe", "MZ")]).contains("Meridian.exe"), "a release from before the new name");
        assert!(validate_portable_release_zip(&release_zip(&[
            ("Meridian/", ""), ("Meridian/activity-kit/", ""), ("Meridian/Meridian.exe", "MZ"),
        ])).is_ok(), "safe directory entries stay accepted");
        assert!(validate_portable_release_zip(b"not a zip").is_err());
    }

    /// Older copies cannot install any update, so new versions must stay out of the manifest that those copies read.
    #[test]
    fn new_versions_have_their_own_manifest() {
        let config: Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let endpoints = config["plugins"]["updater"]["endpoints"].as_array().unwrap();
        assert!(!endpoints.is_empty());
        for url in endpoints { assert!(url.as_str().unwrap().ends_with("/updater/meridian-latest.json"), "{url}"); }
        assert!(include_str!("../../tools/package.py").contains("MANIFEST = \"meridian-latest.json\""), "package.py writes another file");
    }

    #[test]
    fn beta_channel_switches_to_beta_manifest() {
        let stable = endpoints_for_channel(false).unwrap();
        let beta = endpoints_for_channel(true).unwrap();
        assert_eq!(stable.len(), 2);
        assert_eq!(beta.len(), 2);
        assert!(stable.iter().all(|u| u.as_str().ends_with("/updater/meridian-latest.json")));
        assert!(beta.iter().all(|u| u.as_str().ends_with("/updater/meridian-beta.json")));
    }

    /// A standard user who gave an administrator's password has Meridian's data in their own folder. The helper
    /// runs as that administrator, so it must not wait where the standard user can write.
    #[cfg(windows)]
    #[test]
    fn the_helper_waits_where_only_meridians_own_account_can_write() {
        let (shared, own) = (Path::new(r"D:\Profiles\guest\Local\Meridian"), Path::new(r"D:\Profiles\admin\Local"));
        assert_eq!(staging_folder(shared, false, Some(own)).unwrap(), shared.join("updates"), "one account: its own data folder, as before");
        assert_eq!(staging_folder(shared, false, None).unwrap(), shared.join("updates"));
        assert_eq!(staging_folder(shared, true, Some(own)).unwrap(), own.join("Meridian").join("updates"));
        for unknown in [None, Some(Path::new("Local"))] {
            assert!(staging_folder(shared, true, unknown).unwrap_err().contains("was not installed"), "never the shared folder: {unknown:?}");
        }
    }

    /// The helper with the real validation, but with `Start-Process` and the lock wait made test-safe.
    #[cfg(windows)]
    fn test_helper(lock_wait: u32) -> String {
        let start = "Start-Process -FilePath $Exe -WorkingDirectory $Target";
        assert_eq!(UPDATE_HELPER.matches("Start-Process").count(), UPDATE_HELPER.matches(start).count());
        let wait = "$LockWait = 30";
        assert_eq!(UPDATE_HELPER.matches(wait).count(), 1);
        UPDATE_HELPER
            .replace(start, "Write-Log \"started $Exe\"")
            .replace(wait, &format!("$LockWait = {lock_wait}"))
    }

    #[cfg(windows)]
    fn stage_with_archive(dir: &crate::build_repairs::ScratchFolder, archive: &[(&str, &str)]) -> (PathBuf, String) {
        let stage = create_staging_folder(&dir.0.join("updates")).unwrap();
        let zip = stage.join("update.zip");
        write_new_file(&zip, &release_zip(archive)).unwrap();
        let digest = crate::receipt::sha256_file(&zip).unwrap();
        (stage, digest)
    }

    /// Runs the helper on a folder. It writes down what it would start.
    #[cfg(windows)]
    fn update(archive: &[(&str, &str)], installed: &[(&str, &str)]) -> crate::build_repairs::ScratchFolder {
        let (dir, status) = run_update(archive, installed, None);
        assert!(status.success(), "{status}");
        dir
    }

    /// `in_use`: a file of the installed folder that another program has open during the update.
    #[cfg(windows)]
    fn run_update(archive: &[(&str, &str)], installed: &[(&str, &str)], in_use: Option<&str>) -> (crate::build_repairs::ScratchFolder, std::process::ExitStatus) {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = crate::build_repairs::ScratchFolder::new("update").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        for (name, body) in installed { fs::write(target.join(name), body).unwrap(); }
        let (stage, digest) = stage_with_archive(&dir, archive);
        let _open = in_use.map(|name| fs::OpenOptions::new().read(true).share_mode(0).open(target.join(name)).unwrap());
        // No process has this id.
        let status = helper_command(&test_helper(1), &stage, &digest, &target, &target.join("Dora-Bench.exe"), 999_999_999, &dir.0.join("log.txt"), false, &[])
            .status().unwrap();
        (dir, status)
    }

    /// A Meridian.exe that is still open stops the update before the first file: the old program with the new kit
    /// and runner beside it is an install that nobody tested.
    #[cfg(windows)]
    #[test]
    fn a_program_that_is_still_open_leaves_the_folder_as_it_was() {
        let archive = [("Dora Bench/Meridian.exe", "new"), ("Dora Bench/LICENSE", "new"), ("Dora Bench/runner/meridian-runner.exe", "new"),
            ("Dora Bench/activity-kit/Start-Bench.ps1", "new")];
        let installed = [("Meridian.exe", "old"), ("LICENSE", "old")];
        let (dir, status) = run_update(&archive, &installed, Some("Meridian.exe"));
        assert_eq!(status.code(), Some(1));
        let target = dir.0.join("Dora Bench");
        for (name, body) in installed { assert_eq!(fs::read_to_string(target.join(name)).unwrap(), body, "{name}"); }
        assert!(!target.join("runner").exists() && !target.join("activity-kit").exists(), "nothing new was copied");
        let log = fs::read_to_string(dir.0.join("log.txt")).unwrap();
        assert!(log.contains("FAILED: nothing was changed") && log.contains("Meridian.exe") && log.contains("started "), "{log}");

        // The same update goes through when nothing has the program open.
        let (dir, status) = run_update(&archive, &installed, None);
        assert!(status.success(), "{status}");
        assert_eq!(fs::read_to_string(dir.0.join("Dora Bench").join("runner").join("meridian-runner.exe")).unwrap(), "new");
    }

    #[cfg(windows)]
    #[test]
    fn a_changed_update_archive_is_rejected_before_extracting() {
        let dir = crate::build_repairs::ScratchFolder::new("update-hash").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("Meridian.exe"), "old").unwrap();
        let (stage, _) = stage_with_archive(&dir, &[("Dora Bench/Meridian.exe", "new")]);
        let status = helper_command(&test_helper(1), &stage, &"0".repeat(64), &target, &target.join("Dora-Bench.exe"), 999_999_999, &dir.0.join("log.txt"), false, &[])
            .status().unwrap();
        assert_eq!(status.code(), Some(1));
        assert_eq!(fs::read_to_string(target.join("Meridian.exe")).unwrap(), "old");
        let log = fs::read_to_string(dir.0.join("log.txt")).unwrap();
        assert!(log.contains("Update archive changed after verification"), "{log}");
    }

    #[cfg(windows)]
    #[test]
    fn the_archive_hash_is_checked_again_immediately_before_extraction() {
        let dir = crate::build_repairs::ScratchFolder::new("update-rehash").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("Meridian.exe"), "old").unwrap();
        let (stage, digest) = stage_with_archive(&dir, &[("Dora Bench/Meridian.exe", "new")]);
        let first = "    $initial = (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash\n    if ($initial -ne $Sha256) { throw \"Update archive changed after verification.\" }";
        let script = test_helper(1);
        assert_eq!(script.matches(first).count(), 1);
        let tampered = format!("{}\n    Set-Content -LiteralPath $archive -Value 'tampered'", first);
        let script = script.replace(first, &tampered);
        let status = helper_command(&script, &stage, &digest, &target, &target.join("Dora-Bench.exe"), 999_999_999, &dir.0.join("log.txt"), false, &[])
            .status().unwrap();
        assert_eq!(status.code(), Some(1));
        assert_eq!(fs::read_to_string(target.join("Meridian.exe")).unwrap(), "old");
        let log = fs::read_to_string(dir.0.join("log.txt")).unwrap();
        assert!(log.contains("Update archive changed before extraction"), "{log}");
    }

    #[cfg(windows)]
    #[test]
    fn staging_paths_are_unpredictable_and_acl_checked() {
        let dir = crate::build_repairs::ScratchFolder::new("update-stage").unwrap();
        let base = dir.0.join("updates");
        let first = create_staging_folder(&base).unwrap();
        let second = create_staging_folder(&base).unwrap();
        assert_ne!(first, second, "every update gets a fresh unpredictable folder");
        assert_eq!(first.parent(), Some(base.as_path()));
        assert!(first.file_name().unwrap().to_string_lossy().starts_with("update-"));
        assert_private_staging(&first).unwrap();
        let granted = Command::new("icacls")
            .arg(&first)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)M"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{}", String::from_utf8_lossy(&granted.stderr));
        let refused = assert_private_staging(&first).unwrap_err();
        assert!(refused.contains("Refusing") && refused.contains("S-1-5-32-545"), "{refused}");
    }

    #[cfg(windows)]
    #[test]
    fn elevated_updates_refuse_user_writable_targets() {
        let dir = crate::build_repairs::ScratchFolder::new("update-elevated").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        let exe = target.join("Meridian.exe");
        fs::write(&exe, "old").unwrap();
        let own = super::super::own_account().expect("the test account");
        let sid = crate::session_user::sid_of(&own).expect("the test account SID");
        let sids = [sid];
        let refused = assert_elevated_target_safe(true, &target, Some(&exe), &sids).unwrap_err();
        assert!(refused.contains("running as an administrator") && refused.contains("another or non-elevated account"), "{refused}");
        assert!(assert_elevated_target_safe(false, &target, Some(&exe), &sids).is_ok(), "unelevated updates keep working in a user folder");
    }

    #[cfg(windows)]
    #[test]
    fn a_protected_update_refuses_a_target_users_can_change() {
        let dir = crate::build_repairs::ScratchFolder::new("update-protected").unwrap();
        let target = dir.0.join("Dora Bench");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("Meridian.exe"), "old").unwrap();
        let granted = Command::new("icacls")
            .arg(&target)
            .args(["/grant", "*S-1-5-32-545:(OI)(CI)M"])
            .output()
            .unwrap();
        assert!(granted.status.success(), "{}", String::from_utf8_lossy(&granted.stderr));
        let (stage, digest) = stage_with_archive(&dir, &[("Dora Bench/Meridian.exe", "new")]);
        let log = dir.0.join("log.txt");
        let status = helper_command(&test_helper(1), &stage, &digest, &target, &target.join("Meridian.exe"), 999_999_999, &log, true, &[])
            .status().unwrap();
        assert_eq!(status.code(), Some(1));
        assert_eq!(fs::read_to_string(target.join("Meridian.exe")).unwrap(), "old");
        let text = fs::read_to_string(log).unwrap();
        assert!(text.contains("Refusing") && !text.contains("started "), "{text}");
    }

    #[test]
    fn directory_sync_refuses_junctions() {
        assert!(UPDATE_HELPER.contains(r#"& "$env:SystemRoot\System32\robocopy.exe" $payload $Target /E /XJ /IS /IT"#), "the sync must keep /XJ and System32 robocopy");
        assert!(!UPDATE_HELPER.contains(r#"robocopy.exe" $payload $Target /E /IS"#), "never sync through junctions");
        assert!(!UPDATE_HELPER.contains("& robocopy.exe "), "never invoke bare robocopy from PATH");
    }

    #[cfg(windows)]
    #[test]
    fn the_helper_updates_folders_of_both_names() {
        let archive = [("Dora Bench/Meridian.exe", "new"), ("Dora Bench/Dora-Bench.exe", "new"), ("Dora Bench/LICENSE", "text")];
        let read = |dir: &crate::build_repairs::ScratchFolder, name: &str| fs::read_to_string(dir.0.join("Dora Bench").join(name)).ok();
        let old = update(&archive, &[("Dora-Bench.exe", "old"), ("own.txt", "mine")]);
        for name in ["Meridian.exe", "Dora-Bench.exe"] { assert_eq!(read(&old, name).as_deref(), Some("new"), "{name}"); }
        assert_eq!(read(&old, "own.txt").as_deref(), Some("mine"));
        let log = fs::read_to_string(old.0.join("log.txt")).expect("the helper did not run");
        assert!(log.trim_end().ends_with("Meridian.exe") && log.contains("started ") && !log.contains("FAILED"), "{log}");
        let new = update(&archive, &[("Meridian.exe", "old")]);
        assert_eq!(read(&new, "Meridian.exe").as_deref(), Some("new"));
        assert_eq!(read(&new, "Dora-Bench.exe"), None, "a new install does not get the old name");
    }
}
