//! The frames of a flight's routes, cut out of PresentMon's `frames.csv` with the clock of the runner's `camera.log`.
//! The app and the standalone `meridian-audit` share it.
use std::collections::BTreeMap;

pub(crate) const FRAME_COLUMN: &str = "MsBetweenPresents";

pub(crate) struct Frames<'a> {
    pub(crate) header: &'a str,
    pub(crate) rows: Vec<Frame<'a>>,
}

pub(crate) struct Frame<'a> {
    pub(crate) line: &'a str,
    pub(crate) chain: &'a str,
    pub(crate) program: &'a str,
    pub(crate) pid: &'a str,
    pub(crate) start: i64,
    pub(crate) ms: f64,
    /// Time in ms that the GPU worked on it. None when it was not measured.
    pub(crate) gpu_busy: Option<f64>,
}

/// Ticks per second, and the first and last tick of each zone's route by the zone's number, from the runner's camera.log:
/// `H <version> <ticks per second> ...`, `U <zone> ...` before each zone of a track, `P <phase> <tick>`. Phase 4 is the route.
pub(crate) fn windows(log: &str) -> (i64, BTreeMap<usize, (i64, i64)>) {
    let (mut ticks, mut zone, mut found) = (0, 1, BTreeMap::new());
    let mut open: Option<i64> = None;
    for line in log.lines() {
        let mut words = line.split_ascii_whitespace();
        match words.next() {
            Some("H") => ticks = words.nth(1).and_then(|word| word.parse().ok()).unwrap_or(0),
            Some("U") => zone = words.next().and_then(|word| word.parse().ok()).unwrap_or(zone),
            Some("P") => {
                let (phase, Some(at)) = (words.next(), words.next().and_then(|word| word.parse().ok())) else { continue };
                if let Some(from) = open.take() { found.insert(zone, (from, at)); }
                if phase == Some("4") { open = Some(at); }
            }
            _ => {}
        }
    }
    if ticks <= 0 { found.clear(); }
    (ticks, found)
}

pub(crate) fn parse_frames(text: &str) -> Option<Frames<'_>> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    let header = lines.next()?;
    let names: Vec<&str> = header.split(',').map(str::trim).collect();
    let column = |name: &str| names.iter().position(|known| *known == name);
    let (start, ms, chain) = (column("CPUStartQPC")?, column(FRAME_COLUMN)?, column("SwapChainAddress")?);
    let (program, pid) = (column("Application")?, column("ProcessID")?);
    let gpu = column("MsGPUBusy");
    let rows = lines.filter_map(|line| {
        let cells: Vec<&str> = line.split(',').map(str::trim).collect();
        if cells.len() != names.len() { return None; }
        let ms = cells[ms].parse::<f64>().ok().filter(|ms| ms.is_finite() && *ms > 0.0)?;
        let gpu_busy = gpu.and_then(|at| cells[at].parse::<f64>().ok()).filter(|ms| ms.is_finite() && *ms >= 0.0);
        Some(Frame { line, chain: cells[chain], program: cells[program], pid: cells[pid], start: cells[start].parse().ok()?, ms, gpu_busy })
    }).collect();
    Some(Frames { header, rows })
}

/// The frames that began within the route, of the swap chain with the most of them: the runner's own rule.
pub(crate) fn frames_in<'a, 'b>(frames: &'b Frames<'a>, (from, to): (i64, i64)) -> Vec<&'b Frame<'a>> {
    let inside: Vec<&Frame> = frames.rows.iter().filter(|frame| (from..=to).contains(&frame.start)).collect();
    let mut chains: BTreeMap<&str, usize> = BTreeMap::new();
    for frame in &inside { *chains.entry(frame.chain).or_default() += 1; }
    let Some((most, _)) = chains.into_iter().max_by_key(|(_, count)| *count) else { return Vec::new() };
    inside.into_iter().filter(|frame| frame.chain == most).collect()
}
