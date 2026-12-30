# Credits

Meridian is licensed under `GPL-3.0-only` (see `LICENSE`).

## Activity Workbench by DatUub

Parts of this program are adapted from [DatUub/activity-workbench](https://github.com/DatUub/activity-workbench), Copyright (C) 2026 DatUub, licensed under `GPL-3.0-or-later`.

They came into Meridian on 2026-12-21 (UTC) with the commits `1a96f65` and `14bd340`. The comparison below was made with the workbench's commit `9c7913a`, dated earlier on the same day, whose files name that license. Some parts have the same values in the same order; others follow the same steps in code of their own.

| File here | What is adapted | File in activity-workbench |
|---|---|---|
| `src-tauri/src/preflight.rs` | the lists of launcher names, known prefixes and noise words; the search of a program for its prefixes in two passes, with its limits and its Direct3D and SDL3 checks; the rules for mods, mod loaders and leftover files; the words and points that tell a game program from a helper | `crates/scene-runner/src/adapter.rs`, `crates/scene-runner/src/mod_scan.rs`, `crates/workbench-core/src/build_fetch.rs` |
| `src-tauri/src/freecam.rs` | the picture locks, the names that settings have in the builds, the steps of the frame rate cap | `crates/workbench-core/src/parity_preset.rs` |
| `src-tauri/src/audit.rs` | the order in which a crash is told from another, the names of settings, and checks that the workbench added to the gates: updates and copies without a source, draws skipped while a pipeline is made, the rate of unmet waits, the cold cache, lines that are harmless, and `manualReviewRequired` | `crates/workbench-core/src/fairbench_audit.rs` |
| `src-tauri/src/family.rs` | the list of the 16 build families | `crates/scene-runner/src/adapter.rs` |
| `src-tauri/src/clean_room/` | the check of updates and copies without a source | `crates/workbench-core/src/fairbench_audit.rs` |

The first gates of the audit, such as unmet waits, forced submissions and shaders that were not ready, come from the FairBench kit that ERROR890 wrote in LUNA Benchmark Studio. The workbench built on that kit too.

Meridian has changed these parts since 2026-12-21; the git history has each change with its date. Among them:

- a crash is returned as a record, and lines of an advisor are left out
- noise words are stored without the `_` at their end
- the audit reads receipts as keys and values and follows Gate Rubric v3
- the environment overrides for two families, and the receipt fields `virageDxgiFrames` and `virage_dxgi_frames`, were removed on 2026-12-29

## Meridian's own code

These parts are Meridian's own work, not activity-workbench material:

- the native Rust flight runner in `runner/`, since v0.4.0
- the native `egui` frontend
- `KvReceipt` parsing
- Gate Rubric v3
- the `vr-openxr-v1` prototype

`runner/CREDITS.md` records the separate credits for `meridian-runner`.

The fonts Inter and JetBrains Mono in the program are under the SIL Open Font License 1.1, see `OFL-Inter.txt` and `OFL-JetBrainsMono.txt`.
