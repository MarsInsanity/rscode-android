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
            UI.postDelayed(this, 1000);
        }
    };

    /** Called by FilePickerActivity when a Save As document was staged. */
    static void registerSaveTarget(String path, Uri uri) {
        synchronized (SAVE_TARGETS) {
            SAVE_TARGETS.put(path, uri);
            if (!saveSyncRunning) {
                saveSyncRunning = true;
                UI.post(SAVE_SYNC);
            }
        }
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
            View focus = a.getCurrentFocus();
            if (imm == null || focus == null) return;
            focus.setFocusable(true);
            focus.requestFocus();
            imm.showSoftInput(focus, hints);
        });
    }

    public static void hideIme() {
        UI.post(() -> {
            Activity a = activity.get();
            if (a == null) return;
            InputMethodManager imm = (InputMethodManager) a.getSystemService(Context.INPUT_METHOD_SERVICE);
            View focus = a.getCurrentFocus();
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
        final File marker = new File(root, ".rscode-ready-5");
        if (!root.exists() && !root.mkdirs()) return "";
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
            // The spdlog addon is built for desktop only; replace its entry
            // point with a no-op JS shim shipped as an asset.
            File spdlog = new File(root, "node_modules/@vscode/spdlog/index.js");
            if (spdlog.getParentFile() != null) spdlog.getParentFile().mkdirs();
            try (java.io.InputStream in = a.getAssets().open("spdlog-shim.js");
                 java.io.OutputStream out = new java.io.FileOutputStream(spdlog)) {
                byte[] buf = new byte[4096];
                int n;
                while ((n = in.read(buf)) > 0) out.write(buf, 0, n);
            }
            Log.i(TAG, "node modules ready");
        } catch (Exception e) {
            Log.e(TAG, "cannot extract extensions", e);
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
