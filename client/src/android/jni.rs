//! The functions Java's `Native` class declares. Strings come back as "ok..." or "error: ..." text, so no exception ever crosses into Java, and a panic
//! in Rust becomes an "error: ..." text too (unwinding out of an `extern "system"` function would abort the app).
use super::{app_list, pair, panic_text, send, start, stats, status, stop, Input};
use crate::androidpads::Axes;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jboolean, jfloat, jint, jlong, jstring};
use jni::JNIEnv;
use ndk::native_window::NativeWindow;
use std::panic::{catch_unwind, AssertUnwindSafe};

fn text(env: &mut JNIEnv, s: &JString) -> String {
    env.get_string(s).map(Into::into).unwrap_or_default()
}

fn out(env: &mut JNIEnv, s: String) -> jstring {
    env.new_string(s).map(|j| j.into_raw()).unwrap_or(std::ptr::null_mut())
}

fn answer(r: crate::Result<String>) -> String {
    r.unwrap_or_else(|e| format!("error: {e}"))
}

/// Runs `f`; a panic is the answer "error: internal error: ...".
fn guarded(f: impl FnOnce() -> String) -> String {
    catch_unwind(AssertUnwindSafe(f)).unwrap_or_else(|p| format!("error: internal error: {}", panic_text(&p)))
}

/// For the entries that return nothing: a panic is dropped (the next status poll shows a stream that died).
fn quiet(f: impl FnOnce()) {
    let _ = catch_unwind(AssertUnwindSafe(f));
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_pair<'l>(mut env: JNIEnv<'l>, _: JClass<'l>, dir: JString<'l>, host: JString<'l>, pin: JString<'l>) -> jstring {
    let (dir, host, pin) = (text(&mut env, &dir), text(&mut env, &host), text(&mut env, &pin));
    let r = guarded(|| answer(pair(&dir, &host, &pin).map(|name| format!("ok: {name}"))));
    out(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_apps<'l>(mut env: JNIEnv<'l>, _: JClass<'l>, dir: JString<'l>, host: JString<'l>) -> jstring {
    let (dir, host) = (text(&mut env, &dir), text(&mut env, &host));
    let r = guarded(|| answer(app_list(&dir, &host)));
    out(&mut env, r)
}

/// "" when the session thread was started.
#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_start<'l>(mut env: JNIEnv<'l>, _: JClass<'l>, surface: JObject<'l>, dir: JString<'l>, host: JString<'l>, app: jlong, options: JString<'l>) -> jstring {
    let (dir, host, options) = (text(&mut env, &dir), text(&mut env, &host), text(&mut env, &options));
    let (raw_env, raw_surface) = (env.get_raw(), surface.as_raw());
    let r = guarded(|| {
        // SAFETY: `env` and `surface` are the live JNI environment and Surface of this call.
        let window = unsafe { NativeWindow::from_surface(raw_env.cast(), raw_surface.cast()) };
        answer(match window {
            Some(w) => u32::try_from(app).map_err(|_| "the app id is out of range".into()).and_then(|id| start(w, &dir, &host, id, &options)).map(|()| String::new()),
            None => Err("the video surface is not ready".into()),
        })
    });
    out(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_stop<'l>(_: JNIEnv<'l>, _: JClass<'l>) {
    quiet(stop);
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_status<'l>(mut env: JNIEnv<'l>, _: JClass<'l>) -> jstring {
    let r = guarded(status);
    out(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_stats<'l>(mut env: JNIEnv<'l>, _: JClass<'l>) -> jstring {
    let r = guarded(stats);
    out(&mut env, r)
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_key<'l>(_: JNIEnv<'l>, _: JClass<'l>, device: jint, code: jint, down: jboolean, from_pad: jboolean) {
    quiet(|| send(Input::Key { device, code, down: down != 0, from_pad: from_pad != 0 }));
}

/// The app goes to the background: keys, fingers and pads held on the host are let go.
#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_release<'l>(_: JNIEnv<'l>, _: JClass<'l>) {
    quiet(|| send(Input::Release));
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_touch<'l>(_: JNIEnv<'l>, _: JClass<'l>, id: jint, action: jint, x: jfloat, y: jfloat, pressure: jfloat, w: jint, h: jint) {
    quiet(|| send(Input::Touch { id: id as u32, action, x, y, pressure, size: (w, h) }));
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_axes<'l>(_: JNIEnv<'l>, _: JClass<'l>, device: jint, lx: jfloat, ly: jfloat, rx: jfloat, ry: jfloat, lt: jfloat, rt: jfloat, hat_x: jfloat, hat_y: jfloat) {
    quiet(|| send(Input::Axes { device, axes: Axes { lx, ly, rx, ry, lt, rt, hat_x, hat_y } }));
}

#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_padGone<'l>(_: JNIEnv<'l>, _: JClass<'l>, device: jint) {
    quiet(|| send(Input::PadGone(device)));
}

/// sensor 1 accelerometer (m/s^2), 2 gyroscope (rad/s), in the phone's own axes.
#[no_mangle]
pub extern "system" fn Java_com_solinear_client_solclient_Native_motion<'l>(_: JNIEnv<'l>, _: JClass<'l>, sensor: jint, x: jfloat, y: jfloat, z: jfloat) {
    quiet(|| send(Input::Motion { sensor: sensor as u8, v: [x, y, z] }));
}
