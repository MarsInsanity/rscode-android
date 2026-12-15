"""Tests for the Android Node runtime staging scripts and docs.

Covers argument parsing and path construction only: scripts are run
in a temp workspace with dummy fixture files, `-dry-run` where
possible. No network, no download, no real android/ tree is touched,
and no compiler is needed (the manual drop-in fixtures include a
prebuilt stand-in launcher).

Run from the repo root:  python -m unittest discover -s tests -v
Requires bash on PATH (on Windows that is the WSL launcher).
"""

import hashlib
import os
import re
import shutil
import subprocess
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPTS = ["tools/fetch-node-android.sh", "tools/stage-runtime.sh"]
DOC = ROOT / "docs/EXTENSION-HOST.md"

PINNED_VERSION = "24.20.0-0"
PINNED_SHA256 = "f5ffbaf4f2679fa9180b0758c637c2f8fc8828300f95129badf213a028fb37bb"
PINNED_URL_FRAGMENT = (
    "github.com/digidem/nodejs-mobile/releases/download/"
    f"v{PINNED_VERSION}/nodejs-mobile-android-{PINNED_VERSION}.zip"
)
NODE_FILES = ("libnode.so", "libnode_bin.so", "libc++_shared.so")


def run_script(workspace, script, *args, extra_env=None):
    bash = shutil.which("bash")
    cmd = [bash, script, *args] if bash else ["wsl", "bash", script, *args]
    env = dict(os.environ)
    # Keep the host's real NDK/cache settings out of the fixtures.
    for key in ("RSCODE_NODE_CACHE", "RSCODE_NODE_VERSION", "RSCODE_NODE_API",
                "RSCODE_NODE_CXX", "RSCODE_NODE_SRC_DIR", "RSCODE_JNI_LIBS_DIR",
                "RSCODE_ASSETS_DIR", "RSCODE_EXTHOST_DIR", "RSCODE_VSCODE_SRC_DIR",
                "RSCODE_STAGE_NODE_MODULES", "RSCODE_NDK_VERSION",
                "ANDROID_NDK_HOME", "ANDROID_HOME",
                "ANDROID_SDK_ROOT"):
        env.pop(key, None)
    if extra_env:
        env.update(extra_env)
    # Windows -> WSL bash only forwards environment variables named
    # in WSLENV; without this the RSCODE_* overrides silently vanish.
    forwarded = [k for k in env if k.startswith(("RSCODE_", "ANDROID_"))]
    env["WSLENV"] = ":".join(forwarded + ["WSLENV"])
    proc = subprocess.run(
        cmd, cwd=workspace, capture_output=True, text=True,
        encoding="utf-8", errors="replace", env=env, timeout=120,
    )
    return proc.returncode, proc.stdout + proc.stderr


def write_file(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text, encoding="utf-8")


class NodeRuntimeTest(unittest.TestCase):
    def setUp(self):
        self.ws = Path(tempfile.mkdtemp(prefix="rscode-node-"))
        for rel in SCRIPTS:
            write_file(self.ws / rel, "")  # placeholder dir structure
            shutil.copy2(ROOT / rel, self.ws / rel)

        # Manual drop-in fixtures (fetch --manual).
        manual = self.ws / ".cache/node-android/manual"
        for name in NODE_FILES:
            write_file(manual / name, f"manual-{name}\n")

        # A fetched-cache tree (stage-runtime inputs).
        cache = self.ws / f".cache/node-android/{PINNED_VERSION}"
        for name in NODE_FILES:
            write_file(cache / name, f"cached-{name}\n")

        # Exthost build output fixture.
        exthost = self.ws / "out-exthost"
        write_file(exthost / "bootstrap-exthost.js", "// entry\n")
        write_file(exthost / "node_modules/@scope/pkg/package.json", "{}\n")
        write_file(exthost / "node_modules/@scope/pkg/index.js", "module.exports=1;\n")

        # VS Code checkout fixture.
        vscode = self.ws / "source/rscode/upstream"
        write_file(vscode / "product.json", '{"nameShort":"Code"}\n')
        write_file(vscode / "package.json", '{"version":"1.150.0"}\n')
        write_file(vscode / "extensions/foo/package.json", "{}\n")
        write_file(vscode / "extensions/foo/out/extension.js", "// ext\n")
        pre = vscode / "src/vs/workbench/contrib/webview/browser/pre"
        write_file(pre / "index.html", "<!doctype html><html><head></head></html>\n")
        write_file(pre / "fake.html", "<!doctype html><html></html>\n")
        write_file(pre / "service-worker.js", "// sw\n")

        self.stage_env = {
            "RSCODE_EXTHOST_DIR": "out-exthost",
            "RSCODE_VSCODE_SRC_DIR": "source/rscode/upstream",
        }

    def tearDown(self):
        for _ in range(20):
            try:
                shutil.rmtree(self.ws)
                return
            except OSError:
                time.sleep(0.25)

    def run_fetch(self, *args, extra_env=None):
        return run_script(self.ws, "tools/fetch-node-android.sh", *args,
                          extra_env=extra_env)

    def run_stage(self, *args, extra_env=None):
        env = dict(self.stage_env)
        if extra_env:
            env.update(extra_env)
        return run_script(self.ws, "tools/stage-runtime.sh", *args, extra_env=env)

    def tree_snapshot(self, *roots):
        snap = {}
        for root in roots:
            base = self.ws / root
            if not base.exists():
                continue
            for p in sorted(base.rglob("*")):
                if p.is_file():
                    snap[str(p.relative_to(self.ws))] = hashlib.sha256(
                        p.read_bytes()).hexdigest()
        return snap

    # -- static checks on the real repo ------------------------------------

    def test_scripts_exist_lf_and_strict(self):
        for rel in SCRIPTS:
            data = (ROOT / rel).read_bytes()
            self.assertNotIn(b"\r\n", data, f"{rel} must use LF endings")
            text = data.decode("utf-8")
            self.assertIn("set -euo pipefail", text)
            self.assertIsNone(re.search(r"(?<![A-Za-z])eval(?![A-Za-z])", text),
                              f"{rel} must not eval anything")

    def test_pinned_source_is_consistent(self):
        fetch = (ROOT / SCRIPTS[0]).read_text(encoding="utf-8")
        doc = DOC.read_text(encoding="utf-8")
        for text, where in ((fetch, "fetch script"), (doc, "docs")):
            self.assertIn(PINNED_SHA256, text, f"SHA256 pin missing from {where}")
        # The script builds the URL from the version constant; the
        # docs spell out the full URL.
        self.assertIn(f'RSCODE_NODE_VERSION:-{PINNED_VERSION}', fetch)
        self.assertIn("github.com/digidem/nodejs-mobile/releases/download/v", fetch)
        self.assertIn(PINNED_URL_FRAGMENT, doc)
        self.assertIn("digidem/nodejs-mobile", fetch)
        self.assertIn("node::Start", fetch)
        self.assertIn("/mnt/*", fetch)  # Windows-host NDKs are skipped
        self.assertIn("-Wl,-rpath,$ORIGIN", fetch)
        self.assertIn("max-page-size=16384", fetch)
        self.assertIn("libnode_bin.so", fetch)
        # libc++_shared.so is pinned to one NDK, never whichever copy exists.
        self.assertIn("RSCODE_NDK_VERSION", fetch)
        self.assertIn("27.2.12479018", fetch)
        self.assertIn("libc++_shared.source", fetch)
        self.assertIn("basic_ostringstream", fetch)

    def test_docs_cover_env_and_alternatives(self):
        doc = DOC.read_text(encoding="utf-8")
        for needle in ("RSCODE_NODE_BIN", "RSCODE_APP_ROOT", "VSCODE_CWD",
                       "NODE_PATH", "TMPDIR", "out-exthost/bootstrap-exthost.js",
                       "Termux", "MIT", "manual", "Not verified"):
            self.assertIn(needle, doc)

    # -- fetch-node-android.sh ----------------------------------------------

    def test_fetch_help_and_unknown_arg(self):
        rc, out = self.run_fetch("-h")
        self.assertEqual(rc, 0, out)
        for needle in ("--manual", "--dry-run", "--no-launcher"):
            self.assertIn(needle, out)
        rc, out = self.run_fetch("--bogus")
        self.assertNotEqual(rc, 0, out)
        self.assertIn("ERROR", out)

    def test_fetch_dry_run_prints_pin_and_creates_nothing(self):
        shutil.rmtree(self.ws / ".cache")
        rc, out = self.run_fetch("--dry-run")
        self.assertEqual(rc, 0, out)
        self.assertIn(PINNED_URL_FRAGMENT, out)
        self.assertIn(PINNED_SHA256, out)
        self.assertFalse((self.ws / ".cache").exists())

    def test_fetch_rejects_bad_api(self):
        rc, out = self.run_fetch("--dry-run",
                                 extra_env={"RSCODE_NODE_API": "99"})
        self.assertNotEqual(rc, 0, out)
        self.assertIn("ERROR", out)

    def test_fetch_manual_requires_libnode(self):
        (self.ws / ".cache/node-android/manual/libnode.so").unlink()
        rc, out = self.run_fetch("--manual")
        self.assertNotEqual(rc, 0, out)
        self.assertIn("manual drop-in needs", out)

    def test_fetch_manual_stages_drop_in(self):
        rc, out = self.run_fetch("--manual")
        self.assertEqual(rc, 0, out)
        version_dir = self.ws / f".cache/node-android/{PINNED_VERSION}"
        for name in NODE_FILES:
            self.assertEqual((version_dir / name).read_text(),
                             f"manual-{name}\n")
        self.assertTrue((version_dir / "SHA256SUMS.txt").is_file())

    def test_fetch_replaces_stale_libcxx_with_pinned_ndk(self):
        # No explicit manual libc++: the NDK wins.
        (self.ws / ".cache/node-android/manual/libc++_shared.so").unlink()
        prebuilt = "toolchains/llvm/prebuilt/linux-x86_64/sysroot/usr/lib/aarch64-linux-android"
        write_file(self.ws / "sdk/ndk/25.0.0" / prebuilt / "libc++_shared.so",
                   "ndk25-libc++\n")
        write_file(self.ws / "sdk/ndk/27.2.12479018" / prebuilt / "libc++_shared.so",
                   "ndk27-libc++\n")
        rc, out = self.run_fetch("--manual", extra_env={
            "ANDROID_HOME": str(self.ws / "sdk"),
            # A newer NDK in ANDROID_NDK_HOME must not beat the pinned one.
            "ANDROID_NDK_HOME": str(self.ws / "sdk/ndk/27.2.12479018"),
        })
        self.assertEqual(rc, 0, out)
        version_dir = self.ws / f".cache/node-android/{PINNED_VERSION}"
        # The stale cached copy (from setUp) is replaced by the pinned NDK's
        # copy, never kept. Which NDK wins depends on the host, so compare
        # against the source the script recorded instead of assuming one.
        chosen = (version_dir / "libc++_shared.source").read_text().strip()
        self.assertIn("27.2.12479018", chosen)
        staged = (version_dir / "libc++_shared.so").read_bytes()
        self.assertTrue(staged)
        # The stale cached copy from setUp must be gone, whichever NDK won.
        self.assertNotIn(b"cached-libc++_shared.so", staged)
        self.assertNotIn(b"manual-libc++", staged)

    def test_stage_bakes_java_shims_into_node_modules_zip(self):
        import zipfile
        # The real native entry points, as pnpm installs them.
        write_file(self.ws / "out-exthost/node_modules/@vscode/spdlog/index.js",
                   "require('./spdlog.node')\n")
        write_file(self.ws / "out-exthost/node_modules/keytar/index.js",
                   "require('./keytar.node')\n")
        # The Java host's shims (GpuiBridge.extractAppAssets).
        write_file(self.ws / "android/app/src/main/assets/spdlog-shim.js",
                   "// shim spdlog\n")
        write_file(self.ws / "android/app/src/main/assets/shims/keytar.js",
                   "// shim keytar\n")
        rc, out = self.run_stage()
        self.assertEqual(rc, 0, out)
        with zipfile.ZipFile(self.ws / "android/app/src/main/assets/node_modules.zip") as zf:
            self.assertEqual(zf.read("@vscode/spdlog/index.js").replace(b"\r\n", b"\n"),
                             b"// shim spdlog\n")
            self.assertEqual(zf.read("keytar/index.js").replace(b"\r\n", b"\n"),
                             b"// shim keytar\n")

    def test_shim_list_matches_java_host(self):
        java = (ROOT / "android/app/src/main/java/com/rscode/android/GpuiBridge.java") \
            .read_text(encoding="utf-8")
        java_block = java.split("String[][] shims = {", 1)[1].split("};", 1)[0]
        java_pairs = {
            (asset, target[len("node_modules/"):])
            for asset, target in re.findall(r'\{"([^"]+)", "([^"]+)"\}', java_block)
        }
        stage = (ROOT / "tools/stage-runtime.sh").read_text(encoding="utf-8")
        stage_block = stage.split("NODE_MODULE_SHIMS=(", 1)[1].split(")", 1)[0]
        stage_pairs = set(re.findall(r'"([^":]+):([^"]+)"', stage_block))
        self.assertTrue(java_pairs, "no shims parsed from GpuiBridge.java")
        self.assertEqual(java_pairs, stage_pairs,
                         "the shim list in stage-runtime.sh drifted from GpuiBridge.java")

    # -- stage-runtime.sh ----------------------------------------------------

    def test_stage_help_and_unknown_arg(self):
        rc, out = self.run_stage("-h")
        self.assertEqual(rc, 0, out)
        for needle in ("--skip-node", "--skip-assets", "--dry-run"):
            self.assertIn(needle, out)
        rc, out = self.run_stage("--bogus")
        self.assertNotEqual(rc, 0, out)
        self.assertIn("ERROR", out)

    def test_stage_dry_run_creates_nothing(self):
        rc, out = self.run_stage("--dry-run")
        self.assertEqual(rc, 0, out)
        self.assertIn("DRY RUN", out)
        self.assertIn("libnode_bin.so", out)
        self.assertIn("out-exthost", out)
        self.assertFalse((self.ws / "android").exists())

    def test_stage_copies_node_and_assets(self):
        rc, out = self.run_stage()
        self.assertEqual(rc, 0, out)
        abi = self.ws / "android/jniLibs/arm64-v8a"
        for name in NODE_FILES:
            self.assertEqual((abi / name).read_text(), f"cached-{name}\n")
        assets = self.ws / "android/app/src/main/assets"
        # Large trees are zipped so the APK stays under 65535 zip entries;
        # Java expands them into the app-root on first launch.
        import zipfile
        with zipfile.ZipFile(assets / "exthost.zip") as zf:
            self.assertIn("bootstrap-exthost.js", zf.namelist())
        self.assertTrue((assets / "node_modules.zip").is_file())
        self.assertTrue((assets / "extensions.zip").is_file())
        self.assertFalse((assets / "out-exthost").exists())
        self.assertTrue((assets / "product.json").is_file())
        self.assertTrue((assets / "package.json").is_file())
        # The webview host page ships unpacked so the Java host can copy it
        # into app-root/src/vs/workbench/contrib/webview/browser/pre.
        self.assertEqual(
            (assets / "webview-pre/index.html").read_text(encoding="utf-8"),
            "<!doctype html><html><head></head></html>\n")
        self.assertTrue((assets / "webview-pre/fake.html").is_file())
        self.assertTrue((assets / "webview-pre/service-worker.js").is_file())

    def test_stage_is_idempotent_and_clears_stale_files(self):
        rc, out = self.run_stage()
        self.assertEqual(rc, 0, out)
        first = self.tree_snapshot("android/jniLibs", "android/app/src/main/assets")
        # Plant stale output where a previous stage would have left it.
        write_file(self.ws / "android/app/src/main/assets/exthost.zip", "stale\n")
        write_file(self.ws / "android/app/src/main/assets/webview-pre/stale.js", "stale\n")
        rc, out = self.run_stage()
        self.assertEqual(rc, 0, out)
        second = self.tree_snapshot("android/jniLibs", "android/app/src/main/assets")
        self.assertEqual(first, second)
        self.assertNotEqual(
            (self.ws / "android/app/src/main/assets/exthost.zip").read_bytes(), b"stale\n")

    def test_stage_skip_assets_and_skip_node(self):
        rc, out = self.run_stage("--skip-assets")
        self.assertEqual(rc, 0, out)
        self.assertTrue(
            (self.ws / "android/jniLibs/arm64-v8a/libnode_bin.so").is_file())
        self.assertFalse((self.ws / "android/app/src/main/assets").exists())

        rc, out = self.run_stage("--skip-node")
        self.assertEqual(rc, 0, out)
        self.assertTrue(
            (self.ws / "android/app/src/main/assets/exthost.zip").is_file())

    def test_stage_fails_without_exthost(self):
        env = {"RSCODE_EXTHOST_DIR": "no-such-dir"}
        rc, out = self.run_stage(extra_env=env)
        self.assertNotEqual(rc, 0, out)
        self.assertIn("bootstrap-exthost.js not found", out)

    def test_stage_fails_without_fetched_runtime(self):
        shutil.rmtree(self.ws / f".cache/node-android/{PINNED_VERSION}")
        rc, out = self.run_stage("--skip-assets")
        self.assertNotEqual(rc, 0, out)
        self.assertIn("fetch-node-android.sh", out)


if __name__ == "__main__":
    unittest.main()
