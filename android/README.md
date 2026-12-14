# Android runtime glue

Gradle project and Java host for the Rust library built by the harness.

- `app/src/main/java/com/rscode/android/GpuiActivity.java` — a `NativeActivity`
  subclass. The NDK side owns rendering and reads touch/hardware input from
  Android's input queue; this class adds a small focusable `View` so the soft
  keyboard has an `InputConnection`, and maps Android Back to a GPUI Back key.
- `GpuiBridge.java` — the JNI boundary. Static { System.loadLibrary("rscode_android"); }.
- `FilePickerActivity.java` — SAF `ACTION_OPEN_DOCUMENT` / `ACTION_OPEN_DOCUMENT_TREE`,
  stages documents into the app cache and returns filesystem paths.

## JNI contract

The native half is `vendor/gpui_android` in this repo. Java declares these
native methods (called from Java into Rust):

```
imeCommit(String)
imeComposition(String, int, int)
imeDelete(int, int)
imeAction(int)
keyEvent(int action, int keyCode, int metaState, int unicodeChar)
motionEvent(int action, int pointerId, float x, float y, float pressure, int source, long downTime)
fileResult(int requestCode, String[] paths)
clipboardChanged(String)
```

Rust calls these static Java methods (all post to the UI thread where needed):

```
GpuiBridge.requestFile(int, boolean directory, boolean multiple)
GpuiBridge.requestSave(int requestCode, String suggestedName)
GpuiBridge.showIme(int hints)
GpuiBridge.hideIme()
GpuiBridge.setClipboard(String)
GpuiBridge.openUrl(String)
GpuiBridge.filesDir() -> String
GpuiBridge.prepareAppRoot() -> String
```

`prepareAppRoot` extracts APK assets to `<filesDir>/app-root` once and returns
the path, which the Rust side uses for `RSCODE_APP_ROOT`. `node_modules.zip`
and `extensions.zip` are expanded there too: an APK cannot hold more than
65535 zip entries, and those trees have over 130000 files. SAF open uses
`requestFile`; Save As uses `requestSave`, and both return a staged filesystem
path through `fileResult`. For Save As, `registerSaveTarget` keeps the document
URI and copies the staged file back whenever it changes, so writes made by the
Rust file service reach the document picked in SAF.

If the Rust backend changes a signature, update both files here and the table
in `vendor/gpui_android/README.md` together.

## Verified

Java sources compile against `platforms/android-35/android.jar` with
`javac -source 17 -target 17` (warning only about `-source` without `--release`).
No APK has been built yet.
