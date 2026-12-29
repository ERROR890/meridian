# Sources

One entry for every offset, number and method that `meridian-runner` takes from outside, and for every number that is our own choice. No entry, no use.

**Who checked and when.** Every entry was checked at its source on 2026-12-24 by the clean-room writer session (an AI agent, called "the checker" here) that also wrote the `m3a-probe`. "Checked" means that the checker opened the named file or page and compared the value. What could not be checked stands in the section "Not confirmed".

The checker opened no VIrage source, fork, binary, log, route or result. The zone 1 points of the probe come from a VIrage route and are not in this project.

## 1. Where things come from

| Short name | What | Revision | License |
|---|---|---|---|
| QFV | source archive `qfv-172922-src` | commit `96d0e037a433d85b3715600f9ba7b1d8e25288a8`, 2026-12-21 | GPL-3.0-or-later |
| NativeDB | `github.com/nanoeray/ScriptHookVI`, `sdk/natives.h`, for title build 1.0.2.1 with PE timestamp 1794606036. A copy: the original `modpapi/scripthook-vi` answers 404 | commit `83607c3fc39dca4318252b1928e06cd8a16023e9`, 2026-12-15 | CC BY 4.0 |
| ScriptHookVI | `github.com/nanoeray/ScriptHookVI`, `src/scan.h`, `trainer/trainer.cpp`, `trainer/extra.h` | commit `83607c3fc39dca4318252b1928e06cd8a16023e9`, 2026-12-15 | MIT |
| PresentMon | `README.md` and `README-ConsoleApplication.md` of `github.com/GameTechDev/PresentMon`, tag `v2.6.1`, and test runs of `tools\PresentMon.exe` without a game | 2.6.1 | MIT |
| VIper | `github.com/viper-community/viper`, `crates/viper-layout/src/game.rs` and `crates/viper/src/world.rs`, read in the copy that BZRK's bench kit carries | version 0.1.6; the copy names no commit | LGPL-2.1-or-later |
| Probe | our own test program from before the runner, not published: its code, its `runs\` and its pictures and `drive.log` files in `auto\` (not the scripts there) | 2026-12-24 | our own, GPL-3.0-only |
| Brief, Contract | the owner's task (not published) and `CONTRACT.md` in this folder | 2026-12-24 | the owner's documents |
| Microsoft | pages on `learn.microsoft.com`, with the date that the page itself shows | see section 7 | Microsoft documentation |

In the tables below, `title.rs`, `after_scripts.rs` and so on after "QFV" are QFV's files: `crates/victory-gpu/src/bench/title.rs`, `crates/victory-loader/src/after_scripts.rs`, `crates/victory-gpu/src/bench.rs`, `crates/victory-gpu/src/bench/fly.rs`, `crates/victory-gpu/src/bench/route.rs`, `crates/victory-hle/src/modules/gameinput.rs`.

## 2. The title's image: `src\title.rs`

| Ours | Value | Source |
|---|---|---|
| `EXE_BLAKE3`, `PE_TIMESTAMP` | `b99f876b...`, 1794606036 | the probe's brief; QFV `after_scripts.rs` lines 19 to 24 has the first 16 digits; the head of NativeDB's file has the timestamp |
| `EXE_NAME`, `IMAGE_SIZE` | `game_scarlett_master.exe`, `0xb06d000` | measured from outside in a running XEL 0.1.0 (build 7887e88), which maps the title into private memory: the first page is a block of its own, and the first 0x400 bytes are those of the file. XEL's own stderr has the same size |
| `RUN_SCRIPT`, `ENTRIES` | `0x3de1f10`; `0x654fda8`, `0x654fe68`, `0x65604b8`, `0x6560578` | QFV `after_scripts.rs` lines 23 and 24 |
| `PLAYER_OBJECT` | `0xab56e38`, not 0 once a player exists | QFV `title.rs` lines 25 and 294 to 297 |
| `HOUR`, `MINUTE` | `0xab5cdd0`, `0xab5cdd4`, the low byte of each | QFV `title.rs` lines 26, 27 and its `clock` |
| `SCRIPTS_RUN` | `0xab7f998`, 1 while the title runs scripts | QFV `title.rs` line 29 |
| `WEATHERS`, `WEATHER_SIZE`, `WEATHER_PAIRS`, `MAX_WEATHERS` | count `0xab45e80`, pointer `0xab45eb8`, `0x38` bytes each; count `0xab45ed4`, pointer `0xab45ed8`, 8 bytes each; 1024 | QFV `title.rs` lines 30 to 34 and 255 to 292 |
| `WEATHER_NAMES` | 15 names of an earlier title, and nine more whose hashes stand in this title's own table | QFV `title.rs` lines 136 to 152; the nine: hashed and compared with the table that `camera.log` of a real flight has, 2026-12-29 |
| `ENGINE_MS`, `ENGINE_FRAME` | `0xabbef40`, and 4 bytes behind it | QFV `bench.rs` lines 16 to 20, 192 to 200, 260 to 268 |
| `NEW_CAMERA`, `LOCK`, `LOCK_TAKE`, `LOCK_GIVE` | `0x5a733a0`, `0xaad44e0`, `0x4b40`, `0x4d9dab0` | QFV `title.rs` lines 92 to 95 |
| `NUMBER_WITHIN`, `hash` | `0x180`; `hash("a")` is `0xca2e9442` | QFV `title.rs` lines 132 and 155 to 165 |
| Image module names | the first 16 digits of the hash stand in them | our own reports of both builds in the probe's `runs\` |

## 3. The title's functions

NativeDB has names, numbers and types, but **no image offsets**. The offsets rest on QFV alone. Before use, the starter and the DLL check that each number stands at its offset in the running game. For all 24 this passed in every run of the probe, on both builds.

### Called by the DLL (22 fixed-offset + 15 uniquely scanned when requested)

| Ours | Offset | Number | Cells | QFV `title.rs` | NativeDB line and name |
|---|---|---|---|---|---|
| `SET_CAM_PARAMS` | `0x3CD6730` | `0x47C2B2F55B844000` | 12 | 83 `CAMERA_PUT` | 625, same name |
| `SET_CAM_ACTIVE` | `0x3CD64A0` | `0x9EC7FF3778D6A435` | 2 | 84 `CAMERA_ON` | 609, same name |
| `RENDER_SCRIPT_CAMS` | `0x3CD5EE0` | `0x1B6BD1B0CCD7EE98` | 6 | 86 `CAMERAS_SHOWN` | 607, same name |
| `DESTROY_CAM` | `0x3CD00E0` | `0x2802AEBAB1981F49` | 2 | 85 `CAMERA_DROP` | 525, same name |
| `SET_FOCUS` | `0x446A220` | `0x99BABF1DDA091077` | 4 | 87 `FOCUS_PUT` | 6065 `SET_FOCUS_POS_AND_VEL` |
| `CLEAR_FOCUS` | `0x445C750` | `0x1B6C104179335083` | 0 | 88 `FOCUS_FREE` | 5993, same name |
| `FINAL_COORD` | `0x3CD2F10` | `0x13D4BE90ACAD1FDA` | 0 | 63 `SEEN_FROM` | 539 `GET_FINAL_RENDERED_CAM_COORD` |
| `FINAL_ROT` | `0x3CD3090` | `0x7A22D9359FD97A42` | 1 | 64 `SEEN_TOWARDS` | 543 `GET_FINAL_RENDERED_CAM_ROT` |
| `FINAL_FOV` | `0x3CD2FD0` | `0xE1AF7095FB508868` | 0 | 65 `SEEN_WIDE` | 541 `GET_FINAL_RENDERED_CAM_FOV` |
| `PLAYER_PED_ID` | `0x4504480` | `0x6471F11FF69D8A77` | 0 | 55 `PLAYER` | 4903, same name |
| `ENTITY_COORDS` | `0x3C09D00` | `0x6C660BB25792A0F9` | 3 | 56 `ENTITY_PLACE` | 991 `GET_ENTITY_COORDS` |
| `SET_CLOCK` | `0x3CD69A0` | `0x04D21127C5AD3A60` | 4 | 58 `CLOCK_SET` | 820 `SET_CLOCK_TIME` |
| `SET_WEATHER` | `0x3E920D0` | `0x01F6A4A5A6E8B0E5` | 7 | 59 `WEATHER_SET` | 2541 `SET_WEATHER_TYPE` |
| `NEXT_WEATHER` | `0x3E86810` | `0x09D5557CAEFDE2C9` | 0 | 60 `WEATHER_NEXT` | 2485 `GET_NEXT_WEATHER_TYPE_HASH_NAME` |
| `PREV_WEATHER` | `0x3E86EC0` | `0x4358CD16B414BD51` | 0 | 61 `WEATHER_BEFORE` | 2487 `GET_PREV_WEATHER_TYPE_HASH_NAME` |
| `ENTITY_HEADING` | `0x3C09ED0` | `0x91D0AAF83DCF226A` | 2 | 57 | 995 `GET_ENTITY_HEADING` |
| `TASKS_CLEAR` | `0x44BD5C0` | `0x834CDF67555CB075` | 4 | 69 | 6169 `CLEAR_PED_TASKS_IMMEDIATELY` |
| `TELEPORT_START` | `0x4509330` | `0xA12259A42077DD3A` | 10 | 70 | 4945 `START_PLAYER_TELEPORT` |
| `TELEPORT_ON` | `0x4503460` | `0x787C014AF7A11514` | 0 | 71 | 4895 `IS_PLAYER_TELEPORT_ACTIVE` |
| `TELEPORT_STOP` | `0x45093D0` | `0xB99FE417F7A7479E` | 0 | 72 | 4947 `STOP_PLAYER_TELEPORT` |
| `ENTITY_GROUND_LOADED` | `0x3C0CE60` | `0xAD4630A3414E9FF6` | 2 | 73 | 1043 `HAS_COLLISION_LOADED_AROUND_ENTITY` |
| `ENTITY_INVINCIBLE` | `0x3C14370` | `0x3BD903475A3C78C9` | 3 | 76 | 1163 `SET_ENTITY_INVINCIBLE` |

The probe called the first eleven in real flights on both builds. The first fifteen were called in the four flights of step 1 (`runs\`, 2026-12-24), two on each build. The seven teleport/invincible commands were checked at their offsets in all of those runs and come from QFV `title.rs` (lines 325 to 360 and 785 to 885).

### Scanned on demand by 64-bit hash (`src\scan.rs`, `src\title.rs`)

Only scanned when a track zone asks for `no_wanted`, a numeric `traffic` factor, `probe_ground`, `map_ground`, `explosions` or `actors`. The scanner (`src\scan.rs`) follows ScriptHookVI's `src/scan.h` (`ShviScanNatives`, MIT) and accepts a command only if its 64-bit NativeDB hash matches a single unique handler in the title's executable sections.

| Ours | Number | Cells | NativeDB line and name | ScriptHookVI usage |
|---|---|---|---|---|
| `CLEAR_WANTED` | `0x6D738559B1B46693` | 2 | 4851 `CLEAR_PLAYER_WANTED_LEVEL` (`verified-medium`) | `trainer/extra.h` line 421 |
| `GET_MAX_WANTED` | `0x1D4867B52FB3052E` | 0 | 4859 `GET_MAX_WANTED_LEVEL` (`corroborated`) | `trainer/trainer.cpp` line 1247 |
| `SET_MAX_WANTED` | `0x11DC91E6D75B42D3` | 1 | 4927 `SET_MAX_WANTED_LEVEL` (`verified-high`) | `trainer/extra.h` line 442, `trainer.cpp` line 1248 |
| `POLICE_IGNORE` | `0x3CDC5451252F7504` | 3 | 4939 `SET_POLICE_IGNORE_PLAYER` (`inferred-high`) | `trainer/extra.h` lines 443 and 646 |
| `DISABLE_WANTED` | `0xC6E004E4798B2EC7` | 3 | 5793 `_SET_DISABLE_PLAYER_WANTED_LEVEL` (`guide`) | `trainer/extra.h` line 421, `trainer.cpp` line 1248 |
| `VEH_DENSITY` | `0x03D84ECC9F9C8B14` | 1 | 7281 `SET_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME` (`corroborated`) | `trainer/extra.h` line 417 |
| `RAND_VEH_DENSITY` | `0x6F1E15F3E06E2BBB` | 1 | 7237 `SET_RANDOM_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME` (`corroborated`) | `trainer/extra.h` line 417 |
| `PARKED_VEH_DENSITY` | `0xC729E2B501205689` | 1 | 7231 `SET_PARKED_VEHICLE_DENSITY_MULTIPLIER_THIS_FRAME` (`corroborated`) | `trainer/extra.h` line 417 |
| `PED_DENSITY` | `0x20E10293D13ADD21` | 1 | 3762 `SET_PED_DENSITY_MULTIPLIER_THIS_FRAME` (`inferred-medium`) | `trainer/extra.h` line 418 |
| `SCENARIO_PED_DENSITY` | `0x5E3FC76785AA9EBC` | 1 | 3844 `SET_SCENARIO_PED_DENSITY_MULTIPLIER_THIS_FRAME` (`corroborated`) | `trainer/extra.h` line 418 |
| `REQUEST_COLLISION` | `0x9D5FCC36F5C8DF0E` | 2 | 6053 `REQUEST_COLLISION_AT_COORD` (`corroborated`) | `trainer/extra.h` line 134 |
| `GROUND_Z` | `0x9CE61954D5D63565` | 4 | 2475 `GET_GROUND_Z_AND_NORMAL_FOR_3D_COORD` (`corroborated`) | `trainer/extra.h` lines 74 to 79 |
| `WATER_HEIGHT` | `0x5D9D3FC0230C96F5` | 3 | 7965 `GET_WATER_HEIGHT_NO_WAVES` (`corroborated`) | `trainer/extra.h` line 152 |

| `ON_ROAD` | `0x03AC94F6EDA40B54` | 4 | 3257 `IS_POINT_ON_ROAD` (`corroborated`) | none: ScriptHookVI never calls it |

The last four were checked at the source on 2026-12-26. They serve only scouting (section 11). `ON_ROAD` takes a place and an entity, here none, answers yes or no, and is handed no memory to write to. `GET_CLOSEST_VEHICLE_NODE_WITH_HEADING` (line 3229) would give a road's place and direction, but NativeDB does not say what its two untyped cells are, and nobody shows a call. It is not used.

`explosions` has one more command, and its source is VIper, not NativeDB:

| Ours | Number | Cells | VIper |
|---|---|---|---|
| `ADD_EXPLOSION` | `0xC5985661AC45DA60` | 8 | `crates/viper-layout/src/game.rs` line 2517: the name, the number and what the cells are. `crates/viper/src/world.rs` lines 219 to 234: the call, and that a kind is 0 to 255 |

Its cells are the place (2), the kind (an entry of the title's table of explosions), one cell that VIper does not name and leaves 0, the damage as a factor, heard, unseen, and the shake of the camera. We hand it the damage 1.0, heard, seen and no shake: a shake would move the picture away from the route. Only VIper's number is used, through our scanner; VIper's own offset for it (`0x03C048A0`) is not, and nothing of VIper's code is in the runner. VIper shows the first 16 bytes there, and they have the form that the scanner looks for. This is not the `EXPLODE` of the next table: that one has another number and 7 cells, and no source at hand says what they are.

`actors` has 14 more commands, found by the same scan. The names are NativeDB's; where VIper has the command too, its line is given:

| Ours | Number | Cells | Name | VIper `game.rs` |
|---|---|---|---|---|
| `CALM` | `0x9268240B607556B2` | 3 | `SET_BLOCKING_OF_NON_TEMPORARY_EVENTS` | none |
| `SET_GROUP` | `0x7D62226D37F58B53` | 3 | `SET_PED_RELATIONSHIP_GROUP_HASH` | line 2777 |
| `SET_RELATION` | `0xC8A5C85240DA1476` | 3 | `SET_RELATIONSHIP_BETWEEN_GROUPS` | line 2783 |
| `ACCURACY` | `0xE2B62149851047A3` | 3 | `SET_PED_ACCURACY` | line 2330 |
| `WANDER` | `0xD8B095E444631F88` | 4 | `TASK_WANDER_STANDARD` | none |
| `FIGHT` | `0x5D642A687E7D4A9E` | 10 | `TASK_COMBAT_HATED_TARGETS` | line 2827 |
| `USE_SPOT` | `0xC094893CA71D1F0D` | 10 | `TASK_USE_NEAREST_SCENARIO_TO_COORD_WARP` | none |
| `AT_SPOT` | `0x7F07AEBCA854B5CF` | 3 | `IS_PED_USING_ANY_SCENARIO` | none |
| `DRIVE` | `0x62CC82FFB7FEBD6A` | 7 | `TASK_VEHICLE_DRIVE_WANDER` | line 2839 |
| `ENGINE_ON` | `0x3465D18749B305EB` | 5 | `SET_VEHICLE_ENGINE_ON` | line 2345 |
| `SET_VELOCITY` | `0x91692E90E3664484` | 4 | `SET_ENTITY_VELOCITY` | none |
| `SET_PLACE` | `0x53E25C7ADC65CCAE` | 8 | `SET_ENTITY_COORDS_NO_OFFSET` | none |
| `SET_ROTATION` | `0x0121BBE16337CEB2` | 6 | `SET_ENTITY_ROTATION` | none |
| `EXPLODE` | `0x13A896288A231261` | 6 | `EXPLODE_VEHICLE` | none |

NativeDB has no command that makes a person or a vehicle in one call and frame. The title does it with functions of its own, and VIper says where they are and what they are handed. The runner writes the steps itself (`src\dll\actors.rs`); nothing of VIper's code is in it. The offsets hold for the one executable that `EXE_BLAKE3` names, and the starter checks that before anything is called:

| Ours | Offset | VIper `game.rs`: line and name |
|---|---|---|
| `FIND_MODEL` | `0xbf810` | 428 `GET_ARCHETYPE_FROM_HASH` |
| `MODEL_LOADED` | `0x4f16110` | 444 `HAS_MODEL_LOADED` |
| `MODEL_REQUEST` | `0x7a0f90` | 453 `MODEL_REQUEST` |
| `MODEL_RELEASE` | `0x52d56f0` | 465 `MODEL_REQUEST_RELEASE` |
| `PERSON_PARAMS` | `0x9ac2e0` | 602 `PED_PARAMS_INIT` |
| `PERSON_NEW` | `0x3b6a750` | 606 `CREATE_PED_FROM_PARAMS` |
| `PERSON_DONE` | `0x128ac60` | 610 `PED_POST_CREATE` |
| `REF_RELEASE` | `0x50cb0e0` | 614 `STREAMING_REF_RELEASE` |
| `OUTFIT_PICK` | `0x75f0e0` | 759 `PED_DEFAULT_OUTFIT_REQUEST` |
| `OUTFIT_LOADED` | `0x32ac60` | 763 `PED_OUTFIT_REQUEST_LOADED` |
| `VEHICLE_PARAMS` | `0x5285ab0` | 802 `VEH_PARAMS_CTOR` |
| `VEHICLE_NEW` | `0x2363cb0` | 807 `CREATE_VEHICLE_FROM_PARAMS` |
| `REGISTER` | `0xa7e7e0` | 812 `WORLD_REGISTER_NEW_ENTITY` |
| `WORLD_ADD` | `0x509c0b0` | 821 `WORLD_ADD` |
| `WAKE` | `0x15a7a10` | 830 `PHYS_WAKE` |
| `SEAT` | `0x4c03280` | 1316 `PED_INTO_VEHICLE` |
| `PERSON_DELETE` | `0x124d700` | 1098 `PED_DELETE` |
| `VEHICLE_DELETE` | `0x9ea7e0` | 1095 `VEHICLE_DELETE` |
| `TO_HANDLE` | `0x2a6520` | 1447 `ENTITY_TO_SCRIPT_HANDLE` |
| `FROM_HANDLE` | `0x350170` | 339 `SCRIPT_HANDLE_TO_ENTITY` |
| `INVENTORY` | `0x50ab0d0` | 1504 `INVENTORY_GET` |
| `ADD_WEAPON` | `0x2ee4c60` | 1508 `INV_ADD_WEAPON` |
| `FIND_ITEM` | `0x1aeeb20` | 1586 `INV_FIND_ITEM_BY_DEF` |
| `WEAPONS_ON` | `0x4aa44c0` | 1606 `PED_SET_WEAPONS_ENABLED` |
| `EQUIP` | `0x4aa3160` | 1589 `EQUIP_INVENTORY_WEAPON` |
| `REQUEST_DEFAULTS` | `0xaaeb6ec` | 458 `MODEL_REQUEST_DEFAULTS` |
| `VEHICLE_COUNTER` | `0xa21b750` | 840 `VEHICLE_COUNTER` |
| `WORLD` | `0x99aad30` | 816 `WORLD_ENTITY_MANAGER` |
| `DEFAULT_LOCATION` | `0xab45df0` | 618 `SCRIPT_OWNER_DEFAULT` |
| `PHYSICS` | `0xab440c8` | 835 `PHYSICS_WORLD` |

| What | How | Source |
|---|---|---|
| A model | looked up by its 64-bit hash, asked for, and used only once `MODEL_LOADED` says so. The kind (person or vehicle) is read from the model itself, so that a wrong hash fails the zone and not the game | VIper `game.rs` lines 428 to 465, `viper-rt\src\engine.rs` |
| A person | parameters, place, an outfit of the model, and then the title's own steps | the same files, lines 602 to 764 |
| The outfit | chosen by the title, asked for with `MODEL_REQUEST` up to 8 s ahead (the byte 10 of the outfit and the seventh argument are 1, the rest as for a model), and used only once `OUTFIT_LOADED` says so. VIper lets the title load it at once instead (line 768). From where the runner calls, in the middle of a frame, that stopped the title in its own check at `0x9d9c1f`: seen in the real game on 2026-12-29 | how the title asks: its own code at `0x5bafa20`; the rest: our own |
| A vehicle | parameters, the vehicle, its registration, and the world once its physics is there. The 2 KiB of parameters stay for good: the title reads them later, and does not say until when | the same files, lines 802 to 840 |
| The place | the title's own ground below 2 m above the given height, if it is within 5 m of that height; else the given height, after 3 s of waiting | our own |
| The gangs | the groups `0x0072A73D` and `0x2B2C5C38`, which the title has for two gangs of its own, are made to hate each other for the zone and are neutral again after it | the hashes: the gameplay part of the mod menu of BZRK's bench kit, `gameplay\src\lib.rs`; the rest: our own |
| Their weapon | the rifle `0x298d4e30`, accuracy 5 %, and the order to fight again every 5 s | the hash: the same file; the rest: our own, so that a fight lasts |
| A crash | each frame the speed that leads to the end in the time that is left, then `EXPLODE`. The title holds what is far from the player still, whatever speed it is given (the aeroplane of `kit-plane-crash`, 400 m away, moved 2 m in 6 s in the real game on 2026-12-29). So one that is more than 3 m from where it should be is put on its line with `SET_PLACE` from then on | our own |

### Only checked, never called (2)

| Ours | Offset | Number | Cells | QFV `title.rs` | NativeDB line and name |
|---|---|---|---|---|---|
| `RAIN` | `0x3E87050` | `0x3ECFDDB46CE4A0B3` | 0 | 62 | 2491 `GET_RAIN_LEVEL` |
| `EXPLODE` | `0x3C04930` | `0x6256DACF8290A709` | 7 | 82 | 1595 `ADD_EXPLOSION` |

## 4. Time of day and weather: `src\dll\flyer.rs`, `src\dll\calls.rs`

| What | How | Source |
|---|---|---|
| Set the time | `SET_CLOCK_TIME` with hour, minute, 0, 0 | QFV `title.rs`, `set_clock` |
| Set the weather | `SET_WEATHER_TYPE` with the hash, 1, 1, 0, 0.0, 0, 1. QFV's note: "At once, and kept." | QFV `title.rs`, `set_weather` |
| Find the weather | The route's name is hashed, the title's pairs are applied one after the other, and the result has to be in the title's table of weathers | QFV `title.rs`, `weather_meant` |
| Hold both | Read them again and again, and set only what is not as it should be. QFV looks every 500 ms, we look four times a second | QFV `title.rs`, `hold` (lines 1430 to 1545) |
| Give both back | Camera and focus first. Then the clock is set to the hour and minute found before the flight, and the weather to the one that the title was going to | our own: QFV never gives them back |
| Read the tables | through `ReadProcessMemory` on our own process, so that a wrong pointer is no crash | our own |

**Seen in the game.** In all four flights of step 1 the title knew `CLEAR` (its own hash for it is 0xcf3a0f21), held it and the time at every check during the route, and went back to the earlier time and weather after it.

**Limits.** The title's clock is not stopped; it runs on for less than a second and is set back. The known call keeps a weather, and no call with a known offset lets it go again: NativeDB has `CLEAR_WEATHER_TYPE_PERSIST`, but nobody gives its offset, so it is not used. After the flight the title therefore stays in the earlier weather until it ends, which the runner asks for about 5 s later. If the title was changing from one weather to another, only the one it was going to is given back.

## 5. The end of loading and the start screens

| Ours | Value | Source |
|---|---|---|
| `NEAR_M`, `CUT_M`, `CUT_TURN_DEG`, `BLIND_S`, `READY_S` in `ready.rs` | 10 m, 3 m, 45 degrees, 0.5 s, 20 s | taken over from the probe, `SOURCES.md` section 4 there. Proven in 3 of 3 flights on each build |
| The test numbers in `ready.rs` | places and times of recorded runs | the probe's `runs\` and `auto\` |
| First press after 25 s, then every 12 s | `TIMES` in `run.rs` | the brief and the contract: this did it on both builds in the M3a runs |
| No press once there is a player | `start_screens.rs` | our own, stricter than the contract. In the probe's later reports the player came 1.2 to 1.3 s before the first running script |
| Enter is held for 200 ms | `HOLD` | QFV `gameinput.rs`: it asks `GetAsyncKeyState` for the keys, only while its own window is in front (lines 1577 and 1679); its scripted keys are held 200 ms if nothing else is said (line 1799). Enter is the pad's A there (line 142) |
| 900 s for the world, 180 s for the end of loading | `TIMES` | the probe. With an empty cache larp-rtx needed 771 s |

## 6. The camera and the frames

| Ours | Source |
|---|---|
| The hook, the order of calls, the cells, the cut flag, headings | the same as in the probe: QFV `after_scripts.rs` lines 1 to 11, 31 to 33, 63 to 132; `title.rs` lines 168 to 253 and 380 to 453; `fly.rs` lines 34 to 48; `route.rs` lines 162, 182, 183 |
| Closing with `WM_SYSCOMMAND`, `SC_CLOSE`; the crash text that QFV prints | QFV `lifecycle.rs` lines 224 to 229; `crash.rs` lines 396, 408, 501 to 529 |
| `MAX_POS_M` 0.10, `MAX_ANGLE_DEG` 2, `MAX_LAG` 3, every frame counts | the brief |
| 10 s of steady frames (`STEADY_MAX_FRAME_S` 0.25), `MAX_CLOCK_S` 0.005, `MAX_GAP_S` 5, `MAX_RETURN_S` 2, 5 of 6 one-second samples | the probe (50 of 60 samples there) |
| `MAX_PAUSE_S` 0.020 for one frame in every started 1000 of the route | our own: Windows holds a program for some ms now and then. It failed test flights in which nothing else was wrong; the longest was 8.4 ms |
| Five moves of 1 m, 0.5 s each, straight up and down; 2 s of rest before the route | our own: a shorter form of the probe's step 4. Up, because nothing is known about walls beside the camera |
| `MAX_CLOCK_OFF_MIN` 5 game minutes | our own: about 10 s of the title's clock at the 2 s per minute of the earlier titles |
| `MIN_COVERED` 0.9 | our own: a capture with less than 90 % of the route's time is no measurement |
| PresentMon's options and columns | PresentMon's `README-ConsoleApplication.md`, and a test capture of a small window of our own: the first line has a byte order mark, `CPUStartQPC` is a whole number, `NA` stands for what was not measured, the file is locked during the capture |
| The game is found by `--process_id` and by the column `ProcessID` | PresentMon's own warning without administrator rights: some processes are listed as `<unknown>` and do not trigger `--terminate_on_proc_exit` |
| `--timed` with `--terminate_after_timed` | our own: so the capture ends by itself if the runner is killed |
| A left-over session is ended first, and its PresentMon may end | our own test: with `--stop_existing_session` alone, the older PresentMon took the new session with it when it ended |
| The statistics | the contract |
| `tools\PresentMon.exe`, SHA-256 `809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a` | the brief; compared with the file |

**One clock.** The DLL writes `QueryPerformanceCounter` at the first put of the route (`P 4`) and at the first put after it (`P 5`). PresentMon writes `CPUStartQPC` of the same counter for each frame. Only frames that start between the two count.

## 7. Methods from Microsoft

All pages are below `https://learn.microsoft.com/en-us/windows/win32/`. The date is the one that the page shows.

| Used for | Page and date |
|---|---|
| Everything that the probe already did: loading and calling the DLL, process and module lists, shared memory, page protection, crash handler and stack, PE header, closing the window, the event log | the probe's `SOURCES.md`, section 6 |
| Bring the game's window to the front, and when Windows refuses that | `SetForegroundWindow` 2025-10-07 |
| A hidden window of QFV's own process can have the focus on the start screen (class `sgaWindowClass`), and the runner's request for the main window is then refused | seen from outside in QFV v0.4.0, and repeated with the stand-in game: Windows answers 0 again and again to a process without the right to change the focus. The process that has the focus may always do it. So a thread in that process calls `SetForegroundWindow`, as another one loads the DLL. `AttachThreadInput` also works, but in our test it waited as long as the thread of the hidden window was busy |
| Press Enter; other keys that are down can interfere | `SendInput` 2025-07-01 |
| May this account capture? | `CheckTokenMembership` 2025-07-01: only an enabled group counts |
| The processes that a build starts belong to one job object, which ends them with the runner | `CreateJobObjectW`, `AssignProcessToJobObject`, `IsProcessInJob`, `QueryInformationJobObject`, `JOBOBJECT_BASIC_LIMIT_INFORMATION` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`), and `CREATE_SUSPENDED` in "Process Creation Flags" (from memory of these pages, no date noted) |
| Windows puts the console host of a console program into the same job | seen in our own test with the dummy |
| Private memory of another process: where its blocks start, and their kind | `VirtualQueryEx`, `MEMORY_BASIC_INFORMATION` (from memory of these pages, no date noted) |
| Process CPU time while compiling shaders | `GetProcessTimes` (`processthreadsapi`): 100 ns kernel + user ticks |

## 8. How the builds are started: `src\starter\options.rs`

| Ours | Source |
|---|---|
| `run <game> --execute --console <id> -- -skipToIIS` | the contract for `--console`; the probe for the rest, which had it from QFV `docs/building-and-cli.md` lines 69 to 70 and launch.ps1 lines 129 to 133 |
| `<prefix>CACHE_DIR`, `<prefix>DATA_DIR`; `VICTORY_BENCH`, `LARP_TRAINER` removed | the contract |
| The game runs in the `--out` folder | our own: the contract does not say it. What the game writes beside itself is then with the results |
| `BUSY` | our own, from the probe |
| `Shader preparation: <count> of <total> records` on stderr is a compile stage, and Enter cancels it | the stderr of a run of XEL 0.1.0 (build 7887e88) |
| `count_still_s` 30 s | our own: in that run of 20 min the count never paused for more than 15 s |

## 9. `routes\station-pan.json`

Our own route. The start comes from the probe's camera logs: the player stands at (-911.171, -1232.308, 3.417) and the normal camera at (-912.308, -1230.403, 3.459), yaw -132.0. The pictures of the same runs show a free street along that view. The camera starts 2 m above the normal one, glides 5 m along the view in 20 s, turns 60 degrees to the left in 14 s and 128 degrees to the right in 24 s. Time and weather are our choice: 12:00 and `CLEAR`.

## 10. The recorder: `src\steer.rs`, `src\recorder.rs`, `src\starter\record.rs`, `src\starter\window.rs`, `src\starter\window_process.rs`

| Ours | Source |
|---|---|
| Keys, commands, phases, 10 samples per second, 5 s to 600 s, `--time`, `--weather`, two files | the contract |
| Camera, focus of the streaming, clock and weather | the same calls as in a flight. The camera starts where the normal game camera is |
| Only the held keys go into the game; the DLL moves the camera by the length of each engine frame | our own. A place sent from outside comes at the runner's pace, which is never the game's |
| `SPEED_M_S` 1.5, 6 and 20 m/s; `TURN_DEG_S` 12, 40 and 80 | our own. 20 m/s is 72 km/h: the title has to keep up with a car of that speed. No measurement stands behind it |
| `SMOOTH_S` 0.15 s, twice in a row; `MAX_STEP_S` 0.1 s; `MAX_PITCH_DEG` 85 | our own |
| `KEYS_LAST_MS` 500 | our own: the camera stands still when the runner no longer sends keys. After 10 s without a sign of life everything is given back, as in a flight |
| A frame counts as ours within 0.10 m and 2 degrees of one of the last three puts, and gets the time of that put | the limits and the lag of the brief (section 6). In the four flights of step 1 the lag was one frame |
| The window is always on top, and the game's window stays as it is | QFV `crates/victory-gpu/src/window.rs` lines 141 to 150 and 199 to 201: a borderless window over the whole screen, without the style that puts it always on top. larp-rtx's log in `runs\larp-look` says that it presents to the title's own window. Our own pictures show it filling the screen |
| Lower right corner | our own pictures of both builds: QFV's display is in the upper left corner, the game's map in the lower left one |
| Alt and Enter in the game make a framed window | the brief of step 2 |
| Names that Windows does not allow | Microsoft, `fileio/naming-a-file` 2025-04-11 |
| Always on top, also without the focus; showing without taking the focus | Microsoft, `SetWindowPos` 2025-07-01 |
| Keys go to the window with the focus; bit 30 is a repeated key | Microsoft, `inputdev/wm-keydown` 2025-07-16 |
| The first `ShowWindow` can be overruled by the program that starts us; `SW_SHOWNOACTIVATE` | Microsoft, `ShowWindow` 2025-07-01 |
| `DrawTextW` gets a text that ends with 0, and never an empty one | our own finding of 2026-12: it reads at the pointer even if the length is 0. An empty `Vec` points to address 2, and the first picture has empty lines. That ended `runs\qfv-qfv-rec1` with 0xC000041D. The test `an_empty_line_can_be_drawn` fails with the old code |
| The window has its own process and a line of keys every 0.1 s; keys count for 0.5 s; after 5 s of silence it has failed; 120 s to save a recording then | our own |

## 11. Moving the zones of `meridian-city`: `tools\move_zones.py`, `routes\scout\`

The tools and scouting tracks that this section names are not in this repository. It says how the paths were made.

The owner wants each zone moved by 3 to 5 km to the west, east, north or south, at random. `move_zones.py draw` draws with Python's `random.Random(20261226)`: for each zone in the track's order a direction (`choice`) and whole metres (`uniform(3000, 5000)`, rounded), five rounds. Draw 1 counts; if its place is unusable, the next one does. Draw 5 of `island-road` is left out by the owner's order. `track-1.json` has the control and draws 1 and 2, `track-2.json` draws 3 to 5.

| Zone | 1 (first choice) | 2 | 3 | 4 | 5 |
|---|---|---|---|---|---|
| `island-road` | 4301 m east | 3019 m south | 4181 m east | 4588 m west | 3506 m north (not used) |
| `downtown` | 3861 m west | 4857 m south | 3306 m east | 4260 m north | 4116 m north |
| `coast` | 3155 m south | 4571 m west | 3440 m north | 4608 m east | 3468 m east |
| `port-road` | 3757 m west | 4115 m west | 4854 m west | 4008 m east | 4226 m north |
| `house` | 4200 m west | 4776 m west | 3288 m east | 3070 m south | 3620 m west |
| `fast-drive` | 4807 m south | 4096 m south | 4429 m east | 4038 m south | 3709 m north |

**State.** Only the first scouting flight was made, and the draws decide nothing now. The zones got their places from the streets, see below. The names in this table are the old ones; `move_zones.py` reads the old paths from git.

| Ours | Source |
|---|---|
| Ask for the ground at a place, then read the highest surface below 1000 m; the title writes the height and the normal to memory of ours that is not on the stack | ScriptHookVI `trainer/extra.h` lines 74 to 79 and 134 |
| The scouting camera is at 150 m, or 50 m above the old path if that is higher | ScriptHookVI `trainer/extra.h` lines 122 to 124: at 150 m the title loads the ground |
| Water is asked for 1 m above the ground, and never below 1 m | our own |
| 10 looks a second, on a camera that flies the shifted path at the old speed | our own: one look about every 2 m |
| The first scouting zone, `control`, is `island-road` where it is now | our own: there is ground there. If the log shows none, the method does not work, and the other zones prove nothing |
| 15 s at the start of a zone, looking down 60 degrees, a player that cannot be hurt | our own. The player is not moved, because nobody knows whether there is ground to stand on |
| Usable: a height for 95 % of the path, 60 % of that land; the camera 10 m above ground, roofs and water | our own |

### Streets: `tools\road_paths.py`, `map_ground`

The first scouting flight read ground at `control`, so the calls of `probe_ground` work far from the player. Four of the first six draws are open water. The owner then asked for low paths along real streets, mostly in the city, in any direction, 3 to 5 km from the old zone. So the draws above no longer decide the places.

| Ours | Source |
|---|---|
| Six straight passes at 150 m height and 40 m/s; cells of 3 m within 250 m of the camera, 64 in a frame | our own |
| Where the passes are | our own guess from our own files: the old paths climb to 70 to 150 m near (-550, 0) and (1700 to 1930, 1200 to 2400), so there are tall buildings. The passes lie around them, mostly 3 to 5 km from an old zone. The owner keeps some areas free: `--keep-out` takes a file with circles, and no path goes into one |
| Rain: `RAIN` (0x54a69840) stands in the title's own table of weathers in the log of the first scouting flight. The last pass asks for it, and the check of the sky says whether it was held | our own flight, section 4 |
| Camera 5 m above the street, 4 degrees down, towards a place 12 m ahead; the old seconds and about the old length. The camera slows down in bends, so that it turns by 35 degrees a second at most | the owner asked for 3 to 8 m and 0 to 8 degrees; the rest is our own |
| The camera stays over road cells with nothing higher than 1.9 m above the street in the cells around them; within the areas in `AREAS` the densest streets win, where "dense" is the part of the ground that is 4 m above its surroundings; 85 % of the known ground 50 to 300 m ahead is land | our own. The areas are chosen from the map and the pictures of the mapping flight |
| `river-motorway`, the fast zone: its way is chosen by hand (`FAST_WAY`), at most 45 m/s, 14 m/s more or less in a second, 62 s | the owner asked for 40 to 50 m/s for most of a route of 60 s or more; the way comes from our own map |
| Time of day and weather of each zone: `LIGHT` in the tool. Noon, night, three zones that change, one rainy at noon and one at night | the owner's wish. The last pass held its rain, and the check of the sky passed |

**Result.** The distance is from the old start to the new one.

| Zone | Was | Start | Away | Length |
|---|---|---|---|---|
| `waterfront-towers` | `island-road` | (-552, 735) | 3607 m | 1325 m |
| `beach-boulevard` | `downtown` | (1809, 1878) | 3369 m | 899 m |
| `stadium-blocks` | `coast` | (-1350, 1155) | 3382 m | 952 m |
| `canal-district` | `port-road` | (-2025, -2367) | 3068 m | 817 m |
| `high-rise-street` | `house` | (-1737, -768) | 4837 m | 84 m |
| `river-motorway` | `fast-drive` | (-2739, 882) | 3357 m | 2272 m |

## 12. The heavy track: `tools\heavy_routes.py`, `routes\meridian-heavy.json`

`python tools\heavy_routes.py` writes `sky-run.json`, `blast-plaza.json` and `meridian-heavy.json` from numbers alone, checks them against the rules of `src\route.rs` and `src\track.rs`, and gives the same bytes at each run. Nobody has seen these two paths in the game (section 14).

| What | How | Source |
|---|---|---|
| `sky-run` | 150 s at 80.8 m/s and 250 to 310 m high, 12.1 km: straight lines between the places where the kit's six paths began, with arcs of 600 m at the corners. It turns at most 7.8 degrees a second, looks 14 degrees down, and stays 2.6 km or more away from (-4600, -2850), where a fast flight once hung a GPU | the places: BZRK's kit (the table in section 11 has the same ones); the path: our own |
| `blast-plaza` | one turn in 60 s around the plaza of the kit's riot path, 30 m out and 12 m up, the camera on the middle. Noon, night from the middle on | the place: BZRK's kit, `riot-shootout`; the path: our own |
| The 76 explosions | from 4.0 s on one every 0.7 s, 12 to 45 m from the player in a direction and at a distance drawn with a fixed seed, 1 m above the player's feet, kind 0 | the rhythm and the distances: the `meteors` switch of BZRK's kit; the places: our own |
| `river-motorway` | the zone of `meridian-city`, unchanged, as the third zone | section 11 |

## 13. The benchmark kit: `tools\kit_routes.py`, `routes\meridian-kit.json`

`python tools\kit_routes.py` writes the seven `kit-*.json` paths and `meridian-kit.json`, checks them against the rules of `src\route.rs` and `src\track.rs`, and gives the same bytes at each run.

| What | How | Source |
|---|---|---|
| The streets | the lines of `beach-boulevard`, `river-motorway` and `waterfront-towers` | section 11 |
| The heights of roofs and of the plaza | the highest surface under the two flights and on the circle | `map_ground`, measured by flights of the runner in the real game on 2026-12-29 |
| The door of the club | the place that players are sent to | the list of places of BZRK's bench kit |
| The inside of the club | the lobby, the way past the bar, the steps and the dance floor | pictures of a flight of the runner that turned around at ten places in there, 2026-12-29 |
| People and vehicles | hashes of models that the title has | the lists of the mod menu of BZRK's bench kit |
| Where everybody stands, drives, fights and crashes, and when | drawn on the known ground beside the paths; the same in every flight | our own |

What flights in the real game showed on 2026-12-29 (one build, `mothercore-037`, Series S): all people and vehicles of every zone were made; the gangs took their rifles and fought; the changes of the weather and the clock were held; vehicles crashed and burned.

## 14. Not confirmed

| What | Why | What depends on it |
|---|---|---|
| What the last six cells of `SET_WEATHER_TYPE` mean | only QFV's note on all of them together | the holding and the giving back |
| That the pan of `station-pan` stays free of walls | the pictures show only part of the directions | only how much the route shows; no check depends on it |
| That the title goes on without the keyboard focus, and streams the world at 20 m/s | no recording has run in a game yet | the recorder. If no new frame comes for 2 s, window and report say so |
| steenax `ef70b7147` and sandbar `79ae87cc0` themselves | only named in QFV | the credits |
| `LARP_NO_MODS` | stands only in the probe's brief | whether larp-rtx runs without mods |
| How much `traffic` adds | flown in the game with `meridian-kit` on 2026-12-29, together with `invincible` and `no_wanted`. The game took the commands, but nobody has counted the cars and people that they bring | how heavy a zone is on another build. Teleports between zones and clock changes did fly in the game: `meridian-city`, 2026-12-26, twice |
| Trees, lamps, signs and cables on the paths of `meridian-city` | the map has only the highest surface of each 3 m cell. One flight on larp-rtx, 2026-12-26, held light and rain in all six zones, and its pictures (one every 6 s) show nothing in the way | whether the camera flies through something between those pictures |
| Flights of a title that is mapped into private memory (XEL) | XEL 7887e88 reached its world on 2026-12-26, but no flight along the zones was finished | whether XEL leaves the code and the tables at our offsets as they are, and whether the DLL can be loaded there |
| The paths of `sky-run` and `blast-plaza` | made from numbers, never flown: no map of the ground was used, and no picture was taken | whether a tower stands in the way at 250 m, whether the world comes in fast enough at 81 m/s, and what the zones show. No check depends on it |
| `riot`, `gang_war`, `enemies` | no riot native exists in NativeDB; gang/police relationship group hashes and read-back are undocumented; ped spawning/arming require async GC-pinned tasks inside an active script fiber and `TASK_COMBAT_PED` arguments are unverified | left out; tracks asking for them are refused before the game starts |
