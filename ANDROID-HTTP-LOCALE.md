# Android HTTP + locale (patch 0012)

Patch `patches/rscode/0012-android-http-locale.patch` stacks after 0001–0011 and closes two gaps the review found:
`native/crates/exthost/src/request/android.rs` (was an unconditional bail) and the `nls::os_locale` stub
(was `en-US`), both without touching desktop behaviour.

## What the patch does

- HTTP: `exthost::request::send` on Android now calls the Java host's `GpuiBridge.httpFetch` static
  (HttpURLConnection, which applies the system proxy and trust store) through JNI. The VM handle comes from the
  android-activity runtime's global `ndk_context` (`android-activity 0.6` initialises it before `android_main`),
  following the class-loader pattern of `vendor/gpui_android/src/jni_bridge.rs`, so no vendor change is needed.
  New deps for the `exthost` Android target only: `jni = "0.21"` and `ndk-context = "0.1"` — both already in
  `native/Cargo.lock` via `gpui_android`, so the lock gains edges but no new packages.
- Behaviour: header validation mirrors Linux (`\r`, `\n`, `\0` refused); `Proxy-Authorization` is forwarded as a
  header when set. An explicit `http.proxy` (non-empty session-proxy rules) is still a clear error — the Java
  stack owns the system proxy and `httpFetch` takes no proxy argument yet. Until the Java host implements
  `httpFetch`, every request fails with an error naming it (plus `logcat` for transport details).
- Locale: Android `os_locale()` first reads `RSCODE_LOCALE` (normalised `_` → `-`, blank ignored), then falls
  back to the existing `LC_*`/`LANG` chain. Nothing publishes `RSCODE_LOCALE` yet (see below), so behaviour is
  unchanged until the vendor bridge lands — then device language flows into `user_locale` with no further Rust change.

## Work left for the lead

1. Java (`android/app/src/main/java/com/rscode/android/GpuiBridge.java`): add the two statics below. `httpFetch`
   runs on the native calling thread — do **not** post it to the UI handler like the other helpers.
2. Vendor (`vendor/gpui_android/src/jni_bridge.rs` + `runtime.rs`): add a `system_locale()` accessor via the
   existing `static_string` helper and publish it as `RSCODE_LOCALE` in `init_storage_paths` (same pattern as
   `RSCODE_HOME`). No `app`/`exthost` change needed after that.
3. Rebuild, then verify on device: a marketplace query / extension install, and UI language after switching the
   device locale. `Cargo.lock` updates itself with the two new edges on the next lock write.
4. Follow-ups (not in this patch): forward explicit `http.proxy` + `no_proxy` bypass rules through `httpFetch`;
   optionally move the exthost JNI call onto a vendor helper once one exists.

### Java reference (paste-ready sketch)

```java
/** Synchronous HTTPS-capable fetch for native code; runs on the calling thread, never the UI thread. */
public static String httpFetch(String url, String method, String headersJson, byte[] body, long timeoutMs) {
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
            java.net.HttpURLConnection connection = (java.net.HttpURLConnection) current.openConnection();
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
            if ((status == 301 || status == 302 || status == 303 || status == 307 || status == 308) && redirects < 10) {
                String location = connection.getHeaderField("Location");
                connection.disconnect();
                if (location == null) return null;
                java.net.URL next = new java.net.URL(current, location);
                // requestService.ts never downgrades an https request to http on redirect.
                if (current.getProtocol().equals("https") && !next.getProtocol().equals("https")) return null;
                current = next;
                if (status == 303) { currentMethod = "GET"; currentBody = new byte[0]; }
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
            envelope.put("body", android.util.Base64.encodeToString(buffer.toByteArray(), android.util.Base64.NO_WRAP));
            return envelope.toString();
        }
    } catch (Exception e) {
        android.util.Log.w(TAG, "httpFetch failed for " + url, e);
        return null;
    }
}

/** The system locale as a BCP 47 tag, e.g. `en-US`, `zh-Hant-HK`. */
public static String systemLocale() {
    return java.util.Locale.getDefault().toLanguageTag();
}
```

Contract the Rust side expects: `httpFetch(url, method, headersJson, body, timeoutMs) -> String|null`,
`headersJson` is `[["Name","value"],...]`, return is `{"status":200,"body":"<base64 NO_WRAP>"}` or `null` on any
transport failure. Do not set `Accept-Encoding` manually — `HttpURLConnection` then transparently decodes gzip,
which the Rust side (like curl `--compressed`) expects.

### Vendor reference

```rust
/// The Java host's BCP 47 system locale, or `None` when the host predates it.
pub(crate) fn system_locale(&self) -> Option<String> {
    self.static_string("systemLocale").filter(|locale| !locale.is_empty())
}
```

```rust
// in init_storage_paths(), beside RSCODE_HOME:
if let Some(locale) = bridge().and_then(|bridge| bridge.system_locale()).filter(|locale| !locale.is_empty()) {
    set_env("RSCODE_LOCALE", &locale);
}
```

## Manifest note (no patch)

`android/app/src/main/AndroidManifest.xml` has no `enableOnBackInvokedCallback` handling. With `targetSdk 35`
this only matters on API 33+: adding `android:enableOnBackInvokedCallback="true"` on `<application>` opts into
predictive-back animations (ignored on older releases). The current path (`GpuiBridge.backPressed` →
`runtime::post_back`/`back_enabled`) keeps working either way; after opting in, verify back behaviour on an
API 33+ device, since dispatch timing changes. Left for the lead — manifest edits are outside this patch's scope,
and the one-line attribute is trivial to add with the Java/vendor change.

## Verification

- `patch -p1 --dry-run` of `0012-android-http-locale.patch` against pristine post-0011 copies of the four files:
  all four check, exit 0, no offsets; applied result is byte-identical to the intended files; reverse dry-run clean.
- New `android.rs` compiled as-is (byte copy) in a scratch crate with the locked dep versions
  (`anyhow 1.0.105`, `serde_json 1.0.157`, `base64 0.22.1`, `jni 0.21.1`, `ndk-context 0.1.1`):
  `cargo test --offline` gives 4 passed, 0 failed; `cargo check --offline --target aarch64-linux-android` is clean.
- Patched `nls.rs` parses (rustfmt reports only pre-existing style-version diffs; new lines match file style).
- Patch file is LF-only, ASCII-only.

Unverified: on-device behaviour (no Java helper or vendor wiring exists yet, so `send` errors by design and
`RSCODE_LOCALE` is unset); the existing `request.rs` network tests still require a host or a full app process;
no in-tree `cargo check` was run (the patch is not applied to the shared `source/rscode` tree, per constraints —
the scratch-crate check above stands in for it).
