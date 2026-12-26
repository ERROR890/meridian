//! Whether this Linux PC has what a run of the Activity Kit needs: Proton, MangoHud and the game.

use serde_json::Value;
use std::fs;

/// What the page Benchmarks lists before a run.
pub(crate) fn readiness() -> Value {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut roots = vec![std::path::PathBuf::from(
        "/usr/share/steam/compatibilitytools.d",
    )];
    let mut layers = vec!["/usr/share", "/usr/local/share", "/etc"]
        .into_iter()
        .map(std::path::PathBuf::from)
        .collect::<Vec<_>>();
    if let Some(home) = home {
        layers.push(home.join(".local/share"));
        for steam in [
            ".steam/root",
            ".steam/steam",
            ".local/share/Steam",
            ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ] {
            for rel in ["steamapps/common", "compatibilitytools.d"] {
                roots.push(home.join(steam).join(rel));
            }
        }
    }
    let state = crate::read_state();
    let project = crate::active_project(&state);
    let root = crate::run_kit_root(project);
    let configured = crate::linux_config_str(&root, "proton");
    let mut candidates = std::collections::HashSet::new();
    if let Some(path) = configured {
        let path = match (path.strip_prefix("~/"), std::env::var_os("HOME")) {
            (Some(rel), Some(home)) => std::path::PathBuf::from(home).join(rel),
            _ => std::path::PathBuf::from(&path),
        };
        let file = if path.is_dir() {
            path.join("proton")
        } else {
            path
        };
        if file.is_file() {
            candidates.insert(file);
        }
    } else {
        for dir in roots {
            for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
                let path = entry.path().join("proton");
                if path.is_file() {
                    candidates.insert(path.canonicalize().unwrap_or(path));
                }
            }
        }
    }
    let game = project
        .get("game")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let enabled = fs::read_to_string(root.join("universal/config.linux.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(text.trim_start_matches('\u{feff}')).ok())
        .and_then(|config| config["linux"]["mangohud"].as_bool())
        .unwrap_or(true);
    let hud = layers.iter().any(|dir| {
        fs::read_dir(dir.join("vulkan/implicit_layer.d"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|e| {
                let name = e.file_name().to_string_lossy().to_lowercase();
                name.contains("mangohud") && name.ends_with(".json")
            })
    });
    serde_json::json!({"proton": candidates.len() == 1, "multiple": candidates.len() > 1,
        "mangohud": hud && enabled, "disabled": !enabled,
        "gameReady": crate::linux_game_path_problem(game, &root).is_none()})
}
