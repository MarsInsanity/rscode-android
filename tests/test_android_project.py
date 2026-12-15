"""Checks that the Gradle/Java host and the build harness agree."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
JAVA = ROOT / "android/app/src/main/java/com/rscode/android"
APP_GRADLE = ROOT / "android/app/build.gradle"
MANIFEST = ROOT / "android/app/src/main/AndroidManifest.xml"
HARNESS = ROOT / "lib/packaging.sh"


class AndroidProjectTest(unittest.TestCase):
    def test_manifest_activity_and_library(self):
        text = MANIFEST.read_text()
        self.assertIn("com.rscode.android.GpuiActivity", text)
        self.assertIn("android.app.lib_name", text)
        self.assertIn("rscode_android", text)

    def test_jnilibs_path_matches_harness(self):
        gradle = APP_GRADLE.read_text()
        harness = HARNESS.read_text()
        self.assertIn("jniLibs.srcDirs = ['../jniLibs']", gradle)
        self.assertIn("android/jniLibs", harness)

    def test_java_declares_every_native_method(self):
        text = (JAVA / "GpuiBridge.java").read_text()
        declared = set(re.findall(r"public static native void\s+(\w+)\s*\(", text))
        expected = {
            "imeCommit", "imeComposition", "imeDelete", "imeAction",
            "keyEvent", "motionEvent", "fileResult", "clipboardChanged",
        }
        self.assertEqual(expected, declared, "Java/Rust JNI contract mismatch")

    def test_java_provides_every_rust_callback(self):
        text = (JAVA / "GpuiBridge.java").read_text()
        provided = set(re.findall(r"public static (?:void|String)\s+(\w+)\s*\(", text))
        expected = {
            "requestFile", "requestSave", "showIme", "hideIme",
            "setClipboard", "openUrl", "filesDir", "cacheDir",
            "nativeLibraryDir", "prepareAppRoot", "httpFetch", "systemLocale",
        }
        self.assertTrue(expected.issubset(provided), expected - provided)

    def test_webview_host_is_wired(self):
        webview = (ROOT / "android/app/src/main/java/com/rscode/android/GpuiWebView.java").read_text()
        self.assertIn("native void webviewMessage(int id, String message)", webview)
        activity = (ROOT / "android/app/src/main/java/com/rscode/android/GpuiActivity.java").read_text()
        self.assertIn("GpuiWebView.attach(this)", activity)
        self.assertIn("GpuiWebView.detach(this)", activity)

    def test_webview_host_page_is_staged_into_the_app_root(self):
        # The workbench reads app_root/src/vs/workbench/contrib/webview/browser/pre/index.html;
        # stage-runtime.sh ships it as assets/webview-pre and the Java host copies it there.
        bridge = (JAVA / "GpuiBridge.java").read_text()
        stage = (ROOT / "tools/stage-runtime.sh").read_text()
        self.assertIn('"webview-pre"', bridge)
        self.assertIn("src/vs/workbench/contrib/webview/browser/pre", bridge)
        self.assertIn("src/vs/workbench/contrib/webview/browser/pre", stage)
        self.assertIn("webview-pre", stage)

    def test_fastfetch_is_staged_and_linked_on_path(self):
        bridge = (JAVA / "GpuiBridge.java").read_text()
        packaging = HARNESS.read_text()
        self.assertIn('"libfastfetch.so"', bridge)
        self.assertIn('new File(dir, "fastfetch")', bridge)
        self.assertIn("stage-fastfetch-android.sh", packaging)
        script = ROOT / "tools/stage-fastfetch-android.sh"
        self.assertNotIn(b"\r\n", script.read_bytes(), "stage script must use LF endings")

    def test_terminal_pty_helper_is_built_and_used(self):
        packaging = HARNESS.read_text()
        self.assertIn("build-ptyrun-android.sh", packaging)
        build = ROOT / "tools/build-ptyrun-android.sh"
        self.assertNotIn(b"\r\n", build.read_bytes())
        source = (ROOT / "tools/ptyrun/ptyrun.c").read_text()
        self.assertIn("forkpty(&master", source)
        self.assertIn("TIOCSWINSZ", source)
        shim = (ROOT / "android/app/src/main/assets/shims/node-pty.js").read_text()
        self.assertIn("libptyrun.so", shim)
        self.assertIn("function findPtyRun", shim)
        self.assertIn("PTYRUN_CONTROL", shim)
        self.assertIn("this._control.write(this.cols + ' ' + this.rows", shim)

    def test_java_loads_the_library(self):
        text = (JAVA / "GpuiBridge.java").read_text()
        self.assertIn('System.loadLibrary("rscode_android")', text)


if __name__ == "__main__":
    unittest.main()
