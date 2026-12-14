"""Tests for the build harness (build.sh/build-debug.sh + lib/*.sh).

Pure Python/unittest: no network, no Android SDK. Each test copies the
harness into a temp workspace and runs it there with `-dry-run`, so the
real repo tree is never touched and a pre-existing source/ checkout
cannot skew the "dry-run creates nothing" assertion.

Run from the repo root:  python -m unittest discover -s tests -v
Requires bash on PATH (on Windows that is the WSL launcher).
"""

import os
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
HARNESS_SCRIPTS = ["build.sh", "build-debug.sh"] + sorted(
    str(p.relative_to(ROOT)) for p in (ROOT / "lib").glob("*.sh")
)


def run_harness(workspace, wrapper, *args):
    bash = shutil.which("bash")
    if bash:
        cmd = [bash, wrapper, *args]
    else:  # last resort on a Windows host without bash.exe on PATH
        cmd = ["wsl", "bash", wrapper, *args]
    env = dict(os.environ)
    for key in ("ANDROID_HOME", "ANDROID_SDK_ROOT", "ANDROID_NDK_HOME",
                "RSCODE_KEYSTORE", "RSCODE_NDK_VERSION", "RSCODE_TARGET_SDK"):
        env.pop(key, None)
    return subprocess.run(
        cmd, cwd=workspace, capture_output=True, text=True,
        encoding="utf-8", errors="replace", env=env, timeout=120,
    )


class BuildHarnessTest(unittest.TestCase):
    def setUp(self):
        self.ws = Path(tempfile.mkdtemp(prefix="rscode-harness-"))
        (self.ws / "lib").mkdir()
        for rel in HARNESS_SCRIPTS:
            shutil.copy2(ROOT / rel, self.ws / rel)

    def tearDown(self):
        # On Windows the WSL bash process can hold the temp dir open for a
        # moment after exiting; retry briefly instead of erroring the test.
        for _ in range(20):
            try:
                shutil.rmtree(self.ws)
                return
            except OSError:
                time.sleep(0.25)

    def run_ws(self, wrapper, *args):
        proc = run_harness(self.ws, wrapper, *args)
        return proc.returncode, proc.stdout + proc.stderr

    # -- static checks on the real repo -----------------------------------

    def test_wrappers_exist_and_delegate(self):
        for rel in HARNESS_SCRIPTS:
            self.assertTrue((ROOT / rel).is_file(), f"missing {rel}")
        build = (ROOT / "build.sh").read_text(encoding="utf-8")
        debug = (ROOT / "build-debug.sh").read_text(encoding="utf-8")
        self.assertIn("lib/build-common.sh", build)
        self.assertIn("release", build)
        self.assertIn("lib/build-common.sh", debug)
        self.assertIn("debug", debug)

    def test_shell_scripts_use_lf_only(self):
        for rel in HARNESS_SCRIPTS:
            data = (ROOT / rel).read_bytes()
            self.assertNotIn(b"\r\n", data, f"{rel} must use LF endings")

    # -- -h ----------------------------------------------------------------

    def test_help_works(self):
        for wrapper in ("build.sh", "build-debug.sh"):
            with self.subTest(wrapper=wrapper):
                rc, out = self.run_ws(wrapper, "-h")
                self.assertEqual(rc, 0, out)
                for needle in ("-stable", "-tag=", "-main", "-appname=",
                               "-packagename=", "-skip-exthost", "-dry-run"):
                    self.assertIn(needle, out)
                self.assertFalse((self.ws / "source").exists())

    # -- -dry-run ------------------------------------------------------------

    def test_dry_run_prints_commands_and_creates_nothing(self):
        rc, out = self.run_ws("build.sh", "-dry-run", "-main")
        self.assertEqual(rc, 0, out)
        for needle in (
            "git clone --depth 1",
            "https://github.com/rokartur/rscode.git",
            "source/rscode",
            "patch -p1 -d source/rscode",
            "bash tools/prepare-upstream.sh",
            "cargo ndk -t arm64-v8a -o android/jniLibs build --release -p android_shell",
            "librscode_android.so",
            "bun port/tools/build-exthost",
            "bash tools/gradle-apk.sh assembleRelease",
        ):
            self.assertIn(needle, out)
        self.assertIn("output/rscode-release.apk", out)
        # prepare-upstream runs before the exthost bundle that needs it.
        self.assertLess(out.index("bash tools/prepare-upstream.sh"),
                        out.index("bun port/tools/build-exthost"))
        self.assertFalse((self.ws / "source").exists(), "dry-run must not create source/")
        self.assertFalse((self.ws / "build").exists(), "dry-run must not create build/")
        self.assertFalse((self.ws / "output").exists(), "dry-run must not create output/")

    def test_dry_run_debug_omits_release_flag(self):
        rc, out = self.run_ws("build-debug.sh", "-dry-run", "-main")
        self.assertEqual(rc, 0, out)
        self.assertIn("bash tools/gradle-apk.sh assembleDebug", out)
        self.assertIn("output/rscode-debug.apk", out)
        cargo_lines = [ln for ln in out.splitlines() if "cargo ndk" in ln]
        self.assertTrue(cargo_lines, "no cargo-ndk command printed")
        for line in cargo_lines:
            self.assertNotIn("--release", line)

    def test_dry_run_defaults(self):
        # No ref flags: -stable by default, default package name.
        rc, out = self.run_ws("build.sh", "-dry-run")
        self.assertEqual(rc, 0, out)
        self.assertIn("PACKAGENAME=com.rscode.android", out)
        self.assertIn("com.rscode.android", out)
        self.assertIn("git clone --depth 1", out)
        self.assertIn("TARGET=aarch64-linux-android", out)
        self.assertIn("NDK_VERSION=27.2.12479018", out)
        self.assertFalse((self.ws / "source").exists())

    def test_dry_run_skip_exthost(self):
        rc, out = self.run_ws("build.sh", "-dry-run", "-skip-exthost")
        self.assertEqual(rc, 0, out)
        self.assertIn("skip-exthost", out)
        self.assertNotIn("bun port/tools/build-exthost)", out)
        # No exthost means no upstream node deps / extension compilation.
        self.assertNotIn("prepare-upstream.sh", out)

    # -- tools/prepare-upstream.sh ------------------------------------------

    def test_prepare_upstream_help_and_dry_run(self):
        (self.ws / "tools").mkdir()
        script = ROOT / "tools/prepare-upstream.sh"
        self.assertNotIn(b"\r\n", script.read_bytes(),
                         "tools/prepare-upstream.sh must use LF endings")
        shutil.copy2(script, self.ws / "tools/prepare-upstream.sh")

        rc, out = self.run_ws("tools/prepare-upstream.sh", "-h")
        self.assertEqual(rc, 0, out)
        for needle in ("--force", "--skip-deps", "--skip-extensions",
                       "--compile-client", "--dry-run"):
            self.assertIn(needle, out)

        rc, out = self.run_ws("tools/prepare-upstream.sh", "--dry-run")
        self.assertEqual(rc, 0, out)
        for needle in (
            "pnpm install --ignore-scripts",
            "--config.node-linker=hoisted",
            "--config.symlink=false",
            "compile-extension:git",
            "compile-extension:css-language-features-client",
        ):
            self.assertIn(needle, out)
        self.assertFalse((self.ws / "source").exists(),
                         "prepare-upstream dry-run must not create source/")
        self.assertFalse((self.ws / "build").exists(),
                         "prepare-upstream dry-run must not create build/")

    def test_prepare_upstream_fails_when_a_core_output_is_missing(self):
        # A checkout where every core extension is compiled except git.
        vscode = self.ws / "source/rscode/upstream"
        vscode.mkdir(parents=True)
        (self.ws / "tools").mkdir()
        script = ROOT / "tools/prepare-upstream.sh"
        shutil.copy2(script, self.ws / "tools/prepare-upstream.sh")
        tasks = re.findall(r'"([^":]+):(extensions/[^"]+)"',
                           script.read_text(encoding="utf-8"))
        self.assertGreater(len(tasks), 10, "could not parse the core task list")
        for name, out in tasks:
            if name != "git":
                (vscode / out).mkdir(parents=True, exist_ok=True)
                (vscode / out / "compiled.js").write_text("//\n", encoding="utf-8")

        rc, out = self.run_ws("tools/prepare-upstream.sh", "--skip-deps")
        self.assertNotEqual(rc, 0, out)
        # git's compile is attempted, its failure is only a warning...
        self.assertIn("WARNING: compile-extension:git failed", out)
        # ...but the missing core output is fatal.
        self.assertIn("core built-in extensions have no compiled output: git", out)

    def test_dry_run_explicit_overrides(self):
        rc, out = self.run_ws(
            "build.sh", "-dry-run", "-tag=v1.150.0.1",
            "-appname=MyApp", "-packagename=com.example.myapp",
        )
        self.assertEqual(rc, 0, out)
        self.assertIn("--branch v1.150.0.1", out)
        self.assertIn("PACKAGENAME=com.example.myapp", out)
        self.assertIn("APPNAME=MyApp", out)

    # -- invalid input fails clearly -----------------------------------------

    def test_invalid_ref_fails_clearly(self):
        bad_invocations = [
            ("-tag=",),               # empty tag
            ("-tag=../evil",),        # path traversal
            ("-tag=bad tag",),        # whitespace / shell metacharacter-ish
            ("-tag=-dash",),          # option injection
            ("-packagename=NoDots",), # package needs at least one dot
            ("-appname=",),           # empty app name
            ("-bogus",),              # unknown argument
        ]
        for args in bad_invocations:
            with self.subTest(args=args):
                rc, out = self.run_ws("build.sh", "-dry-run", *args)
                self.assertNotEqual(rc, 0, out)
                self.assertIn("ERROR", out)
                self.assertFalse((self.ws / "source").exists())


if __name__ == "__main__":
    unittest.main()
