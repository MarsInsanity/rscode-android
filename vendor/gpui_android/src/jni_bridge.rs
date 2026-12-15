//! JNI bridge to `com.rscode.android.GpuiBridge` (in `android/app`).
//!
//! The Java host owns the activity, the SAF pickers and the IME view. This
//! module is the only place that talks to it, in both directions:
//!
//! * Rust → Java statics: `requestFile`, `requestSave`, `showIme`, `hideIme`,
//!   `setClipboard`, `openUrl`, `filesDir`, `prepareAppRoot`.
//! * Java → Rust `native` methods: `imeCommit`, `imeComposition`, `imeDelete`,
//!   `imeAction`, `keyEvent`, `motionEvent`, `fileResult`, `clipboardChanged`.
//!
//! The clipboard *read* goes straight to the activity's `ClipboardManager`
//! because the Java class has no getter; `clipboardChanged` keeps a cache for
//! when the manager is unavailable.
//!
//! Failure policy: the bridge is optional. If the class is missing (unit tests,
//! a stripped host) each entry point returns `None`/`Err` and the platform falls
//! back to an in-process value or a clear error. Nothing panics across FFI.

use std::{
    ffi::c_void,
    sync::atomic::{AtomicPtr, Ordering},
};

use anyhow::bail;
use jni::{
    objects::{JClass, JObject, JObjectArray, JString, JValue},
    sys::{jboolean, jfloat, jint, jlong},
    JNIEnv, JavaVM,
};
use log::debug;

/// Fully qualified class name, in JNI form.
const BRIDGE_CLASS: &str = "com/rscode/android/GpuiBridge";

/// Physical-pixel window insets, derived from the activity's content rect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct InsetsPx {
    pub(crate) left: i32,
    pub(crate) top: i32,
    pub(crate) right: i32,
    pub(crate) bottom: i32,
    pub(crate) ime_bottom: i32,
}

pub(crate) struct JniBridge {
    vm: JavaVM,
    /// Global reference to the `Activity`, owned by `android-activity`.
    activity: AtomicPtr<c_void>,
}

impl JniBridge {
    /// # Safety
    ///
    /// `vm` and `activity` must come from a live `AndroidApp` and stay valid for
    /// the process lifetime.
    pub(crate) unsafe fn new(vm: *mut c_void, activity: *mut c_void) -> anyhow::Result<Self> {
        if vm.is_null() || activity.is_null() {
            bail!("gpui_android: JVM/activity pointers were null");
        }
        // SAFETY: the caller guarantees `vm` is a live `JavaVM`.
        let vm = unsafe { JavaVM::from_raw(vm.cast()) }?;
        Ok(Self {
            vm,
            activity: AtomicPtr::new(activity),
        })
    }

    fn activity<'local>(&self, _env: &mut JNIEnv<'local>) -> JObject<'local> {
        // SAFETY: the runtime's global reference outlives the process; we only
        // borrow it for the duration of a JNI call.
        unsafe { JObject::from_raw(self.activity.load(Ordering::Relaxed).cast()) }
    }

    fn class<'local>(&self, env: &mut JNIEnv<'local>) -> anyhow::Result<JClass<'local>> {
        // `find_class` from an attached native thread uses the bootstrap
        // classloader and cannot see app classes. Load through the Activity's
        // classloader instead, which is the one that loaded GpuiBridge.
        let activity = self.activity(env);
        let activity_class = env.get_object_class(activity)?;
        let loader = env.call_method(activity_class, "getClassLoader", "()Ljava/lang/ClassLoader;", &[])?.l()?;
        let name = env.new_string("com.rscode.android.GpuiBridge")?;
        let loaded = env.call_method(loader, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;", &[(&name).into()])?.l()?;
        Ok(JClass::from(loaded))
    }

    // ---- clipboard -------------------------------------------------------

    pub(crate) fn clipboard_text(&self) -> Option<String> {
        self.try_clipboard_text().unwrap_or_else(|error| {
            debug!("gpui_android: clipboard read failed: {error:#}");
            None
        })
    }

    fn try_clipboard_text(&self) -> anyhow::Result<Option<String>> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<Option<String>> {
            let activity = self.activity(env);
            let service_name = string_obj(env, "clipboard")?;
            let manager = env
                .call_method(
                    &activity,
                    "getSystemService",
                    "(Ljava/lang/String;)Ljava/lang/Object;",
                    &[JValue::Object(&service_name)],
                )?
                .l()?;
            if manager.is_null() {
                return Ok(None);
            }
            let clip = env
                .call_method(
                    &manager,
                    "getPrimaryClip",
                    "()Landroid/content/ClipData;",
                    &[],
                )?
                .l()?;
            if clip.is_null() {
                return Ok(None);
            }
            let item = env
                .call_method(
                    &clip,
                    "getItemAt",
                    "(I)Landroid/content/ClipData$Item;",
                    &[JValue::Int(0)],
                )?
                .l()?;
            if item.is_null() {
                return Ok(None);
            }
            let text = env
                .call_method(
                    &item,
                    "coerceToText",
                    "(Landroid/content/Context;)Ljava/lang/CharSequence;",
                    &[JValue::Object(&activity)],
                )?
                .l()?;
            if text.is_null() {
                return Ok(None);
            }
            let string = env
                .call_static_method(
                    "java/lang/String",
                    "valueOf",
                    "(Ljava/lang/Object;)Ljava/lang/String;",
                    &[JValue::Object(&text)],
                )?
                .l()?;
            if string.is_null() {
                return Ok(None);
            }
            Ok(Some(native_string(env, string)?))
        })();
        clear_exception(env);
        result
    }

    pub(crate) fn set_clipboard(&self, text: &str) {
        if let Err(error) = self.try_set_clipboard(text) {
            debug!("gpui_android: clip board write failed: {error:#}");
        }
    }

    fn try_set_clipboard(&self, text: &str) -> anyhow::Result<()> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<()> {
            let class = self.class(env)?;
            let text = string_obj(env, text)?;
            env.call_static_method(
                &class,
                "setClipboard",
                "(Ljava/lang/String;)V",
                &[JValue::Object(&text)],
            )?;
            Ok(())
        })();
        clear_exception(env);
        result
    }

    // ---- intents ---------------------------------------------------------

    pub(crate) fn open_url(&self, url: &str) {
        if let Err(error) = self.try_static_with_string("openUrl", url) {
            debug!("gpui_android: open_url({url}) failed: {error:#}");
        }
    }

    fn try_static_with_string(&self, method: &str, value: &str) -> anyhow::Result<()> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<()> {
            let class = self.class(env)?;
            let value = string_obj(env, value)?;
            env.call_static_method(
                &class,
                method,
                "(Ljava/lang/String;)V",
                &[JValue::Object(&value)],
            )?;
            Ok(())
        })();
        clear_exception(env);
        result
    }

    // ---- file pickers ----------------------------------------------------

    pub(crate) fn request_file(
        &self,
        request_code: i32,
        directory: bool,
        multiple: bool,
    ) -> anyhow::Result<()> {
        self.call_picker(
            "requestFile",
            "(IZZ)V",
            request_code,
            directory,
            multiple,
            None,
        )
    }

    pub(crate) fn request_save(
        &self,
        request_code: i32,
        suggested_name: &str,
    ) -> anyhow::Result<()> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<()> {
            let class = self.class(env)?;
            let name = string_obj(env, suggested_name)?;
            env.call_static_method(
                &class,
                "requestSave",
                "(ILjava/lang/String;)V",
                &[JValue::Int(request_code), JValue::Object(&name)],
            )?;
            Ok(())
        })();
        clear_exception(env);
        result
    }

    fn call_picker(
        &self,
        method: &str,
        signature: &str,
        request_code: i32,
        directory: bool,
        multiple: bool,
        _unused: Option<&str>,
    ) -> anyhow::Result<()> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<()> {
            let class = self.class(env)?;
            env.call_static_method(
                &class,
                method,
                signature,
                &[
                    JValue::Int(request_code),
                    JValue::Bool(directory as u8),
                    JValue::Bool(multiple as u8),
                ],
            )?;
            Ok(())
        })();
        clear_exception(env);
        result
    }

    // ---- startup paths and IME ------------------------------------------

    /// The Java host's BCP 47 system locale, or `None` when the host predates it.
    pub(crate) fn system_locale(&self) -> Option<String> {
        self.static_string("systemLocale")
            .filter(|locale| !locale.is_empty())
    }

    pub(crate) fn git_bin(&self) -> Option<String> {
        self.static_string("gitBin").filter(|path| !path.is_empty())
    }

    pub(crate) fn git_bin_dir(&self) -> Option<String> {
        self.static_string("gitBinDir").filter(|path| !path.is_empty())
    }

    fn static_string(&self, method: &str) -> Option<String> {
        let mut guard = self.vm.attach_current_thread().ok()?;
        let env = &mut *guard;
        let result = (|| -> anyhow::Result<String> {
            let class = self.class(env)?;
            let value = env
                .call_static_method(&class, method, "()Ljava/lang/String;", &[])?
                .l()?;
            if value.is_null() {
                bail!("{method} returned null");
            }
            native_string(env, value)
        })();
        clear_exception(env);
        result.ok()
    }

    /// The app-private files directory, or `None` when the bridge is missing.
    pub(crate) fn files_dir(&self) -> Option<String> {
        self.static_string("filesDir")
    }

    /// The app-private cache directory (the extension host's socket and
    /// temporary files live here).
    pub(crate) fn cache_dir(&self) -> Option<String> {
        self.static_string("cacheDir")
    }

    /// Extracts bundled assets once and returns the app root.
    pub(crate) fn prepare_app_root(&self) -> Option<String> {
        self.static_string("prepareAppRoot")
    }

    /// The only app-owned directory where executables may run.
    pub(crate) fn native_library_dir(&self) -> Option<String> {
        self.static_string("nativeLibraryDir")
    }

    pub(crate) fn show_ime(&self, hints: i32) {
        let Ok(mut guard) = self.vm.attach_current_thread() else {
            return;
        };
        let env = &mut *guard;
        if let Ok(class) = self.class(env) {
            let _ = env.call_static_method(&class, "showIme", "(I)V", &[JValue::Int(hints)]);
        }
        clear_exception(env);
    }

    pub(crate) fn hide_ime(&self) {
        let Ok(mut guard) = self.vm.attach_current_thread() else {
            return;
        };
        let env = &mut *guard;
        if let Ok(class) = self.class(env) {
            let _ = env.call_static_method(&class, "hideIme", "()V", &[]);
        }
        clear_exception(env);
    }

    // ---- misc ------------------------------------------------------------

    pub(crate) fn set_keep_screen_on(&self, on: bool) {
        if let Err(error) = self.try_set_keep_screen_on(on) {
            debug!("gpui_android: keep-screen-on({on}) failed: {error:#}");
        }
    }

    fn try_set_keep_screen_on(&self, on: bool) -> anyhow::Result<()> {
        let mut guard = self.vm.attach_current_thread()?;
        let env = &mut *guard;
        let class = self.class(env)?;
        // Window flags must be changed on the Android UI thread. The Java
        // helper posts there; calling Window directly from this (native) thread
        // would race the Activity and can throw CalledFromWrongThreadException.
        let result = env.call_static_method(
            &class,
            "setKeepScreenOn",
            "(Z)V",
            &[JValue::Bool(on.into())],
        );
        clear_exception(env);
        result?;
        Ok(())
    }

    /// Finishes the activity, for the platform's back/quit fallback.
    pub(crate) fn finish_activity(&self) {
        let Ok(mut guard) = self.vm.attach_current_thread() else {
            return;
        };
        let env = &mut *guard;
        if let Ok(class) = self.class(env) {
            let _ = env.call_static_method(&class, "finishActivity", "()V", &[]);
        }
        clear_exception(env);
    }
}

fn string_obj<'local>(env: &mut JNIEnv<'local>, value: &str) -> anyhow::Result<JObject<'local>> {
    Ok(JObject::from(env.new_string(value)?))
}

fn native_string(env: &mut JNIEnv<'_>, value: JObject<'_>) -> anyhow::Result<String> {
    let value = JString::from(value);
    let value = env.get_string(&value)?;
    Ok(value.into())
}

fn clear_exception(env: &mut JNIEnv<'_>) {
    if env.exception_check().unwrap_or(false) {
        let _ = env.exception_describe();
        let _ = env.exception_clear();
    }
}

// ---------------------------------------------------------------------------
// Native methods called from Java (com.rscode.android.GpuiBridge).
//
// Every entry point parses its arguments, posts to the thread-safe queue in
// `runtime`, and returns. Panicking across the JNI boundary aborts the process.
// ---------------------------------------------------------------------------

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_imeCommit(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    let Ok(text) = env.get_string(&text) else {
        return;
    };
    let text: String = text.into();
    crate::runtime::post_ime(crate::runtime::ImeEvent::Commit(text));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_imeComposition(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
    composing_start: jint,
    composing_length: jint,
) {
    let Ok(text) = env.get_string(&text) else {
        return;
    };
    let text: String = text.into();
    crate::runtime::post_ime(crate::runtime::ImeEvent::SetComposing {
        text,
        start: composing_start,
        end: composing_start.saturating_add(composing_length),
    });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_imeDelete(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    before: jint,
    after: jint,
) {
    crate::runtime::post_ime(crate::runtime::ImeEvent::DeleteSurrounding { before, after });
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_imeAction(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    action: jint,
) {
    crate::runtime::post_ime(crate::runtime::ImeEvent::EditorAction(action));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_keyEvent(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    action: jint,
    key_code: jint,
    meta_state: jint,
    unicode_char: jint,
) {
    crate::runtime::post_java_key(action, key_code, meta_state, unicode_char);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_motionEvent(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
    action: jint,
    pointer_id: jint,
    x: jfloat,
    y: jfloat,
    pressure: jfloat,
    source: jint,
    down_time: jlong,
) {
    crate::runtime::post_java_motion(action, pointer_id, x, y, pressure, source, down_time);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_fileResult(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    request_code: jint,
    paths: JObjectArray<'_>,
) {
    let length = env.get_array_length(&paths).unwrap_or(0).max(0);
    let mut result = Vec::with_capacity(length as usize);
    for index in 0..length {
        let Ok(element) = env.get_object_array_element(&paths, index) else {
            continue;
        };
        if element.is_null() {
            continue;
        }
        let Ok(path) = native_string(&mut env, element) else {
            continue;
        };
        result.push(path);
    }
    crate::runtime::resolve_path_picker(request_code, result);
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_clipboardChanged(
    mut env: JNIEnv<'_>,
    _class: JClass<'_>,
    text: JString<'_>,
) {
    if let Ok(text) = env.get_string(&text) {
        let text: String = text.into();
        crate::runtime::cache_clipboard(text);
    }
}

/// Back/quit requested by the platform (no Java-side query exists in the
/// current bridge, so this is exported for hosts that want it).
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_rscode_android_GpuiBridge_backPressed(
    _env: JNIEnv<'_>,
    _class: JClass<'_>,
) -> jboolean {
    crate::runtime::post_back();
    crate::runtime::back_enabled() as jboolean
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_class_name_matches_the_java_host() {
        assert_eq!(BRIDGE_CLASS, "com/rscode/android/GpuiBridge");
    }
}
