//! Local, unprivileged inventory. No host names, PCI addresses or serials in the result.
use super::*;
#[cfg(target_os = "linux")]
use std::fs;

fn inventory(cpuinfo: &str, meminfo: &str, release: &str, pci: &str, smi: Option<String>) -> Base {
    fn field(line: &str) -> Option<(&str, &str)> {
        line.split_once(':').map(|(k, v)| (k.trim(), v.trim()))
    }
    let cpu = cpuinfo
        .lines()
        .filter_map(field)
        .find(|(k, _)| matches!(*k, "model name" | "Hardware"))
        .map(|(_, v)| v)
        .unwrap_or(std::env::consts::ARCH);
    let threads = cpuinfo
        .lines()
        .filter_map(field)
        .filter(|(k, _)| *k == "processor")
        .count();
    let mut cores = std::collections::HashSet::new();
    for block in cpuinfo.split("\n\n") {
        let mut fields = block.lines().filter_map(field);
        let socket = fields
            .clone()
            .find(|(k, _)| *k == "physical id")
            .map(|(_, v)| v);
        if let Some((_, core)) = fields.find(|(k, _)| *k == "core id") {
            cores.insert((socket, core));
        }
    }
    let kib = meminfo
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemTotal:")?
                .split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
        })
        .unwrap_or_default();
    let os = release
        .lines()
        .find_map(|line| line.strip_prefix("PRETTY_NAME="))
        .map(|v| v.trim_matches(['"', '\'']))
        .unwrap_or("Linux");
    let mut gpus: Vec<_> = smi
        .as_deref()
        .unwrap_or("")
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(',').map(str::trim);
            let name = fields.next()?;
            fields.next()?;
            Some(GpuInfo {
                name: name.into(),
                driver: fields.next().map(str::to_owned),
            })
        })
        .collect();
    for line in pci.lines() {
        if let Some((class, name)) = line.split_once(": ") {
            if [
                "VGA compatible controller",
                "3D controller",
                "Display controller",
            ]
            .iter()
            .any(|kind| class.ends_with(kind))
                && !(name.contains("NVIDIA") && !gpus.is_empty() && smi.is_some())
            {
                gpus.push(GpuInfo {
                    name: name.into(),
                    driver: None,
                });
            }
        }
    }
    Base {
        cpu: cpu.into(),
        threads: threads as u32,
        cores: cores.len() as u32,
        gpus: real_gpus_first(gpus, smi.as_deref()),
        nvidia_smi: smi,
        ram_gb: kib / 1048576.0,
        windows: os.into(),
        ..Base::default()
    }
}

#[cfg(target_os = "linux")]
pub(super) fn probe() -> Base {
    let read = |path: &str| fs::read_to_string(path).unwrap_or_default();
    let mut pci = hidden_command(Path::new("lspci"));
    pci.env("LC_ALL", "C");
    inventory(
        &read("/proc/cpuinfo"),
        &read("/proc/meminfo"),
        &read("/etc/os-release"),
        &run_with_timeout_for(pci, NVIDIA_TIMEOUT).unwrap_or_default(),
        probe_nvidia_smi(),
    )
}

#[cfg(target_os = "linux")]
pub(super) fn readiness() -> Value {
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

#[test]
fn linux_hardware_without_a_saved_run() {
    let cpu = "processor : 0\nmodel name : Ryzen\ncore id : 0\n\nprocessor : 1\ncore id : 0";
    let data = inventory(
        cpu,
        "MemTotal: 33554432 kB",
        "PRETTY_NAME=\"Linux Mint 22.3\"",
        "00:01.0 VGA compatible controller: AMD Radeon",
        Some("NVIDIA GeForce RTX 5060 Ti, 8192 MiB, 620.73".into()),
    );
    assert_eq!((data.threads, data.cores), (2, 1));
    assert_eq!(spec_of(&data)["OS Name"], "Linux Mint 22.3");
    assert_eq!(spec_of(&data)["GPU Memory (MB)"], 8192.0);
    assert_eq!(data.ram_gb, 32.0);
    let amd = inventory("", "", "", "03:00.0 3D controller: AMD Radeon", None);
    assert_eq!(spec_of(&amd)["GPU Model"], "AMD Radeon");
}
