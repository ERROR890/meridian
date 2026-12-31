"""Tests of the Activity Kit's Python part. Needs assets/activity-kit/universal/requirements.txt.

  python tools/test_universal_kit.py

No game is started. The full queue run uses a small stand-in for Proton and the game, and on Windows it only
pretends to be Linux: a run on a real Linux PC is still needed for Proton, MangoHud, xdotool and the keys.
"""
import contextlib
import datetime as dt
import io
import json
import os
import pathlib
import sys
import tempfile
import time
import unittest
import zipfile
from unittest import mock

REPO = pathlib.Path(__file__).resolve().parent.parent
KIT = REPO / "assets" / "activity-kit"
sys.dont_write_bytecode = True
sys.path.insert(0, str(KIT / "universal"))

import fair_mode        # noqa: E402
import fairkit_mode     # noqa: E402
import linux_run        # noqa: E402
import package          # noqa: E402
import universal_fairkit  # noqa: E402


def expected(console):
    return (KIT / "fair" / "profiles" / f"{console}.expect").read_text(encoding="utf-8").split()


def readback(console="series-s", low=False):
    values = dict(line.split("=", 1) for line in expected(console))
    if low:
        values.update(fair_mode.RT_LOW_INI)
    return "readback #1: " + " ".join(f"{k}={v}" for k, v in values.items()) + "\n"


class Folder(unittest.TestCase):
    def setUp(self):
        holder = tempfile.TemporaryDirectory()
        self.addCleanup(holder.cleanup)
        self.dir = pathlib.Path(holder.name).resolve()

    def quiet(self, call, *args, **kwargs):
        with contextlib.redirect_stdout(io.StringIO()):
            return call(*args, **kwargs)


class FairCheck(Folder):
    def run_with(self, passes, logs, restored=(), own=False):
        for tag in passes:
            (self.dir / f"{tag}.json").write_text(json.dumps(
                {"tag": tag, "reached_world": True, "crashed": False, "total_frames": 100}))
            shots = self.dir / f"shots_{tag}"
            shots.mkdir()
            from PIL import Image
            Image.new("RGB", (64, 36), (120, 120, 120)).save(shots / "s01.png")
        for tag in logs:
            (self.dir / f"{tag}.game.log").write_text(readback(low=tag.endswith("-rtoff")))
        self.quiet(fair_mode.write_fair_check, KIT, self.dir, "series-s", list(restored), own)
        fair = json.loads((self.dir / "fair.json").read_text())
        receipt = self.quiet(fair_mode.write_gate_audit, self.dir, "a-ss", "series-s", restored, "x", "linux-proton")
        return fair, receipt

    def test_no_game_log_is_not_a_pass(self):
        fair, receipt = self.run_with(fair_mode.PASSES, [])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual({f["kind"] for f in fair["findings"]}, {"no read-back"})
        self.assertEqual((receipt["overall"], receipt["gates"]["Parity"]["status"], receipt["gates"]["Item5"]["status"]),
                         ("HOLD", "HOLD", "HOLD"))

    def test_nothing_ran_is_not_a_pass(self):
        fair, receipt = self.run_with([], [])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual(receipt["overall"], "HOLD")

    def test_one_missing_log_is_enough(self):
        fair, _ = self.run_with(fair_mode.PASSES, [p for p in fair_mode.PASSES if p != "city"])
        self.assertFalse(fair["consoleValuesHeld"])
        self.assertEqual([(f["pass"], f["kind"]) for f in fair["findings"]], [("city", "no read-back")])

    def test_a_full_run_passes(self):
        fair, receipt = self.run_with(fair_mode.PASSES, fair_mode.PASSES)
        self.assertTrue(fair["consoleValuesHeld"], fair["findings"])
        self.assertEqual(receipt["overall"], "PASS", receipt["gates"])
        self.assertEqual(json.loads((self.dir / "run_summary.json").read_text())["platform"], "linux-proton")

    def test_a_restored_switch_holds_and_own_settings_reject(self):
        self.assertEqual(self.run_with(fair_mode.PASSES, fair_mode.PASSES, ["LARP_UPSCALER"])[1]["overall"], "HOLD")

    def test_own_settings_reject(self):
        self.assertEqual(self.run_with(fair_mode.PASSES, fair_mode.PASSES, own=True)[1]["overall"], "REJECT")


class FrontWindow(unittest.TestCase):
    """The checks of pull request #6 by IornMan1213."""
    WINDOW = {"window_id": "77", "title": "game", "rect": None}

    def focus(self, active):
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode.subprocess, "run"), \
                mock.patch.object(fairkit_mode, "command_output", return_value=active):
            return fairkit_mode.focus_game(self.WINDOW)

    def test_only_the_active_window_is_in_front(self):
        self.assertTrue(self.focus("77\n"))
        self.assertFalse(self.focus("12\n"))
        self.assertFalse(self.focus(None))
        with mock.patch.object(sys, "platform", "linux"):
            self.assertFalse(fairkit_mode.focus_game(None))

    def test_a_press_needs_the_front_and_a_release_does_not(self):
        with mock.patch.object(fairkit_mode, "focus_game", return_value=False), \
                mock.patch.object(fairkit_mode, "send_input_event") as sent:
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "down")
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "tap")
            self.assertEqual(sent.call_count, 0)
            fairkit_mode.send_key("ydotool", None, self.WINDOW, "w", "up")
            self.assertEqual(sent.call_count, 1)

    def test_wayland_never_takes_the_black_x11_screen(self):
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.dict(os.environ, {"XDG_SESSION_TYPE": "wayland"}), \
                mock.patch.object(universal_fairkit.shutil, "which", return_value=None):
            self.assertFalse(fairkit_mode.capture_shot(pathlib.Path("never.png"), {"rect": (0, 0, 9, 9)}))


class LinuxRun(Folder):
    def test_transparent_mangohud_keeps_frame_logging(self):
        env = linux_run.mangohud_environment(self.dir)
        options = env["MANGOHUD_CONFIG"].split(",")
        self.assertNotIn("no_display", options)
        self.assertTrue({"alpha=0", "background_alpha=0", "autostart_log=1", "log_interval=0"} <= set(options))

    def test_preparation_matches_console_and_respects_restored_defaults(self):
        launch = object.__new__(linux_run.Launch)
        launch.prefix, launch.here, launch.game_exe = "VICTORY", self.dir, self.dir / "game.exe"
        launch.info = {"family": "victory", "prep": "shaders"}
        launch.command = lambda *args: ["test", *args]
        launch.stop = mock.Mock()
        launch.environment = lambda: {"VICTORY_ASYNC_PIPELINES": "0"}
        run = fair_mode.FairRun(KIT, "series-x", ["VICTORY"], "none", self.dir, None, print,
                                known=fair_mode.known_restores({}, "qfv", ["VICTORY"]))
        env = run.pass_environment({"tag": "warm", "fair_rt_env": ["VICTORY_RT=1"]})
        with mock.patch.object(linux_run.subprocess, "run", return_value=mock.Mock(returncode=0)) as cmd:
            launch.prepare("series-x", self.dir, env)
        actual = cmd.call_args.kwargs["env"]
        self.assertEqual(actual["VICTORY_DEVICE_TYPE"], "series_x")
        self.assertEqual(actual["VICTORY_RT"], "1")
        self.assertNotIn("VICTORY_ASYNC_PIPELINES", actual)

    def test_black_frame_retry_and_probe_controls(self):
        base = {"tag": "warm", "linux": {"proton": True}, "_run_dir": str(self.dir)}
        for outcomes, restored in [([False, True], []),
                                   ([False, False, True, True, True], []),
                                   ([False, False, True, False, False, True], []),
                                   ([False, False, True, False, True, True], ["LARP_FRAME_RATE"])]:
            run = fair_mode.FairRun(KIT, "series-s", ["LARP"], "none", self.dir, None, lambda _: None)
            calls = []
            def bench(_entry, tag, restore, *args):
                calls.append((tag, list(restore)))
                return outcomes[len(calls)-1], {"reached_world": True, "avg_fps": 12}
            with mock.patch.object(run, "_bench", side_effect=bench), \
                    mock.patch.object(fair_mode, "fair_forced", return_value=["LARP_FRAME_RATE"]):
                run.run(base)
            self.assertEqual(calls[:2], [("warm", []), ("warm", [])])
            self.assertEqual(run.restored, restored)
            self.assertEqual(len(calls), len(outcomes))

    def mangohud_log(self, name, rows, ended):
        path = self.dir / name
        lines = ["os,cpu,gpu,ram,kernel,driver,cpuscheduler", "Linux,a,b,c,d,e,f", "fps,frametime,cpu_load,elapsed"]
        lines += [f"{1000 / ms},{ms},1,{int(t * 1e9)}" for t, ms in rows]
        path.write_text("\n".join(lines) + "\n60.0,16.")          # the game was stopped in the middle of a line
        os.utime(path, (ended, ended))

    def test_only_the_measured_frames_count(self):
        rows = [(i / 10, 100.0 if i < 100 else 16.0) for i in range(300)]       # 10 s of loading, then 20 s
        now = 1_800_000_000.0
        self.mangohud_log("game_2026.csv", rows, now)
        self.mangohud_log("launcher_2026.csv", rows[:3], now)
        (self.dir / "game_2026_summary.csv").write_text("x\n")
        target = self.dir / "out" / "openworld.frames.csv"
        target.parent.mkdir()
        # The world began 19.9 s before the last row and was measured for 10 s.
        self.assertIsNone(linux_run.write_frames(self.dir, now - 19.9, 10, target))
        summary = fairkit_mode.frame_summary(target, None)
        self.assertEqual(summary["source"], "mangohud (frametime_ms)")
        self.assertAlmostEqual(summary["total_frames"], 100, delta=1)
        self.assertEqual((summary["median_ms"], summary["longest_ms"]), (16.0, 16.0))
        self.assertNotIn("MsBetweenPresents", target.read_text())

    def test_only_the_pinned_presentmon_can_run(self):
        candidate = self.dir / "PresentMon.exe"
        with self.assertRaises(FileNotFoundError):
            fairkit_mode.verify_presentmon(candidate)
        candidate.write_bytes(b"synthetic fixture")
        with self.assertRaises(ValueError):
            fairkit_mode.verify_presentmon(candidate)
        fairkit_mode.verify_presentmon(REPO / "assets/activity-kit/tools/PresentMon.exe")

    def test_the_kits_own_presentmon_comes_before_frameview(self):
        with tempfile.TemporaryDirectory() as temp, mock.patch.object(fairkit_mode.sys, "platform", "win32"):
            root = pathlib.Path(temp) / "universal"
            (root.parent / "tools").mkdir(parents=True)
            own = root.parent / "tools" / "PresentMon.exe"
            own.write_bytes(b"")
            # FrameView is installed too: every other path is a file as well.
            with mock.patch.object(pathlib.Path, "is_file", lambda path: path == own or "FrameView" in str(path)):
                self.assertEqual(fairkit_mode.resolve_presentmon({}, root), str(own))
            self.assertEqual(fairkit_mode.resolve_presentmon({"presentmon": "D:\\Bench\\pm.exe"}, root), "D:\\Bench\\pm.exe")

    def test_a_missing_log_says_why(self):
        self.assertIn("MangoHud wrote no log", linux_run.write_frames(self.dir, 1.0, 10, self.dir / "a.frames.csv"))
        self.assertIn("never reached", linux_run.write_frames(self.dir, None, 10, self.dir / "a.frames.csv"))

    def test_cmd_quote_rejects_quotes_and_controls(self):
        self.assertEqual(linux_run._cmd_quote("--flag"), "--flag")
        self.assertEqual(linux_run._cmd_quote(r"Z:\games\game.exe"), r"Z:\games\game.exe")
        self.assertEqual(linux_run._cmd_quote("with space"), '"with space"')
        self.assertEqual(linux_run._cmd_quote("100%"), '"100%%"')
        self.assertEqual(linux_run._cmd_quote("dir with space\\"), '"dir with space\\\\"')
        for bad in ('foo"&calc.exe', 'a"b', "a\nb", "a\rb", "a\x00b"):
            with self.assertRaises(ValueError, msg=repr(bad)):
                linux_run._cmd_quote(bad)
        with self.assertRaises(ValueError):
            linux_run.wrap_proton_command(
                ["/opt/proton/proton", "run", "/g/game.exe", 'arg"&calc.exe'],
                self.dir / "out.log",
                work_dir=self.dir,
            )

    def test_tuning_is_removed_or_refused(self):
        env = {"PATH": "x", "DXVK_FRAME_RATE": "30", "PROTON_LOG": "1", "MANGOHUD_CONFIG": "fps_limit=30", "HOME": "h"}
        self.assertEqual(set(linux_run.clean_environment({}, env)), {"DXVK_FRAME_RATE", "PROTON_LOG", "MANGOHUD_CONFIG"})
        self.assertEqual(env, {"PATH": "x", "HOME": "h"})
        for name, value in (("VKD3D_CONFIG", "dxr,nodxr"), ("VKD3D_CONFIG", "single_queue"), ("DXVK_FRAME_RATE", "60"),
                            ("DXVK_CONFIG", "dxgi.maxFrameRate = 30"), ("MANGOHUD_CONFIG", "fps_limit=30")):
            with self.assertRaises(SystemExit, msg=f"{name}={value}"):
                linux_run.clean_environment({"linux": {"environment": {name: value}}}, {})
        linux_run.clean_environment({"linux": {"environment": {"PROTON_ENABLE_NVAPI": "1"}}}, {})

    def test_more_than_one_proton_needs_a_choice(self):
        common = self.dir / ".steam" / "root" / "steamapps" / "common"
        for name in ("Proton 9", "Proton 10"):
            (common / name).mkdir(parents=True)
            (common / name / "proton").write_text("")
        with self.assertRaises(SystemExit):
            linux_run.pick_proton({}, self.dir)
        picked = linux_run.pick_proton({"linux": {"proton": str(common / "Proton 9")}}, self.dir)
        self.assertEqual(picked.parent.name, "Proton 9")

    def test_wine_processes_are_found_by_their_windows_path(self):
        proc = mock.Mock(info={"name": "mothercore-28e1", "cmdline": ["Z:\\b\\mothercore-28e1ff.exe", "run"]})
        with mock.patch.object(sys, "platform", "linux"):
            self.assertTrue(fairkit_mode.is_process(proc, "mothercore-28e1ff"))
            self.assertFalse(fairkit_mode.is_process(proc, "mothercore"))

    def test_subrender_workers_not_forced(self):
        here = self.dir / "tequila-run"
        here.mkdir()
        env = linux_run.build_environment(
            {"family": "larp", "envPrefix": "LARP"}, "tequila", here, self.dir, self.dir, self.dir / "g.exe"
        )
        self.assertNotIn("LARP_SUBRENDER_WORKERS", env)

    def test_bench_env_overrides(self):
        base = {"output_profile": "fairkit", "linux": {"game_exe": "/old/g.exe", "builds_dir": "/old/b",
                                                       "consoles": ["series-s", "series-x"]}}
        updated, only = linux_run.apply_env_overrides(base, None, {
            "BENCH_GAME_EXE": "/new/game.exe",
            "BENCH_BUILD_DIR": "/new/builds",
            "BENCH_PROFILE": "series-x",
            "BENCH_BUILD_SLUG": "tequila-v0.6.0",
        })
        self.assertEqual(updated["linux"]["game_exe"], "/new/game.exe")
        self.assertEqual(updated["linux"]["builds_dir"], "/new/builds")
        self.assertEqual(updated["linux"]["consoles"], ["series-x"])
        self.assertEqual(only, "tequila-v0.6.0")
        # Original config is not mutated, CLI --only wins over BENCH_BUILD_SLUG, unset profile keeps both.
        self.assertEqual(base["linux"]["game_exe"], "/old/g.exe")
        updated2, only2 = linux_run.apply_env_overrides(base, "cli-build", {"BENCH_BUILD_SLUG": "env-build"})
        self.assertEqual(only2, "cli-build")
        self.assertEqual(updated2["linux"]["consoles"], ["series-s", "series-x"])

    def test_proton_cmd_wrapper_and_output_capture(self):
        out_log = self.dir / "logs" / "prologue.stdout.log"
        err_log = self.dir / "logs" / "prologue.stderr.log"
        raw_cmd = ["/opt/GE-Proton11-17/proton", "run", "/home/u/My Builds/tequila.exe",
                   "run", "Z:\\games\\100% test\\g.exe", "--execute", "--console", "series-s"]
        wrapped, cmd_file = linux_run.wrap_proton_command(raw_cmd, out_log, err_log, work_dir=self.dir)
        self.assertIsNotNone(cmd_file)
        try:
            self.assertEqual(wrapped[:4], ["/opt/GE-Proton11-17/proton", "run", "cmd.exe", "/c"])
            self.assertTrue(cmd_file.is_file())
            script = cmd_file.read_text(encoding="utf-8")
            self.assertIn("@echo off", script)
            self.assertIn('"Z:\\home\\u\\My Builds\\tequila.exe" run "Z:\\games\\100%% test\\g.exe" --execute --console series-s', script)
            self.assertIn(f'> "{linux_run.wine_path(out_log.resolve())}" 2> "{linux_run.wine_path(err_log.resolve())}"', script)
            self.assertIn("exit /b %ERRORLEVEL%", script)
        finally:
            cmd_file.unlink(missing_ok=True)
        # Non-proton commands are returned unchanged with no temp script.
        plain_cmd, no_file = linux_run.wrap_proton_command([sys.executable, "script.py"], out_log, err_log)
        self.assertEqual(plain_cmd, [sys.executable, "script.py"])
        self.assertIsNone(no_file)

        # Launch._output wraps proton run, reads captured output file, and cleans up temp files.
        builds = self.dir / "builds"
        (builds / "tequila-run").mkdir(parents=True)
        (builds / "tequila-run" / "tequila.exe").write_text("")
        proton = self.dir / "GE-Proton" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        launch = linux_run.Launch({}, self.dir, "tequila",
                                  {"family": "larp", "runExe": "tequila.exe"}, builds, self.dir / "g.exe", proton)

        def fake_run(cmd, **_kwargs):
            self.assertEqual(cmd[:4], [str(proton), "run", "cmd.exe", "/c"])
            probe_logs = list(launch.compat.glob("ufk-probe-*.log"))
            self.assertEqual(len(probe_logs), 1)
            probe_logs[0].write_text("Usage: tequila preload <GAME_EXE> --console\n", encoding="utf-8")
            return mock.Mock(returncode=0, stdout=b"", stderr=b"")

        with mock.patch.object(linux_run.subprocess, "run", side_effect=fake_run):
            text = launch._output(launch.command("preload", "--help"), {})
        self.assertIn("Usage: tequila preload <GAME_EXE>", text)
        self.assertEqual(list(launch.compat.glob("ufk-*.cmd")), [])
        self.assertEqual(list(launch.compat.glob("ufk-probe-*.log")), [])

    def test_only_matches_builds_as_queue_when_queue_txt_empty(self):
        kit, builds = self.dir / "kit", self.dir / "builds"
        (kit / "universal").mkdir(parents=True)
        (kit / "queue.txt").write_text("# empty on Linux\n", encoding="utf-8")
        (builds / "build-info").mkdir(parents=True)
        for name in ("alpha", "beta"):
            (builds / "build-info" / f"{name}.json").write_text(json.dumps(
                {"family": "larp", "runExe": f"{name}.exe", "launcher": "auto"}), encoding="utf-8")
            (builds / f"{name}-run").mkdir()
            (builds / f"{name}-run" / f"{name}.exe").write_text("")
        proton = self.dir / "Proton" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        game_exe = self.dir / "g.exe"
        game_exe.write_text("")
        config = {"output_profile": "fairkit",
                  "linux": {"game_exe": str(game_exe), "builds_dir": str(builds), "proton": str(proton)}}
        cfg_path = kit / "universal" / "config.linux.json"
        cfg_path.write_text(json.dumps(config), encoding="utf-8")
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode, "platform_key", return_value="linux"), \
                mock.patch.object(linux_run, "layer_files", return_value=[1]), \
                mock.patch.object(linux_run.shutil, "which", return_value="xdotool"), \
                mock.patch.dict(os.environ, {"DISPLAY": ":0"}), \
                contextlib.redirect_stdout(io.StringIO()):
            with self.assertRaises(SystemExit) as ok_exit:
                fairkit_mode.run_queue(config, cfg_path, "", "beta", check=True)
            self.assertEqual(ok_exit.exception.code, 0)
            check_data = json.loads((kit / "results" / "linux-check.json").read_text(encoding="utf-8"))
            checked_builds = [c["what"] for c in check_data["checks"] if c["what"].startswith("Build ")]
            self.assertEqual(checked_builds, ["Build beta"])
            with self.assertRaises(SystemExit) as bad_exit:
                fairkit_mode.run_queue(config, cfg_path, "", "nonexistent", check=True)
            self.assertIn("no queue entry named 'nonexistent'", str(bad_exit.exception))


class KnownRestores(Folder):
    """QFV gets its own way of waiting for shaders back from the start, and fair.json says so."""

    def fair_run(self, build, source):
        known = fair_mode.known_restores({"source": source}, build, ["VICTORY"])
        run = fair_mode.FairRun(KIT, "series-s", ["VICTORY"], "none", self.dir, run_pass=None, log=print, known=known)
        entry = run._entry({"fair_low": False, "environment": {}}, "prologue", run.restored)
        return run, entry["environment"]

    def test_qfv(self):
        for build, source in (("qfv-e7518f", ""), ("mine", "https://git.lew.ooo/lew/QFV.git"), ("QFV", "https://x/qfv/")):
            run, environment = self.fair_run(build, source)
            self.assertEqual(run.restored, ["VICTORY_ASYNC_PIPELINES"])
            self.assertIn("temporary workaround", run.restores[0]["why"])
            self.assertEqual(environment["VICTORY_ASYNC_PIPELINES"], "")
            self.assertIn("VICTORY_ASYNC_PIPELINES=;", environment["BENCH_ENV"])

    def test_every_other_build_keeps_the_switch(self):
        for build, source in (("larp-6a9850", ""), ("notqfv", "https://x/qfv-tools"), ("victory", None)):
            run, environment = self.fair_run(build, source)
            self.assertEqual((run.restored, run.restores, environment["VICTORY_ASYNC_PIPELINES"]), ([], [], "0"))


class Rerun(Folder):
    def test_what_an_earlier_run_wrote_is_not_kept(self):
        run = self.dir / "a-ss"
        run.mkdir()
        for name in ("OUT-OF-MEMORY.json", "prologue-warm.OOM-KILL.txt", "fair.json", "site.json", "city.frames.csv"):
            (run / name).write_text("{}")
        # The pictures and the MangoHud logs of a pass go with its result. The copy of the save stays.
        for folder, file in (("shots_city", "0001.png"), ("mangohud_city", "log.csv"), ("data_city", "save.bin")):
            (run / folder).mkdir()
            (run / folder / file).write_text("x")
        with self.assertRaises(SystemExit):  # no passes to run: it ends right after the folder is prepared
            fairkit_mode._execute_suite({}, self.dir, self.dir, self.dir, "a-ss", "", [], dt.datetime.now())
        self.assertEqual([p.name for p in run.iterdir()], ["data_city"])
        self.assertTrue((run / "data_city" / "save.bin").is_file())

    @unittest.skipUnless(os.name == "nt", "only Windows keeps an open file from being removed")
    def test_a_file_that_a_program_has_open_stays_and_is_named(self):
        run = self.dir / "a-ss"
        run.mkdir()
        (run / "fair.json").write_text("{}")
        with open(run / "city.stdout.log", "w") as held:
            held.write("x")
            held.flush()
            self.assertEqual(fairkit_mode.clear_earlier_results(run, timeout=0.2), ["city.stdout.log"])
        self.assertEqual([p.name for p in run.iterdir()], ["city.stdout.log"])


class KitConfig(Folder):
    def test_a_path_with_letters_outside_ascii_is_read_with_or_without_the_mark(self):
        # Setup saves config.ps1 with a byte order mark when a path has such a letter, for Windows PowerShell.
        game = "D:\\Spiele\\J\u00f6rg\\game.exe"
        for encoding in ("utf-8-sig", "utf-8"):
            (self.dir / "config.ps1").write_text(f"# kit\n$GameExe = '{game}'\n$BuildsDir = 'E:\\work'\n", encoding=encoding)
            self.assertEqual(fairkit_mode.parse_kit_config(self.dir),
                             {"game_exe": game, "builds_dir": "E:\\work", "bench_presentmon": ""}, encoding)


class CameraNudge(unittest.TestCase):
    def test_every_pass_gets_all_nudges_wherever_its_loop_comes_by(self):
        # The loop takes a second, or more when there is a picture to take, and starts anywhere in a second.
        for step in (1.0, 1.03, 1.31, 2.4):
            for start in (0.0, 0.3, 0.6, 0.95):
                world, due, made = start, 0.0, []
                while world < 120:
                    if world >= due:
                        made.append(int(world // 5))
                        due = fairkit_mode.nudge_after(world)
                    world += step
                self.assertEqual(made, list(range(24)), (step, start))


class PictureDetail(Folder):
    def by_pixel(self, path):
        """The rule as it was written first."""
        from PIL import Image
        with Image.open(path) as img:
            w, h = 1280, round(img.height * 1280.0 / img.width)
            data = img.convert("RGB").resize((w, h), Image.BILINEAR).tobytes()
        g = [0.299 * data[j] + 0.587 * data[j + 1] + 0.114 * data[j + 2] for j in range(0, w * h * 3, 3)]
        sums, counts = [0.0] * 17, [0] * 17
        for y in range(1, h - 1):
            for x in range(1, w - 1):
                i = y * w + x
                lap = abs(4 * g[i] - g[i - 1] - g[i + 1] - g[i - w] - g[i + w])
                for k in (0, 1 + min(3, y * 4 // h) * 4 + min(3, x * 4 // w)):
                    sums[k] += lap
                    counts[k] += 1
        return [round(sums[k] / counts[k], 3) if counts[k] else 0 for k in range(17)]

    def test_the_detail_is_that_of_the_first_rule(self):
        import random
        from PIL import Image
        noise = random.Random(7)
        for width, height in ((320, 45), (1280, 50), (640, 1), (640, 2)):
            shot = self.dir / f"{width}x{height}.png"
            Image.frombytes("RGB", (width, height), bytes(noise.randrange(256) for _ in range(width * height * 3))).save(shot)
            self.assertEqual(fair_mode.shot_detail(shot), self.by_pixel(shot), shot.name)
        self.assertGreater(fair_mode.shot_detail(self.dir / "320x45.png")[0], 0)


class FailedRun(Folder):
    def queue(self, failing):
        kit = self.dir / "kit"
        (kit / "universal").mkdir(parents=True)
        (kit / "queue.txt").write_text("a|play.ps1|a||1|60|BENCH_DATA_DIR|none\nb|play.ps1|b||1|60|BENCH_DATA_DIR|none\n")
        config, path = {"fair_test": False}, kit / "universal" / "config.json"
        path.write_text(json.dumps(config))

        def suite(_config, _root, _results, _zips, name, *_rest, **_options):
            if name in failing:
                raise RuntimeError("the folder is not writable")

        output = io.StringIO()
        with mock.patch.object(fairkit_mode, "platform_key", return_value="windows"), \
                mock.patch.object(fairkit_mode, "_execute_suite", suite), \
                mock.patch.dict(os.environ), contextlib.redirect_stdout(output):
            code = fairkit_mode.run_queue(config, path, "", None)
        done = kit / "results" / "done.txt"
        return code, output.getvalue(), done.read_text().split() if done.is_file() else []

    def test_a_bench_with_a_failed_run_says_so_and_the_other_runs_go_on(self):
        code, said, done = self.queue({"a-ss", "b-sx"})
        self.assertEqual((code, done), (1, ["a-sx", "b-ss"]), said)
        self.assertIn("2 run(s) failed and were not packed: a-ss, b-sx.", said)
        self.assertNotIn("bench finished", said)

    def test_a_bench_without_one_is_finished(self):
        code, said, done = self.queue(set())
        self.assertEqual((code, len(done)), (0, 4), said)
        self.assertIn("bench finished", said)


class Package(Folder):
    def test_the_packed_kit_is_the_folder(self):
        # Meridian is built with the zip, so a change in the folder alone would reach nobody.
        with zipfile.ZipFile(REPO / "assets" / "activity-kit.zip") as archive:
            packed = {name: archive.read(name) for name in archive.namelist()}
        folder = {f"activity-kit/{name}": path.read_bytes() for path, name in package.kit_files()}
        self.assertEqual(sorted(packed), sorted(folder))
        changed = [name for name in folder if packed[name] != folder[name]]
        self.assertEqual(changed, [], "run: python tools/package.py kit")

    def test_what_a_run_left_in_the_kit_is_not_packed(self):
        kit = self.dir / "assets" / "activity-kit"
        for name in ("Start-Bench.ps1", "new.ps1", ".gitignore", "results/a-ss/fair.json", "zips/a-ss.zip"):
            (kit / name).parent.mkdir(parents=True, exist_ok=True)
            (kit / name).write_text("results/\nzips/\n" if name == ".gitignore" else "x")
        git = lambda *arguments: package.subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@example.com",
                                                         *arguments], cwd=self.dir, check=True, capture_output=True)
        git("init")
        git("add", "assets/activity-kit/Start-Bench.ps1", "assets/activity-kit/.gitignore")
        git("-c", "commit.gpgsign=false", "commit", "-m", "kit")
        with mock.patch.object(package, "ASSETS", self.dir / "assets"):
            self.assertEqual([name for _path, name in package.kit_files()], ["Start-Bench.ps1", "new.ps1"])
            with self.assertRaises(SystemExit) as refused:
                package.kit_is_committed()
            self.assertIn("new.ps1", str(refused.exception))
            (kit / "new.ps1").unlink()
            package.kit_is_committed()


class Zip(Folder):
    def test_a_result_that_must_shrink_has_small_pictures_and_the_ends_of_its_logs(self):
        from PIL import Image
        run = self.dir / "a-ss"
        (run / "shots_city").mkdir(parents=True)
        Image.frombytes("RGB", (1600, 900), os.urandom(1600 * 900 * 3)).save(run / "shots_city" / "s01.png")
        (run / "city.json").write_text('{"tag": "city"}')
        log = self.dir / "gamelogs" / "a" / "play.log"
        log.parent.mkdir(parents=True)
        log.write_bytes(b"first line\n" + b"x" * (9 << 20) + b"\nlast line\n")
        real, cleaned = fairkit_mode.scrub, []
        with mock.patch.object(fairkit_mode, "scrub", lambda data, rules: cleaned.append(len(data)) or real(data, rules)), \
                mock.patch.object(fairkit_mode, "MIB", 1 << 16):
            # The limit is 2 "MB" of 64 KB: only the last, smallest step fits. Each text is cleaned once for all steps.
            size = fairkit_mode.build_zip(run, self.dir / "a.zip", {}, [log], limit_mb=2)
        self.assertLessEqual(size, 2 << 16)
        self.assertEqual(len(cleaned), 2)
        with zipfile.ZipFile(self.dir / "a.zip") as archive:
            self.assertEqual(sorted(archive.namelist()), ["city.json", "game-logs/a_play.log", "shots_city/s01.jpg"])
            with Image.open(io.BytesIO(archive.read("shots_city/s01.jpg"))) as shot:
                self.assertLess(shot.width, 1600)
            kept = archive.read("game-logs/a_play.log")
        self.assertTrue(kept.startswith(b"first line\n") and kept.endswith(b"\nlast line\n"))
        self.assertEqual(kept.count(b"middle of the log left out"), 1)

    def test_no_personal_paths_saves_or_dumps(self):
        run = self.dir / "results" / "a-ss"
        (run / "data_city").mkdir(parents=True)
        (run / "data_city" / "save.bin").write_text("save")
        (run / "game.dmp").write_text("dump")
        (run / "a.game.log").write_text(
            "open Z:\\home\\someone\\games\\x.exe\nopen /home/someone/games\njson \"Z:\\\\home\\\\someone\\\\k\"\n"
            "C:\\Users\\Someone\\file C:\\users\\steamuser\\ok\n")
        with mock.patch.dict(os.environ, {"USERNAME": "someone", "USER": "someone"}):
            fairkit_mode.build_zip(run, self.dir / "a.zip", {}, [run / "a.game.log"], folders={self.dir: "<KIT>"})
        with zipfile.ZipFile(self.dir / "a.zip") as archive:
            self.assertEqual(sorted(archive.namelist()), ["a.game.log", "game-logs/a-ss_a.game.log"])
            text = archive.read("a.game.log").decode()
        self.assertNotIn("someone", text.lower())
        self.assertIn("steamuser", text)

    def test_a_zip_over_the_limit_is_removed(self):
        run = self.dir / "a-ss"
        run.mkdir()
        (run / "noise.bin").write_bytes(os.urandom(2 << 20))
        with self.assertRaises(RuntimeError):
            fairkit_mode.build_zip(run, self.dir / "a.zip", {}, [], limit_mb=1)
        self.assertFalse((self.dir / "a.zip").exists())


GAME = '''
import os, sys, time
if "preload" in sys.argv: print("prepared"); raise SystemExit
print("fake game", flush=True)
low = open(os.path.join(os.environ["TEST_DATA"], "sub", "settings.ini")).read().count("rt_dynamic_shadows = off")
print(os.environ["TEST_LOW" if low else "TEST_READBACK"], flush=True)
folder = next(x.split("=", 1)[1] for x in os.environ["MANGOHUD_CONFIG"].split(",") if x.startswith("output_folder"))
began = time.monotonic()
with open(os.path.join(folder, "fake_1.csv"), "w") as log:
    log.write("os,cpu\\nLinux,x\\nfps,frametime,elapsed\\n")
    while time.monotonic() - began < 60:
        time.sleep(0.02)
        log.write(f"50,20.0,{int((time.monotonic() - began) * 1e9)}\\n"); log.flush()
'''


class PlainRuns(Folder):
    def test_ctrl_c_ends_all_runs_and_keeps_what_the_running_one_wrote(self):
        wait = [sys.executable, "-c", "import time; time.sleep(30)"]
        config = {"sample_interval_seconds": 0.25,
                  "runs": [{"id": name, "command": wait, "duration_seconds": 30} for name in ("first", "second")]}
        path = self.dir / "config.json"
        path.write_text(json.dumps(config))
        output = io.StringIO()
        with mock.patch.object(universal_fairkit.GpuSampler, "snapshot", side_effect=KeyboardInterrupt), \
                mock.patch.object(sys, "argv", ["universal_fairkit.py", "--config", str(path)]), \
                contextlib.redirect_stdout(output):
            code = universal_fairkit.main()
        self.assertEqual(code, 130, output.getvalue())
        self.assertIn("Stopped with Ctrl+C", output.getvalue())
        self.assertTrue((self.dir / "results" / "first" / "run.json").is_file())
        self.assertTrue((self.dir / "results" / "first.zip").is_file())
        self.assertFalse((self.dir / "results" / "second").exists())


class FullQueue(Folder):
    """All of queue mode on "Linux" with a stand-in game: launch, six passes, frame times, verdict, ZIP."""

    def test_queue_run(self):
        self.exercise_queue(False)

    def test_missing_capture_stops_at_first_pass(self):
        self.exercise_queue(True)

    def test_ctrl_c_ends_the_bench_and_no_other_pass_starts(self):
        self.exercise_queue(False, stop=True)

    def exercise_queue(self, missing, stop=False):
        kit, builds = self.dir / "kit", self.dir / "builds"
        for name in ("prologue", "openworld", "city"):
            (kit / "saves" / name / "sub").mkdir(parents=True)
        import shutil
        shutil.copytree(KIT / "fair", kit / "fair")
        (kit / "universal").mkdir()
        (kit / "queue.txt").write_text("# no Setup here: the build comes from build-info\n")
        (builds / "build-info").mkdir(parents=True)
        (builds / "build-info" / "fake.json").write_text(json.dumps(
            {"family": "larp", "envPrefix": "LARP", "prefixes": ["LARP"], "runExe": "fake.exe", "launcher": "auto",
             "prep": "preload", "rayTracing": "larp-ini"}))
        (builds / "fake-run").mkdir()
        (builds / "fake-run" / "fake.exe").write_text("")
        proton = self.dir / "Proton T" / "proton"
        proton.parent.mkdir()
        proton.write_text("")
        (proton.parent / "version").write_text("1 proton-test\n")
        (self.dir / "game").mkdir()
        game_exe = self.dir / "game" / "g.exe"
        game_exe.write_text("")
        script = self.dir / "fake_game.py"
        script.write_text(GAME.replace("fake_1.csv", "fake_1.txt") if missing else GAME)
        config = {"output_profile": "fairkit", "queue_warm_seconds": 2, "queue_measured_seconds": 3,
                  "queue_rtoff_seconds": 2, "memory_interval_seconds": 1,
                  "linux": {"game_exe": str(game_exe), "builds_dir": str(builds), "proton": str(proton),
                            "consoles": ["series-s"]}}
        path = kit / "universal" / "config.linux.json"
        path.write_text(json.dumps(config))

        def shot(target, _window):
            from PIL import Image
            Image.new("RGB", (64, 36), (120, 120, 120)).save(target)
            return True

        out = kit / "results" / "fake-ss"
        real_pass = fairkit_mode.run_pass

        def one_pass(entry, *rest):
            entry["environment"]["TEST_DATA"] = entry["save_target"]
            entry["screenshot_interval_seconds"] = 1
            entry["code_overlay"] = False
            entry["stand_in_pad"] = False
            entry["track_process_name"] = pathlib.Path(sys.executable).name
            summary = real_pass(entry, *rest)
            shot(out / f"shots_{entry['tag']}" / "s01.png", None)       # the passes end before the first one at 5 s
            return summary

        # Ctrl+C in the first pass, at the second look at the game's window.
        real_window, looks = fairkit_mode.window_for_process, []

        def window(process):
            looks.append(process)
            if stop and len(looks) == 2:
                raise KeyboardInterrupt
            return real_window(process)

        # On a PC with many programs the search for the game takes a second or two. The frames of the measured time
        # are still the right ones: the first pass here lasts 2 s, so a start noted after the search has none left.
        real_search, searches = fairkit_mode.find_tracked_process, []

        def search(*arguments):
            found = real_search(*arguments)
            if found is not None and not searches:
                searches.append(found)
                time.sleep(2.5)
            return found

        command = lambda self, *arguments: [sys.executable, str(script), *arguments]
        prepare = linux_run.Launch.prepare
        prep_envs = []
        def check_prepare(launch, console, log_dir, env):
            prep_envs.append(env.copy())
            return prepare(launch, console, log_dir, env)
        output = io.StringIO()
        with mock.patch.object(sys, "platform", "linux"), \
                mock.patch.object(fairkit_mode, "platform_key", return_value="linux"), \
                mock.patch.object(linux_run.Launch, "command", command), \
                mock.patch.object(linux_run.Launch, "prepare", check_prepare), \
                mock.patch.object(linux_run, "layer_files", return_value=[1]), \
                mock.patch.object(linux_run.shutil, "which", return_value="xdotool"), \
                mock.patch.object(fairkit_mode, "capture_shot", shot), \
                mock.patch.object(fairkit_mode, "run_pass", one_pass), \
                mock.patch.object(fairkit_mode, "window_for_process", window), \
                mock.patch.object(fairkit_mode, "find_tracked_process", search), \
                mock.patch.dict(os.environ, {
                    "UFK_FAKE_TITLE": "60 fps 4000 draws", "DISPLAY": ":0", "TEST_READBACK": readback().strip(),
                    "TEST_LOW": readback(low=True).strip(), "DXVK_FRAME_RATE": "30", "LARP_UPSCALER": "tester"}), \
                contextlib.redirect_stdout(output):
            code = fairkit_mode.run_queue(config, path, "", None)
        self.assertTrue(prep_envs, output.getvalue())
        for env in prep_envs:
            self.assertEqual(env["LARP_FRAME_RATE"], "60")
            self.assertEqual(env["LARP_DEVICE_TYPE"], "series_s")
        if stop:
            self.assertEqual(code, 130, output.getvalue())
            self.assertIn("[fake-ss] stopped with Ctrl+C: bench ends", output.getvalue())
            self.assertEqual(json.loads((out / "prologue-warm.json").read_text())["end"], "interrupted")
            # The pass was not run again, no switch was looked for and the next pass did not start.
            self.assertEqual(len(looks), 2, output.getvalue())
            self.assertFalse((out / "openworld-warm.json").exists())
            self.assertFalse((kit / "zips" / "fake-ss.zip").exists())
            self.assertFalse((kit / "results" / "done.txt").exists())
            self.assertIn("STOPPED with Ctrl+C", (kit / "results" / "fake-ss.log").read_text())
            return
        if missing:
            self.assertEqual(code, 1)
            self.assertIn("MangoHud wrote no log", output.getvalue())
            self.assertIn("run-linux.sh --check", output.getvalue())
            self.assertTrue((out / "prologue-warm.json").is_file())
            self.assertFalse((out / "openworld-warm.json").exists())
            self.assertFalse((kit / "zips" / "fake-ss.zip").exists())
            return
        self.assertEqual(code, 0, output.getvalue())
        self.assertTrue((out / "gate_receipt.json").is_file(), output.getvalue()[-4000:])
        receipt = json.loads((out / "gate_receipt.json").read_text())
        self.assertEqual(receipt["overall"], "PASS", json.dumps(receipt, indent=1) + output.getvalue()[-3000:])
        rows = json.loads((out / "run_summary.json").read_text())["passes"]
        self.assertEqual([row["pass"] for row in rows], ["prologue-warm", "openworld-warm", "prologue", "openworld",
                                                         "openworld-rtoff", "city"])
        self.assertTrue(all(row["totalFrames"] > 20 and row["frameTimeSource"].startswith("mangohud") for row in rows), rows)
        self.assertFalse((kit / "results" / "fake-sx").exists())
        info = json.loads((kit / "results" / "run-info.json").read_text())
        self.assertEqual((info["platform"], info["linux"]["proton"], info["linux"]["removedVariables"]),
                         ("linux-proton", "1 proton-test", ["DXVK_FRAME_RATE"]))
        self.assertIn(f"FAIRBENCH_ZIP={kit / 'zips' / 'fake-ss.zip'}", output.getvalue())
        with zipfile.ZipFile(kit / "zips" / "fake-ss.zip") as archive:
            names = archive.namelist()
        for name in ("gate_receipt.json", "fair.json", "run_summary.json", "city.frames.csv", "build-info.json"):
            self.assertIn(name, names)
        self.assertFalse([n for n in names if n.startswith(("data_", "mangohud_"))])


if __name__ == "__main__":
    unittest.main()
