//! JNI bridge exposing `wizard-emu` and `wizard-fw` to the Android Kotlin UI.

pub mod engine;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::slice;

use jni::JNIEnv;
use jni::objects::{JByteBuffer, JClass, JIntArray, JString};
use jni::sys::{JNI_FALSE, JNI_TRUE, jboolean, jfloat, jint, jlong, jstring};

use crate::engine::engine;

fn read_jstring(env: &mut JNIEnv<'_>, value: &JString<'_>) -> String {
    if value.is_null() {
        return String::new();
    }
    env.get_string(value)
        .map(String::from)
        .unwrap_or_default()
}

fn to_jstring(env: &JNIEnv<'_>, value: &str) -> jstring {
    env.new_string(value)
        .map(JString::into_raw)
        .unwrap_or(std::ptr::null_mut())
}

fn error_json(message: &str) -> String {
    serde_json::json!({
        "ok": false,
        "error": message,
    })
    .to_string()
}

fn catch_string<F: FnOnce() -> String>(fallback: &str, f: F) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|_| fallback.to_string())
}

fn catch_unit<F: FnOnce()>(f: F) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeInit<'local>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    native_lib_dir: JString<'local>,
    files_dir: JString<'local>,
    cache_dir: JString<'local>,
) -> jstring {
    let lib_dir = read_jstring(&mut env, &native_lib_dir);
    let data_dir = read_jstring(&mut env, &files_dir);
    let cache_dir = read_jstring(&mut env, &cache_dir);
    let out = catch_string(r#"{"error":"nativeInit panicked"}"#, || {
        engine().init(&lib_dir, &data_dir, &cache_dir)
    });
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeGetSnapshotJson<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let out = catch_string(r#"{"error":"nativeGetSnapshotJson panicked"}"#, || {
        engine().snapshot_json()
    });
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeRescanLibrary<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) -> jstring {
    let out = catch_string(r#"{"error":"nativeRescanLibrary panicked"}"#, || {
        engine().rescan_library()
    });
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeImportFirmware<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    file_path: JString<'local>,
) -> jstring {
    let path = read_jstring(&mut env, &file_path);
    let fallback =
        r#"{"ok":false,"message":"nativeImportFirmware panicked","firmwareIndex":-1}"#;
    let out = catch_string(fallback, || engine().import_firmware(&path));
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeSelectPreset<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    model: JString<'local>,
    display_mode: jint,
) {
    let model = read_jstring(&mut env, &model);
    catch_unit(|| engine().select_preset(&model, display_mode));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeBootRom<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    rom_dir: JString<'local>,
) -> jstring {
    let rom_dir = read_jstring(&mut env, &rom_dir);
    let fallback = error_json("nativeBootRom panicked");
    let out = catch_string(&fallback, || engine().boot_rom(&rom_dir));
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativePrepareAndBootFirmware<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    firmware_path: JString<'local>,
) -> jstring {
    let firmware_path = read_jstring(&mut env, &firmware_path);
    let fallback = error_json("nativePrepareAndBootFirmware panicked");
    let out = catch_string(&fallback, || {
        engine().prepare_and_boot_firmware(&firmware_path)
    });
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeStopVm<'local>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    catch_unit(|| engine().stop_vm());
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeWaitForFrame<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    last_count: jlong,
    timeout_ms: jint,
) -> jboolean {
    let last = last_count.max(0) as u64;
    let timeout = timeout_ms.max(0) as u32;
    let ready = catch_unwind(AssertUnwindSafe(|| engine().wait_for_frame(last, timeout)))
        .unwrap_or(false);
    if ready { JNI_TRUE } else { JNI_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativePollFrame<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    last_count: jlong,
    dst_buffer: JByteBuffer<'local>,
    out_meta: JIntArray<'local>,
) -> jlong {
    let last = last_count.max(0) as u64;
    let (ptr, cap) = if dst_buffer.is_null() {
        (std::ptr::null_mut(), 0usize)
    } else {
        match (
            env.get_direct_buffer_address(&dst_buffer),
            env.get_direct_buffer_capacity(&dst_buffer),
        ) {
            (Ok(addr), Ok(cap)) => (addr, cap),
            _ => (std::ptr::null_mut(), 0usize),
        }
    };

    let (result, meta) = catch_unwind(AssertUnwindSafe(|| {
        if !ptr.is_null() && cap > 0 {
            // SAFETY: JVM guarantees the direct ByteBuffer backing store is valid for `cap` bytes
            // for the duration of this JNI call; `dst_buffer` is not aliased by Rust code.
            let dst = unsafe { slice::from_raw_parts_mut(ptr, cap) };
            engine().poll_frame(last, dst)
        } else {
            let mut empty = [];
            engine().poll_frame(last, &mut empty)
        }
    }))
    .unwrap_or((0, [0, 0, 0, 0]));

    if !out_meta.is_null() {
        let _ = env.set_int_array_region(&out_meta, 0, &meta);
    }
    result as jlong
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeRenderStaticDisplay<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    display_mode: jint,
    preset_model: JString<'local>,
    width: jint,
    height: jint,
    dst_buffer: JByteBuffer<'local>,
) -> jboolean {
    if width <= 0 || height <= 0 || dst_buffer.is_null() {
        return JNI_FALSE;
    }
    let model = read_jstring(&mut env, &preset_model);
    let (Ok(ptr), Ok(cap)) = (
        env.get_direct_buffer_address(&dst_buffer),
        env.get_direct_buffer_capacity(&dst_buffer),
    ) else {
        return JNI_FALSE;
    };
    if ptr.is_null() || cap == 0 {
        return JNI_FALSE;
    }

    let ok = catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: JVM guarantees the direct ByteBuffer backing store is valid for `cap` bytes
        // for the duration of this JNI call; `dst_buffer` is not aliased by Rust code.
        let dst = unsafe { slice::from_raw_parts_mut(ptr, cap) };
        engine().render_static_display(display_mode, &model, width as u32, height as u32, dst)
    }))
    .unwrap_or(false);

    if ok { JNI_TRUE } else { JNI_FALSE }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeSendTouch<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
    nx: jfloat,
    ny: jfloat,
    pressed: jboolean,
) {
    catch_unit(|| engine().send_touch(nx, ny, pressed != JNI_FALSE));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeTapAndroidKey<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    key_name: JString<'local>,
) {
    let key = read_jstring(&mut env, &key_name);
    catch_unit(|| engine().tap_android_key(&key));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeSendAndroidKey<
    'local,
>(
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    key_name: JString<'local>,
    down: jboolean,
) {
    let key = read_jstring(&mut env, &key_name);
    catch_unit(|| engine().send_android_key(&key, down != JNI_FALSE));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativePollLogsJson<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    since_index: jint,
) -> jstring {
    let since = since_index.max(0) as usize;
    let out = catch_string(r#"{"nextIndex":0,"lines":[]}"#, || {
        engine().poll_logs_json(since)
    });
    to_jstring(&env, &out)
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_dev_theatlasteam_wizard_nativebridge_WizardNative_nativeClearLogs<
    'local,
>(
    _env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    catch_unit(|| engine().clear_logs());
}
