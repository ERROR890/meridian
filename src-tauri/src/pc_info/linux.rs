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
