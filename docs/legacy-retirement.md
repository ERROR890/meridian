# Retiring the code from other projects

This is the state on 2026-12-31. A part is retired only when its replacement does the same on real data. Until then the old part decides, and `CREDITS.md` keeps its credits.

## Who may write what

- A person or agent that has read an old part must not write its replacement. They may measure, test and describe behavior.
- A replacement is written from `docs/clean-room-spec.md`, `runner/CONTRACT.md` and observed inputs and outputs only.
- The description names inputs, outputs, states, limits and failures. It holds no code and no patterns of the old part, and it does not say how the old part reaches a result. What is known only from the old source is left out.
- The writer works in a new folder without this repository, its history or its releases. The person who knows the old part runs the acceptance tests and reports results, not reasons from the old source.
- Whoever writes a replacement states what they have read. An agent thread that has worked on both sides counts as having read both.

## State

| Old part | From | Replacement | State |
|---|---|---|---|
| Crash check in `audit.rs` | activity-workbench | `clean_room/crash.rs` | Tells crash from no crash like the old part on all 18 saved native flights. Made-up failures show gaps, listed below. It has no advice texts for the user yet. |
| Rest of `audit.rs`: readback, other console, skipped draws, receipt line | activity-workbench | `clean_room/receipt.rs`, only for the receipt line | Compared. Most of it is missing, see below. |
| `preflight.rs` | activity-workbench | `clean_room/preflight.rs`, `topology.rs`, `capability.rs` | Different finding codes, and it knows only settings that start with `MERIDIAN_`. Not compared on real builds. |
| `family.rs` | activity-workbench | None | Needs a description of its behavior first. |
| `freecam.rs`: settings, limits, summaries | activity-workbench | None | Needs a description of its behavior first. |
| `runner/`: hook, camera, scene controls, offsets | QFV, VIctory, steenax, sandbar, ScriptHookVI, VIper, NativeDB | None with the same abilities | `meridian-next` flies only in builds that load its camera themselves. No build does that yet. Decided: a new runner from a description of behavior, with scripted flights. The current one stays until the new one does the same in tests and in the game. |
| `assets/activity-kit` | actiVIty Kit 4 | None | Needs a decision about its successor. |

## How it was measured

Today's old audit and the clean-room audit ran on the same saved logs, without the app. The PC has 32 different flights. Copies of the same flight count once; an earlier version of this page counted three copies and said 21.

| Flights | Validity | Crash or no crash |
|---|---|---|
| 18 with the runner's `result.json` (15 complete, 2 device losses, 1 without frames) | 18 of 18 agree | 18 of 18 agree |
| 14 from the time before that runner (4 complete, 10 device losses) | 10 of 14 agree | 10 of 14 agree |

The 4 that differ are complete flights with the old `frames.csv`, which has no `ProcessID` and `SwapChainAddress`. Section 2.2 of the specification requires both, and Meridian no longer writes such files. **These 4 mismatches are known and deferred.** They do not hold up the retirement: Meridian keeps opening such flights as legacy results, and the clean-room audit does not have to accept the old format.

The saved `gate_receipt.json` files cannot be used for this: older versions of Meridian wrote `HOLD` or `REJECT` there, and the audit of today no longer gives such a verdict. For the same reason the shadow report of `meridian-audit` can say `valid_agree=false` for a saved flight. It compares with the saved word.

The flights stay on the PC of the maintainer, because their logs hold personal paths.

## What the clean-room audit lacks

Found by its output only:

- **Readback:** the settings that a build says it used. 10 of the 32 flights have them.
- **Other console:** a note when the log names the other console than the one that was asked for. 3 flights have it.
- **Skipped draws:** how many draws and dispatches the build left out, for the warm-up and the measured flight. 1 flight has it.
- **Receipt line in parts:** a build that reports only its upscaler or profile gives no receipt at all. The old part keeps what is there.

`gates.rs`, `rt.rs`, `sync.rs` and `mesh.rs` are used by no program, only by tests. The old audit has no such verdicts any more, so they replace nothing. They stay as test scaffolding for now.

## Failures that need a rule

Made-up logs and exit codes with a sound `frames.csv`. "Wanted" follows from section 2.3 of the specification and from the public meaning of the code.

| Case | Clean-room class now | Wanted |
|---|---|---|
| Exit code `0x887A0005`, `0x887A0006` or `0x887A0007`, nothing in the log | unclassified | device or driver loss |
| `VK_ERROR_DEVICE_LOST` in an error line | unclassified | device or driver loss |
| `VK_ERROR_OUT_OF_HOST_MEMORY`, `VK_ERROR_OUT_OF_DEVICE_MEMORY` | unclassified | resource exhaustion |
| Exit code `0xC0000017` or `0xC000012D` | unclassified | resource exhaustion |
| `memory allocation of N bytes failed` with exit code `0xC0000409` | content, hook or mod | resource exhaustion |
| Exit code `0xC0000409` alone | content, hook or mod | unclassified: every program that aborts ends like this |
| A device loss by exit code, and no `frames.csv` | harness or I/O | device or driver loss, with the missing file as a note |

The first two are regressions: the old part names a device loss there. In the Vulkan and exit code memory cases the old part only gives the exit code. Failed shader compiles and failed pipelines are already classified, and the old part does not name them.

Still without any real sample: out of memory, shader abort, a stop by the watchdog, Linux.

## Order

1. Close the gaps above, written by somebody who has not read the old part. Each row becomes a test.
2. Compare the preflight on every installed build.
3. Describe `family.rs` and `freecam.rs` by behavior, and have them written anew by somebody who has not read them.
4. Turn the replacement on by default for one release, with the old part as the comparison.
5. Remove the old part and move its credits to a history file.

The runner follows the same steps with its own description. The kit does too, after the decision about what replaces it.
