# Clean-room behavioral specification

This document specifies Meridian preflight checks and crash classification from operating-system and API behavior, Meridian's own receipt and capture contracts, and failure modes a run can observe. It is a future implementation contract. It does not describe, copy, or replace any current module by reading that module's tables.

## Firewall

The specification is written from:

- Windows and Linux process, file, and exception semantics
- GPU and graphics API capability queries
- Meridian's `runner/CONTRACT.md` capture contract
- Meridian's Gate Rubric v3 rules in `docs/INTEGRITY.md`
- Meridian's `KvReceipt` console-baseline contract
- Failure modes visible in logs, receipts, and `frames.csv`

It does not use hardcoded executable lists, environment-prefix tables, noise-token lists, scan-size constants, picture-lock tables, key-alias tables, family-specific override maps, or crash-branch sequences from existing preflight, flight, or audit sources.

## 1. Preflight contract

Preflight runs before a flight or kit run starts the title. It returns a structured report. A blocking finding refuses the start. A warning is recorded and does not by itself refuse the start. Missing evidence is a hold, never a pass.

### 1.1 Process tree and launcher handoff

The started program is not assumed to be the game.

1. Record the started process ID, image path, and parent process ID.
2. Enumerate only descendants of that start. On Windows, a job object is the membership source so a reused PID cannot join the tree.
3. The game is the unique descendant, or the started process itself, that has loaded the title image. Identity is the title module hash, PE timestamp, and image size, not the file name of the starter.
4. If the title is mapped by hand, the same identity is taken from a committed private image. Exactly one such image may exist in the tree.
5. A starter that never produces a title image is a launcher or handoff failure. The report names the starter, the last live child, and the starter exit code.
6. Two or more title images in the tree fail the flight.
7. Keys, capture, and `game_exit_code` belong to the game process. If no game process appears, `game_exit_code` is null.

A GUI program that only starts another program is allowed when the tree later contains exactly one title image. Preflight does not keep a list of launcher file names.

### 1.2 Environment snapshot

Take one environment snapshot of the process that will start the game, after Meridian has applied its own run settings and before the title starts.

Split every variable into one of three classes:

| Class | Meaning |
|---|---|
| Meridian-owned | Set by the active test profile, the selected console, the isolated cache folder, or the isolated data folder |
| Neutral | Unrelated to the title, the capture, or the benchmark profile |
| Foreign override | A title, capture, or profile variable that the test profile did not authorize |

Policy comes from the declared test profile, not from a guessed family name:

- The profile names the console (`series-s` or `series-x`), the frame-rate cap, and the allowed setting keys.
- Meridian writes only those keys, plus the isolated cache and data folders required by `runner/CONTRACT.md`.
- A foreign override that changes resolution, upscaler, frame generation, shader replacement, or capture is a blocking finding.
- An unknown variable is recorded. It blocks only when the profile marks that key as workload-affecting.
- Inherited benchmark or trainer variables that take over the camera or the title are removed before start, and the removal is logged.

The snapshot stores names and a hash of values. Secret values are not written to receipts.

### 1.3 Bounded I/O

Every filesystem, cache, mod, and image inspection has an explicit budget. Exceeding a budget is a hold with the budget name, not a silent skip.

| Budget | Applies to | On exhaustion |
|---|---|---|
| Wall-clock timeout | The whole preflight, and each probe | Hold: probe timed out |
| Directory entry cap | Game folder, build folder, cache folder | Hold: listing truncated |
| File count cap | Candidate modules and sidecar files | Hold: listing truncated |
| Per-file byte cap | Header and marker reads | Stop reading that file; record truncated |
| Total byte cap | All preflight reads together | Hold: I/O budget exhausted |
| Path depth cap | Recursive folder walks | Do not descend further; record truncated |

Rules:

- Reads are read-only. Preflight never writes into the user's save or the installed game folder.
- Symbolic links and junctions are not followed outside the folder being checked.
- A file that cannot be opened is recorded as unread, not as clean.
- Cache checks confirm the isolated cache folder exists and is writable. They do not delete files during preflight.

### 1.4 Image header inspection

Inspect only the headers needed to identify the image.

- Windows: PE `MZ` header, machine type, timestamp, and `SizeOfImage`.
- Linux: ELF magic, class, machine, and the interpreter or `DT_NEEDED` names required to see whether the title or a capture library is present.
- A truncated or unreadable header is a hold.
- Header inspection uses the per-file byte cap. It does not scan the whole file unless a later, separately budgeted marker probe is required by the test profile.

### 1.5 Driver and API capability probes

Record, do not infer:

- OS name and version
- GPU vendor, device name, and driver version
- Whether a D3D12 device can be created
- Whether a Vulkan instance can be created, and the instance and device extensions the run needs
- Whether an OpenXR runtime is present, for the optional VR path only
- PresentMon or MangoHud availability for the capture path in use

A missing required capture tool is a refusal before the game starts. A missing optional VR runtime is recorded and does not block a flat-screen run.

### 1.6 `KvReceipt` baseline tolerances

A `KvReceipt` is one log line of `key=value` fields. The fields used for the console baseline are:

- `profile`
- `internal`
- `output`
- `upscaler`
- `scale_override`
- `shader_math_lowered`
- `native_f16` or `native_16`

Console baselines:

| Console | Internal | Output |
|---|---|---|
| `series-s` | `1280x720` | `1920x1080` |
| `series-x` | `2560x1440` | `3840x2160` |

Tolerances:

- `internal` and `output` must match the declared console exactly. There is no pixel slack.
- `scale_override=true` means the receipt is not the console baseline, even if the sizes match.
- `native_16` / `native_f16` report card capability. They are not evidence that shader math was lowered.
- `shader_math_lowered=true` is a shortcut finding.
- A missing receipt is a hold. A receipt for the other console is a fail.
- Gate Rubric v3 G6 still requires the declared output, internal size, upscaler, and frame generation off.

## 2. Crash-classifier contract

The classifier names why a run ended. It does not decide Gate Rubric v3 scores by itself. A named crash makes the run failed or not judged, according to `runner/CONTRACT.md`.

### 2.1 Exit, exception, signal, and watchdog taxonomy

| Source | Examples | Class hint |
|---|---|---|
| Clean exit | code 0 after the route finished | no crash |
| Caller stop | runner exit 3, cancel file | harness stop, not a game crash |
| Refusal | runner exit 2 | harness or preflight refusal |
| Windows NTSTATUS | `0xC0000005` access violation | unclassified fatal, or content fault if a hook module is named |
| Windows NTSTATUS | `0xC0000409` stack buffer overrun | content or hook fault |
| GPU device codes | device removed, hung, or reset | device/driver loss |
| POSIX signal | `SIGSEGV`, `SIGABRT`, `SIGKILL` | unclassified fatal, or harness kill |
| Watchdog | no title script progress, no new `frames.csv` row, wall-clock limit | harness/IO fault or shader/pipeline failure, depending on telemetry |

`0xC0000005` leaves the flight `not_judged` when the runner contract says so. The classifier still records the code.

### 2.2 Log and telemetry ingestion

Inputs:

- game stdout and stderr
- runner `report.txt` and `result.json`
- PresentMon or MangoHud `frames.csv`
- optional GPU telemetry samples

Normalization:

1. Strip ANSI escapes.
2. Split into records. A record is one line, or one JSON progress object.
3. Mark advisor or hint records as non-fatal. A line that only warns that a condition can cause a later fault is not itself a crash. Neither is a line that only states a size or limit of the PC, or how a driver behaves.
4. Mark fatal records separately.
5. Scrub user names, home paths, and machine names before an excerpt is stored.

`frames.csv` checks, from the capture contract:

- The file must exist if any frame was shown.
- Required PresentMon columns must be present, finite, and from one process.
- Rows must be in time order.
- A truncated last row, a missing required column, or a sudden end while the process is still marked running is an anomaly.
- Frame times used for statistics come from `MsBetweenPresents` on the busiest swap chain inside the route interval.
- Generated frames stay separate from raw frames when the capture marks them.

### 2.3 Outcome-driven failure classes

Assign exactly one primary class. Extra evidence may be listed as secondary notes.

| Class | Outcome evidence |
|---|---|
| Resource exhaustion | allocation failure, commit limit, out-of-memory kill, or memory guard stop |
| Shader or pipeline failure | compile abort, pipeline creation failure, or a load that never leaves shader preparation before the load timeout |
| Device or driver loss | device removed, hung, or reset, or a driver timeout recovery |
| Content, hook, or mod fault | title image missing, duplicate title image, injected module fault, or a hook that prevented the world from starting |
| Harness or I/O fault | capture tool missing, output folder unusable, truncated receipt write, watchdog with no game fault |
| Unclassified | fatal end with no matching evidence |

A clean finish with a valid `frames.csv` is not a failure class.

### 2.4 Provenance metadata

Every classification stores:

- `match_source`: `exit_code`, `os_exception`, `signal`, `watchdog`, `log`, `frames_csv`, or `telemetry`
- `confidence`: `high` when two independent sources agree, `medium` when one fatal source is present, `low` when only a hint exists
- `excerpt`: a short PII-scrubbed record that justified the class
- `game_exit_code` and runner exit code, when known

Low confidence never upgrades a hold to a pass.

## 3. Verification plan

### 3.1 Fixture matrix

Each fixture is a folder with synthetic or anonymized inputs. No fixture contains a real user path.

| Fixture | Inputs | Expected class or preflight result |
|---|---|---|
| Clean exit | exit 0, complete `frames.csv`, matching `KvReceipt` | no crash; baseline held |
| Out of memory | OOM record or memory-guard stop | resource exhaustion |
| Device timeout recovery | device-removed or hung code, process end | device or driver loss |
| Shader compile abort | compile failure record, no route start | shader or pipeline failure |
| Truncated CSV | header plus a cut last row | harness or I/O fault |
| Missing CSV after presents | process ended, no `frames.csv` | harness or I/O fault |
| Advisor-only log | hint lines, clean exit, valid CSV | no crash |
| Launcher handoff | starter exits after a child loads the title | preflight accepts the tree |
| No title image | starter exits, no title image | content or hook fault |
| Foreign override | unauthorized profile variable | preflight block |
| Scale override receipt | matching sizes, `scale_override=true` | G6 fail or hold, not a baseline pass |
| Other-console receipt | Series S run, Series X receipt | fail |

Anonymized bundles keep timestamps, sizes, and exit codes. They replace account names and absolute paths.

### 3.2 Exit criteria for a future replacement

A new implementation may replace a legacy preflight or classifier module only when all of the following hold:

1. The new module was written from this specification, not from the legacy tables.
2. Every fixture in the matrix produces the expected class or preflight result.
3. Current native receipts and `frames.csv` schemas are unchanged.
4. Validity and crash results on the existing native fixture set do not change, except where a legacy alias was already removed on purpose.
5. `KvReceipt` baseline checks still require exact console sizes and still treat `native_16` as card capability.
6. Preflight stays read-only, bounded, and free of hardcoded launcher file-name lists.
7. Advisor lines still cannot create a crash class.
8. A reviewer who did not write the legacy modules can trace each rule in the new code to a section of this document.

Until those criteria are met, the current modules stay in place and `CREDITS.md` stays accurate.
