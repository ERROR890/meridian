# Retiring the code from other projects

This is the state on 2026-12-31. A part is retired only when its replacement does the same on real data. Until then the old part decides, and `CREDITS.md` keeps its credits.

## Who may write what

- A person or agent that has read an old part must not write its replacement. They may measure, test and describe behavior.
- A replacement is written from `docs/clean-room-spec.md`, `runner/CONTRACT.md` and observed inputs and outputs only.
- Whoever writes a replacement states what they have read. An agent thread that has worked on both sides counts as having read both.

## State

| Old part | From | Replacement | State |
|---|---|---|---|
| Crash check in `audit.rs` | activity-workbench | `clean_room/crash.rs` | Same result on all 21 saved native flights. It has no advice texts for the user yet. |
| Rest of `audit.rs`: cuts, readback, other console, notes, receipt | activity-workbench | `clean_room/receipt.rs`, `gates.rs`, `rt.rs`, `sync.rs`, `mesh.rs` | Runs beside the old part. Its single findings are not compared yet. |
| `preflight.rs` | activity-workbench | `clean_room/preflight.rs`, `topology.rs`, `capability.rs` | Different finding codes, and it knows only settings that start with `MERIDIAN_`. Not compared on real builds. |
| `family.rs` | activity-workbench | None | Needs a description of its behavior first. |
| `freecam.rs`: settings, limits, summaries | activity-workbench | None | Needs a description of its behavior first. |
| `runner/`: hook, camera, scene controls, offsets | QFV, VIctory, steenax, sandbar, ScriptHookVI, VIper, NativeDB | None with the same abilities | `meridian-next` flies only in builds that load its camera themselves. No build does that yet. |
| `assets/activity-kit` | actiVIty Kit 4 | None | Needs a decision about its successor. |

## How the 21 flights were measured

`meridian-audit --freecam <freecam.json> --run <result.json> --frames <frames.csv>` with `MERIDIAN_CLEAN_ROOM_SHADOW=1`, for each saved flight that has the runner's `result.json`: 18 complete, 2 that lost the graphics device, 1 that stopped without a `frames.csv`. For each one, validity and crash state agree. 16 older flights have no `result.json` and are not counted. The flights stay on the PC of the maintainer, because their logs hold personal paths.

This sample is small for failures. It has no out-of-memory, no shader abort, no watchdog stop and no Linux run.

## Order

1. Compare single findings of the audit, not only the verdict, and add failures of the missing kinds.
2. Compare the preflight on every installed build.
3. Describe `family.rs` and `freecam.rs` by behavior, and have them written anew by somebody who has not read them.
4. Turn the replacement on by default for one release, with the old part as the comparison.
5. Remove the old part and move its credits to a history file.

The runner and the kit follow the same steps after the decision about what replaces them.
