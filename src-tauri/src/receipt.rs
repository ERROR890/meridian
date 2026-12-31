//! Tolerant parsing of measurement receipts (`gate_receipt.json` / legacy receipts),
//! objective metadata helpers, and `<stem>.ready` / `.sha256` marker writing.
//!
//! Gate Rubric v3 (G0–G6) verdicts (`PASS`/`HOLD`/`REJECT`) are not enforced here.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Objective summary parsed from a measurement receipt or legacy `gate_receipt.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReceiptSummary {
    pub run_status: Option<String>,
    pub valid: bool,
    pub console: Option<String>,
    pub kv_receipt: Option<serde_json::Value>,
    pub notes: Vec<String>,
}

/// Tolerant parse of `gate_receipt.json`. Returns `None` when the file is missing,
/// unreadable, or not valid JSON. Legacy G0–G6 fields are ignored without parse errors.
#[allow(dead_code)]
pub fn read_gate_receipt(path: &Path) -> Option<ReceiptSummary> {
    let text = fs::read_to_string(path).ok()?;
    let text = text.trim_start_matches('\u{feff}');
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    parse_gate_receipt(&value)
}

/// Same as `read_gate_receipt`, for a receipt already parsed as JSON (e.g. from a result ZIP).
pub fn parse_gate_receipt(value: &serde_json::Value) -> Option<ReceiptSummary> {
    let obj = value.as_object()?;
    let run_status = obj
        .get("runStatus")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let completed = obj
        .get("completed")
        .and_then(|v| v.as_bool())
        .unwrap_or_else(|| {
            run_status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("COMPLETED"))
        });
    let status_ok = run_status
        .as_deref()
        .is_none_or(|s| s.eq_ignore_ascii_case("COMPLETED"));
    let valid = obj
        .get("valid")
        .and_then(|v| v.as_bool())
        .unwrap_or(completed)
        && status_ok;
    let console = obj
        .get("console")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let kv_receipt = obj
        .get("kv_receipt")
        .filter(|v| v.is_object())
        .cloned();
    let notes = obj
        .get("notes")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();

    Some(ReceiptSummary {
        run_status,
        valid,
        console,
        kv_receipt,
        notes,
    })
}

/// Objective boolean indicating whether console values held, if recorded in `receipt` or `fair.json`.
pub fn console_values_held(receipt: &serde_json::Value, fair: &serde_json::Value) -> Option<bool> {
    let said = [&fair["consoleValuesHeld"], &receipt["parity"]["consoleValuesHeld"]];
    said.iter().filter_map(|held| held.as_bool()).reduce(|a, b| a && b)
}

/// Streaming SHA-256 of a file, lowercase hex.
pub fn sha256_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{:02x}", byte);
    }
    Ok(hex)
}

/// Ready marker written next to a packed result zip as `<stem>.ready`.
/// Serialized with camelCase field names. `schema` is 1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadyMarker {
    pub schema: u32,
    pub build: String,
    pub commit: Option<String>,
    pub console: Option<String>,
    pub status: String,
    pub complete: bool,
    pub publishable: bool,
    pub zip: String,
    pub bytes: u64,
    pub sha256: String,
    pub ready_utc: String,
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_sibling(final_path: &Path, tag: &str) -> PathBuf {
    let mut name: OsString = final_path.as_os_str().to_os_string();
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    name.push(format!(".{}.{}.{}.tmp", tag, pid, n));
    PathBuf::from(name)
}

fn write_atomic(final_path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = final_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let temp = temp_sibling(final_path, "write");
    let result = (|| -> io::Result<()> {
        fs::write(&temp, bytes)?;
        fs::rename(&temp, final_path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

fn format_utc(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let secs = duration.as_secs();
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };

    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, minute, second
    )
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os: OsString = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// Writes `<zip>.sha256` and `<zip dir>/<zip stem>.ready` via temp files and rename.
pub fn write_ready_marker(
    zip: &Path,
    build: &str,
    commit: Option<&str>,
    console: Option<&str>,
    status: &str,
    complete: bool,
    receipt: Option<&ReceiptSummary>,
) -> io::Result<ReadyMarker> {
    let metadata = fs::metadata(zip)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "zip path is not a file",
        ));
    }
    let bytes = metadata.len();
    let sha256 = sha256_file(zip)?;
    let zip_name = zip
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    // Pure measurement validity: completed run with a valid, COMPLETED receipt.
    let publishable = complete
        && status.eq_ignore_ascii_case("COMPLETED")
        && receipt.is_some_and(|r| {
            r.valid
                && r.run_status
                    .as_deref()
                    .is_none_or(|s| s.eq_ignore_ascii_case("COMPLETED"))
        });
    let marker = ReadyMarker {
        schema: 1,
        build: build.to_string(),
        commit: commit.map(|s| s.to_string()),
        console: console.map(|s| s.to_string()),
        status: status.to_string(),
        complete,
        publishable,
        zip: zip_name.clone(),
        bytes,
        sha256: sha256.clone(),
        ready_utc: format_utc(SystemTime::now()),
    };

    let sha_path = append_suffix(zip, ".sha256");
    let sha_text = format!("{} *{}\n", sha256, zip_name);
    write_atomic(&sha_path, sha_text.as_bytes())?;

    let ready_path = zip.with_extension("ready");
    let json = serde_json::to_vec_pretty(&marker)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;
    write_atomic(&ready_path, &json)?;

    Ok(marker)
}

/// Recomputes the zip hash next to `<stem>.ready` and compares it with the marker.
#[allow(dead_code)]
pub fn verify_ready_marker(ready: &Path) -> Result<bool, String> {
    let text = fs::read_to_string(ready).map_err(|e| format!("read marker failed: {}", e))?;
    let text = text.trim_start_matches('\u{feff}');
    let marker: ReadyMarker =
        serde_json::from_str(text).map_err(|e| format!("parse marker failed: {}", e))?;
    let parent = ready.parent().unwrap_or_else(|| Path::new("."));
    let zip_path = if !marker.zip.is_empty()
        && !marker.zip.contains('/')
        && !marker.zip.contains('\\')
    {
        parent.join(&marker.zip)
    } else {
        ready.with_extension("zip")
    };
    let actual = sha256_file(&zip_path).map_err(|e| format!("hash zip failed: {}", e))?;
    let size = fs::metadata(&zip_path).map(|m| m.len()).unwrap_or(0);
    Ok(size == marker.bytes && actual == marker.sha256)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_legacy_gate_receipt_without_errors_or_gate_downgrades() {
        let legacy = json!({
            "overall": "HOLD",
            "runStatus": "COMPLETED",
            "console": "series-x",
            "gates": {
                "G1": {"status": "FAIL", "detail": "old gate"},
                "G2": {"status": "HOLD", "detail": "missing counter"}
            }
        });
        let summary = parse_gate_receipt(&legacy).unwrap();
        assert_eq!(summary.run_status.as_deref(), Some("COMPLETED"));
        assert!(summary.valid);
        assert_eq!(summary.console.as_deref(), Some("series-x"));
    }

    #[test]
    fn parses_new_measurement_receipt() {
        let modern = json!({
            "schema": "meridian/measurement-receipt",
            "runStatus": "COMPLETED",
            "valid": true,
            "completed": true,
            "console": "series-s",
            "kv_receipt": {"profile": "series-s", "output": "1920x1080"},
            "notes": ["note 1"]
        });
        let summary = parse_gate_receipt(&modern).unwrap();
        assert!(summary.valid);
        assert_eq!(summary.console.as_deref(), Some("series-s"));
        assert_eq!(summary.kv_receipt.unwrap()["output"], "1920x1080");
        assert_eq!(summary.notes, vec!["note 1"]);
    }

    #[test]
    fn sha256_known_bytes() {
        let dir = std::env::temp_dir().join(format!("meridian-sha256-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("abc.txt");
        fs::write(&file, b"abc").unwrap();
        assert_eq!(
            sha256_file(&file).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_and_verify_ready_marker_uses_measurement_validity_and_detects_tamper() {
        let dir = std::env::temp_dir().join(format!("meridian-receipt-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("run.zip");
        fs::write(&zip, b"PK\x03\x04test").unwrap();
        let receipt = ReceiptSummary {
            run_status: Some("COMPLETED".into()),
            valid: true,
            console: Some("series-x".into()),
            kv_receipt: None,
            notes: vec![],
        };
        let marker = write_ready_marker(&zip, "alpha", Some("abc"), Some("series-x"), "COMPLETED", true, Some(&receipt)).unwrap();
        assert!(marker.publishable);
        assert!(verify_ready_marker(&zip.with_extension("ready")).unwrap());
        // Tampering with the ZIP must invalidate marker verification.
        fs::write(&zip, b"PK\x03\x04tampered").unwrap();
        assert!(!verify_ready_marker(&zip.with_extension("ready")).unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_run_status_forces_invalid_even_when_valid_flag_is_true() {
        let failed = json!({
            "schema": "meridian/measurement-receipt",
            "runStatus": "FAILED",
            "valid": true,
            "completed": true
        });
        let summary = parse_gate_receipt(&failed).unwrap();
        assert!(!summary.valid);
    }

    #[test]
    fn missing_receipt_marks_ready_marker_not_publishable() {
        let dir = std::env::temp_dir().join(format!("meridian-receipt-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let zip = dir.join("run.zip");
        fs::write(&zip, b"PK\x03\x04test").unwrap();
        let marker = write_ready_marker(&zip, "alpha", Some("abc"), Some("series-x"), "COMPLETED", true, None).unwrap();
        assert!(!marker.publishable);
        let _ = fs::remove_dir_all(&dir);
    }
}
