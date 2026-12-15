package com.rscode.android;

import android.app.Activity;
import android.content.ClipData;
import android.content.ClipboardManager;
import android.content.Context;
import android.content.Intent;
import android.net.Uri;
import android.os.Handler;
import android.os.Looper;
import android.util.Log;
import android.view.View;
import android.view.inputmethod.InputMethodManager;

import java.io.File;
import java.lang.ref.WeakReference;

/**
 * JNI boundary between the GPUI Android backend and the Android UI thread.
 *
 * The native half lives in librscode_android.so. Methods marked "native" are
 * called from Java; the static methods below are called from native through
 * JNI. Every JNI entry point must run on the UI thread when it touches a View,
 * so calls coming from the native thread post to the Handler.
 */
public final class GpuiBridge {
    private static final String TAG = "GpuiBridge";
    private static WeakReference<Activity> activity = new WeakReference<>(null);
    private static final Handler UI = new Handler(Looper.getMainLooper());

    static {
        System.loadLibrary("rscode_android");
    }

    private GpuiBridge() {}

    /** Called by GpuiActivity.onCreate. */
    static void attach(Activity a) {
        activity = new WeakReference<>(a);
    }

    static void detach(Activity a) {
        if (activity.get() == a) activity = new WeakReference<>(null);
    }

    // ---- Save-as write-back -------------------------------------------------

    // SAF hands Rust a staged filesystem path for a new document. Rust writes
    // that path; Android must copy the result back to the document URI. Keep
    // the mapping here and sync whenever the staged file changes.
    private static final java.util.Map<String, Uri> SAVE_TARGETS =
            new java.util.HashMap<>();
    private static final java.util.Map<String, Long> SAVE_STAMPS =
            new java.util.HashMap<>();
    private static boolean saveSyncRunning = false;
    // File I/O must not run on the UI thread: large documents would trigger ANRs.
    private static final android.os.HandlerThread SAVE_THREAD =
            new android.os.HandlerThread("rscode-save");
    private static final Handler SAVE_HANDLER;
    static {
        SAVE_THREAD.start();
        SAVE_HANDLER = new Handler(SAVE_THREAD.getLooper());
    }
    private static final Runnable SAVE_SYNC = new Runnable() {
        @Override
        public void run() {
            synchronized (SAVE_TARGETS) {
                for (java.util.Map.Entry<String, Uri> entry : new java.util.ArrayList<>(SAVE_TARGETS.entrySet())) {
                    java.io.File staged = new java.io.File(entry.getKey());
                    if (!staged.exists()) continue;
                    long stamp = staged.lastModified() ^ staged.length();
                    if (SAVE_STAMPS.getOrDefault(entry.getKey(), Long.MIN_VALUE) == stamp) continue;
                    Activity a = activity.get();
                    if (a == null) continue;
                    try (java.io.InputStream in = new java.io.FileInputStream(staged);
                         java.io.OutputStream out = a.getContentResolver().openOutputStream(entry.getValue())) {
                        if (out == null) continue;
                        byte[] buf = new byte[16384];
                        int n;
                        while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                        SAVE_STAMPS.put(entry.getKey(), stamp);
                        Log.i(TAG, "saved back to " + entry.getValue());
                    } catch (Exception e) {
                        Log.w(TAG, "save-back failed for " + entry.getKey(), e);
                    }
                }
            }
            SAVE_HANDLER.postDelayed(this, 1000);
        }
    };

    /** Called by FilePickerActivity when a Save As document was staged. */
    static void registerSaveTarget(String path, Uri uri) {
        synchronized (SAVE_TARGETS) {
            SAVE_TARGETS.put(path, uri);
            if (!saveSyncRunning) {
                saveSyncRunning = true;
                SAVE_HANDLER.post(SAVE_SYNC);
            }
        }
    }

    /** Called from the native thread; window flags may only change on UI. */
    public static void setKeepScreenOn(boolean on) {
        UI.post(() -> {
            Activity a = activity.get();
            if (a != null && a.getWindow() != null) {
                if (on) a.getWindow().addFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
                else a.getWindow().clearFlags(android.view.WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
            }
        });
    }

    /** Called from the native thread; finishing an Activity must happen on UI. */
    public static void finishActivity() {
        UI.post(() -> {
            Activity a = activity.get();
            if (a != null) a.finish();
        });
    }

    /**
     * Synchronous HTTP fetch for native code. Runs on the calling (native)
     * thread, never the UI thread. HttpURLConnection applies the system proxy
     * and trust store. Returns {"status":N,"body":"<base64>"} or null.
     */
    public static String httpFetch(String url, String method, String headersJson,
                                   byte[] body, long timeoutMs) {
        try {
            java.util.List<String[]> headers = new java.util.ArrayList<>();
            org.json.JSONArray array = new org.json.JSONArray(headersJson);
            for (int i = 0; i < array.length(); i++) {
                org.json.JSONArray pair = array.getJSONArray(i);
                headers.add(new String[]{pair.getString(0), pair.getString(1)});
            }
            java.net.URL current = new java.net.URL(url);
            String currentMethod = method;
            byte[] currentBody = body;
            for (int redirects = 0; ; redirects++) {
                java.net.HttpURLConnection connection =
                        (java.net.HttpURLConnection) current.openConnection();
                int timeout = (int) Math.min(Math.max(timeoutMs, 1), Integer.MAX_VALUE);
                connection.setConnectTimeout(timeout);
                connection.setReadTimeout(timeout);
                connection.setInstanceFollowRedirects(false);
                connection.setRequestMethod(currentMethod);
                for (String[] header : headers) connection.setRequestProperty(header[0], header[1]);
                if (currentBody != null && currentBody.length > 0) {
                    connection.setDoOutput(true);
                    connection.setFixedLengthStreamingMode(currentBody.length);
                    try (java.io.OutputStream out = connection.getOutputStream()) {
                        out.write(currentBody);
                    }
                }
                int status = connection.getResponseCode();
                if ((status == 301 || status == 302 || status == 303 || status == 307 || status == 308)
                        && redirects < 10) {
                    String location = connection.getHeaderField("Location");
                    connection.disconnect();
                    if (location == null) return null;
                    java.net.URL next = new java.net.URL(current, location);
                    if ("https".equals(current.getProtocol()) && !"https".equals(next.getProtocol())) {
                        return null;
                    }
                    current = next;
                    if (status == 303) {
                        currentMethod = "GET";
                        currentBody = new byte[0];
                    }
                    continue;
                }
                java.io.InputStream in = status >= 400 ? connection.getErrorStream() : connection.getInputStream();
                java.io.ByteArrayOutputStream buffer = new java.io.ByteArrayOutputStream();
                if (in != null) {
                    byte[] chunk = new byte[16384];
                    int n;
                    while ((n = in.read(chunk)) > 0) buffer.write(chunk, 0, n);
                    in.close();
                }
                connection.disconnect();
                org.json.JSONObject envelope = new org.json.JSONObject();
                envelope.put("status", status);
                envelope.put("body", android.util.Base64.encodeToString(
                        buffer.toByteArray(), android.util.Base64.NO_WRAP));
                return envelope.toString();
            }
        } catch (Exception e) {
            Log.w(TAG, "httpFetch failed for " + url, e);
            return null;
        }
    }

    /** Absolute path of the staged static git executable in nativeLibraryDir. */
    public static String gitBin() {
        Activity a = activity.get();
        return a == null ? "" : a.getApplicationInfo().nativeLibraryDir + "/libgit.so";
    }

    /**
     * Writable directory containing a `git` symlink to the executable.
     * Executing a symlink resolves to nativeLibraryDir, where exec is allowed.
     */
    public static String gitBinDir() {
        Activity a = activity.get();
        if (a == null) return "";
        File dir = new File(a.getFilesDir(), "git-bin");
        if (!dir.exists() && !dir.mkdirs()) return "";
        File link = new File(dir, "git");
        try {
            if (link.exists() || java.nio.file.Files.isSymbolicLink(link.toPath())) {
                java.nio.file.Files.deleteIfExists(link.toPath());
            }
            java.nio.file.Files.createSymbolicLink(link.toPath(),
                    new java.io.File(gitBin()).toPath());
        } catch (Exception e) {
            Log.w(TAG, "cannot create git symlink", e);
            return "";
        }
        // fastfetch is staged the same way (libfastfetch.so in nativeLibraryDir);
        // a symlink in this PATH directory makes `fastfetch` work in the terminal.
        File fastfetch = new File(a.getApplicationInfo().nativeLibraryDir, "libfastfetch.so");
        if (fastfetch.isFile()) {
            File ffLink = new File(dir, "fastfetch");
            try {
                if (ffLink.exists() || java.nio.file.Files.isSymbolicLink(ffLink.toPath())) {
                    java.nio.file.Files.deleteIfExists(ffLink.toPath());
                }
                java.nio.file.Files.createSymbolicLink(ffLink.toPath(), fastfetch.toPath());
            } catch (Exception e) {
                Log.w(TAG, "cannot create fastfetch symlink", e);
            }
        }
        return dir.getAbsolutePath();
    }

    /** The system locale as a BCP 47 tag, e.g. `en-US`, `zh-Hant-HK`. */
    public static String systemLocale() {
        return java.util.Locale.getDefault().toLanguageTag();
    }

    // ---- Java -> Rust -------------------------------------------------------

    public static native void imeCommit(String text);
    public static native void imeComposition(String text, int composingStart, int composingLength);
    public static native void imeDelete(int before, int after);
    public static native void imeAction(int action);
    public static native void keyEvent(int action, int keyCode, int metaState, int unicodeChar);
    public static native void motionEvent(int action, int pointerId, float x, float y,
                                          float pressure, int source, long downTime);
    public static native void fileResult(int requestCode, String[] paths);
    public static native void clipboardChanged(String text);

    // ---- Rust -> Java -------------------------------------------------------

    /** Start the SAF open picker. requestCode is echoed back in fileResult. */
    public static void requestFile(int requestCode, boolean directory, boolean multiple) {
        requestPicker(requestCode, directory, multiple, false, null);
    }

    /** Start SAF's Save As (ACTION_CREATE_DOCUMENT) for a new path. */
    public static void requestSave(int requestCode, String suggestedName) {
        requestPicker(requestCode, false, false, true, suggestedName);
    }

    private static void requestPicker(int requestCode, boolean directory, boolean multiple,
                                      boolean forSave, String suggestedName) {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) {
                Log.w(TAG, "requestPicker: no activity attached");
                fileResult(requestCode, new String[0]);
                return;
            }
            Intent intent = new Intent(a, FilePickerActivity.class);
            intent.putExtra("requestCode", requestCode);
            intent.putExtra("directory", directory);
            intent.putExtra("multiple", multiple);
            intent.putExtra("forSave", forSave);
            intent.putExtra("suggestedName", suggestedName);
            a.startActivity(intent);
        });
    }

    public static void showIme(int hints) {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) return;
            InputMethodManager imm = (InputMethodManager) a.getSystemService(Context.INPUT_METHOD_SERVICE);
            if (imm == null) return;
            // The NativeActivity window rarely has a focused view of its own
            // (taps go to the native surface, not an Android view), so fall
            // back to the IME-owned view. Without this, showSoftInput gets a
            // null focus and silently does nothing.
            View focus = a.getCurrentFocus();
            if (focus == null) focus = GpuiActivity.inputView();
            if (focus == null) return;
            focus.setFocusable(true);
            focus.setFocusableInTouchMode(true);
            focus.requestFocus();
            final View target = focus;
            // Temporary diagnostics for the missing-keyboard report.
            Log.i(TAG, "showIme: focus=" + target.getClass().getSimpleName()
                    + " focused=" + target.isFocused()
                    + " token=" + (target.getWindowToken() != null));
            boolean shown = imm.showSoftInput(target, InputMethodManager.SHOW_IMPLICIT);
            Log.i(TAG, "showIme: implicit result=" + shown);
            if (!shown) {
                // Some keyboards ignore an implicit request when no hardware
                // keyboard state changed; force it on a retry.
                target.postDelayed(() -> {
                    boolean forced = imm.showSoftInput(target, InputMethodManager.SHOW_FORCED);
                    Log.i(TAG, "showIme: forced result=" + forced);
                }, 100);
            }
        });
    }

    public static void hideIme() {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) return;
            InputMethodManager imm = (InputMethodManager) a.getSystemService(Context.INPUT_METHOD_SERVICE);
            View focus = a.getCurrentFocus();
            if (focus == null) focus = GpuiActivity.inputView();
            if (imm != null && focus != null) imm.hideSoftInputFromWindow(focus.getWindowToken(), 0);
        });
    }

    public static void setClipboard(String text) {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) return;
            ClipboardManager cm = (ClipboardManager) a.getSystemService(Context.CLIPBOARD_SERVICE);
            if (cm != null) cm.setPrimaryClip(ClipData.newPlainText("rscode", text));
        });
    }

    public static void openUrl(String url) {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) return;
            try {
                a.startActivity(new Intent(Intent.ACTION_VIEW, Uri.parse(url)));
            } catch (Exception e) {
                Log.w(TAG, "openUrl failed", e);
            }
        });
    }

    /** Returns the app-private files directory; native calls this on its own thread. */
    public static String filesDir() {
        Activity a = activity.get();
        return a == null ? "" : a.getFilesDir().getAbsolutePath();
    }

    /** Returns the app-private cache directory (used as TMPDIR by the exthost). */
    public static String cacheDir() {
        Activity a = activity.get();
        return a == null ? "" : a.getCacheDir().getAbsolutePath();
    }

    /**
     * Returns the directory Android extracts native libraries to. This is the
     * only app-owned location where exec is permitted, so the bundled Node
     * launcher lives here as libnode_bin.so.
     */
    public static String nativeLibraryDir() {
        Activity a = activity.get();
        return a == null ? "" : a.getApplicationInfo().nativeLibraryDir;
    }

    /**
     * Extracts the VS Code tree and extension host staged under assets/ into
     * the app-private files dir, once, and returns the app root path. The
     * native side calls this before starting GPUI so RSCODE_APP_ROOT is valid.
     */
    public static String prepareAppRoot() {
        final Activity a = activity.get();
        if (a == null) return "";
        final File root = new File(a.getFilesDir(), "app-root");
        final File marker = new File(root, ".rscode-ready-12");
        if (!root.exists() && !root.mkdirs()) return "";
        // The webview host page (src/vs/workbench/contrib/webview/browser/pre in
        // the VS Code checkout) is three small files. Copy it on every launch
        // rather than behind the marker, so installs that already extracted the
        // big archives pick it up without a full re-extraction.
        try {
            String[] pre = a.getAssets().list("webview-pre");
            if (pre != null) {
                File preDir = new File(root, "src/vs/workbench/contrib/webview/browser/pre");
                for (String name : pre) {
                    copyAssetFile(a, "webview-pre/" + name, new File(preDir, name));
                }
            }
        } catch (Exception e) {
            Log.e(TAG, "cannot copy webview host page", e);
        }
        if (!marker.exists()) {
            try {
                // Only what startup reads must be ready before GPUI begins.
                // Expanding 470 MB here caused an ANR on first launch.
                // The workbench scans this folder during startup; make it
                // exist now and let the background thread fill it later.
                new File(root, "extensions").mkdirs();
                // A window cannot be created without a color theme, so the
                // small theme subset is extracted before GPUI starts.
                unzipAsset(a, "themes.zip", new File(root, "extensions"));
                unzipAsset(a, "codicons.zip", new File(root, "node_modules"));
                for (String name : new String[]{"product.json", "package.json"}) {
                    try (java.io.InputStream in = a.getAssets().open(name);
                         java.io.OutputStream out = new java.io.FileOutputStream(new File(root, name))) {
                        byte[] buf = new byte[16384];
                        int n;
                        while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
                    }
                }
                new Thread(() -> extractAppAssets(a, root, marker), "rscode-assets").start();
            } catch (Exception e) {
                Log.e(TAG, "cannot prepare app root", e);
                return "";
            }
        }
        return root.getAbsolutePath();
    }

    /** Background first-launch extraction. Safe to re-run after an interrupted launch. */
    private static void extractAppAssets(Activity a, File root, File marker) {
        // Step 1: built-in extensions (themes, languages, basic features).
        try {
            unzipAsset(a, "extensions.zip", new File(root, "extensions"));
            Log.i(TAG, "extensions ready");
            unzipAsset(a, "exthost.zip", new File(root, "out-exthost"));
            Log.i(TAG, "extension host bundle ready");
            unzipAsset(a, "node_modules.zip", new File(root, "node_modules"));
            unzipAsset(a, "git.zip", new File(root, "git"));
            // Desktop native addons have no Android build in node_modules.zip
            // and their entry points load a .node binding at require time,
            // which would abort the extension host. Replace each entry point
            // with a soft-failing JS shim shipped under assets/shims/.
            // node-pty's package "main" is lib/index.js, not index.js.
            String[][] shims = {
                {"spdlog-shim.js", "node_modules/@vscode/spdlog/index.js"},
                {"shims/native-watchdog.js", "node_modules/@vscode/native-watchdog/index.js"},
                {"shims/node-pty.js", "node_modules/node-pty/lib/index.js"},
                {"shims/parcel-watcher.js", "node_modules/@parcel/watcher/index.js"},
                {"shims/keytar.js", "node_modules/keytar/index.js"},
                {"shims/native-keymap.js", "node_modules/native-keymap/index.js"},
                {"shims/policy-watcher.js", "node_modules/@vscode/policy-watcher/index.js"},
                {"shims/sqlite3.js", "node_modules/@vscode/sqlite3/index.js"},
            };
            for (String[] shim : shims) {
                copyAssetFile(a, shim[0], new File(root, shim[1]));
            }
            Log.i(TAG, "node modules ready");
            marker.createNewFile();
            Log.i(TAG, "app assets ready in " + root);
        } catch (Exception e) {
            Log.e(TAG, "cannot extract extensions", e);
        }
    }

    /** Copies one asset file onto dest, creating parent directories as needed. */
    private static void copyAssetFile(Activity a, String assetPath, File dest) throws Exception {
        if (dest.getParentFile() != null) dest.getParentFile().mkdirs();
        try (java.io.InputStream in = a.getAssets().open(assetPath);
             java.io.OutputStream out = new java.io.FileOutputStream(dest)) {
            byte[] buf = new byte[4096];
            int n;
            while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
        }
    }

    private static void unzipAsset(Activity a, String name, File target) throws Exception {
        if (!target.exists() && !target.mkdirs()) {
            throw new java.io.IOException("cannot create " + target);
        }
        try (java.util.zip.ZipInputStream in = new java.util.zip.ZipInputStream(a.getAssets().open(name))) {
            java.util.zip.ZipEntry entry;
            byte[] buf = new byte[16384];
            while ((entry = in.getNextEntry()) != null) {
                File out = new File(target, entry.getName());
                File parent = out.getParentFile();
                if (parent != null) parent.mkdirs();
                if (entry.isDirectory()) continue;
                int unixMode = 0;
                try {
                    java.lang.reflect.Method method =
                            java.util.zip.ZipEntry.class.getMethod("getUnixMode");
                    unixMode = ((Integer) method.invoke(entry)) & 0170000;
                } catch (Exception ignored) {
                    // Some Android runtimes hide getUnixMode; use the
                    // helper-tree heuristic below instead.
                }
                boolean symlink = unixMode == 0120000
                        || (entry.getName().startsWith("libexec/git-core/")
                            && entry.getSize() >= 0 && entry.getSize() < 256);
                if (symlink) {
                    // Git's helper programs are symlinks back to the binary;
                    // writing them as text files would break every subcommand.
                    java.io.ByteArrayOutputStream linkBytes = new java.io.ByteArrayOutputStream();
                    byte[] linkBuf = new byte[4096];
                    int linkLen;
                    while ((linkLen = in.read(linkBuf)) > 0) linkBytes.write(linkBuf, 0, linkLen);
                    String linkTo = linkBytes.toString("UTF-8");
                    java.nio.file.Path linkPath = out.toPath();
                    if (java.nio.file.Files.exists(linkPath)
                            || java.nio.file.Files.isSymbolicLink(linkPath)) {
                        java.nio.file.Files.deleteIfExists(linkPath);
                    }
                    java.nio.file.Files.createSymbolicLink(linkPath,
                            new java.io.File(linkTo).toPath());
                    continue;
                }
                try (java.io.OutputStream os = new java.io.FileOutputStream(out)) {
                    int n;
                    while ((n = in.read(buf)) > 0) os.write(buf, 0, n);
                }
            }
        }
    }

    private static void extractAssets(Activity a, String prefix, File target) throws Exception {
        String[] entries = a.getAssets().list(prefix);
        if (entries == null) return;
        if (!target.exists() && !target.mkdirs()) {
            throw new java.io.IOException("cannot create " + target);
        }
        for (String name : entries) {
            String path = prefix.isEmpty() ? name : prefix + "/" + name;
            // Zip archives are expanded separately, not copied as raw files.
            if (path.endsWith(".zip")) continue;
            String[] children = a.getAssets().list(path);
            if (children != null && children.length > 0) {
                extractAssets(a, path, new File(target, name));
            } else {
                File out = new File(target, name);
                File parent = out.getParentFile();
                if (parent != null) parent.mkdirs();
                try (java.io.InputStream in = a.getAssets().open(path);
                     java.io.OutputStream os = new java.io.FileOutputStream(out)) {
                    byte[] buf = new byte[16384];
                    int n;
                    while ((n = in.read(buf)) > 0) os.write(buf, 0, n);
                }
            }
        }
    }
}
