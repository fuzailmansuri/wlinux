//! wlinux composition root and JNI bridge: `org.wlinux.app.Native`
//! (contract: docs/ARCHITECTURE.md, "JNI surface"). Owned by B5.
//!
//! Every export runs inside `EnvUnowned::with_env`, which catches panics, so
//! no Rust panic ever unwinds into the JVM. Errors and panics are logged and
//! become a default value; only `init` throws (a RuntimeException).

mod keymap;
// 32-bit phones have only the .wasm apps.
#[cfg(target_pointer_width = "64")]
mod linux;
#[cfg(target_os = "android")]
mod render;
mod system;

use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use jni::errors::{LogErrorAndDefault, ThrowRuntimeExAndDefault};
use jni::objects::{JObject, JString};
use jni::sys::{jboolean, jfloat, jint};
use jni::{Env, EnvUnowned};
use wlx_api::{Compositor, Errno, InputEvent, Mode, ShellEvent};

pub use system::System;

static SYSTEM: OnceLock<System> = OnceLock::new();

#[cfg(target_os = "android")]
static RENDERER: Mutex<Option<render::Renderer>> = Mutex::new(None);

/// The system, once `Native.init` has succeeded.
fn sys() -> Option<&'static System> {
    SYSTEM.get()
}

/// Run a native method body; errors and panics are logged and become `T::default()`.
fn call<'a, T: Default + 'a>(
    env: &mut EnvUnowned<'a>,
    f: impl FnOnce(&mut Env<'a>) -> jni::errors::Result<T>,
) -> T {
    env.with_env(f).resolve::<LogErrorAndDefault>()
}

fn errno(e: Errno) -> jint {
    -(e as jint)
}

/// Kotlin passes sizes as Int; Android never sends negatives, guard anyway.
fn px(v: jint) -> u32 {
    v.max(0) as u32
}

// ---------------------------------------------------------------- lifecycle

/// Native.init's failure, thrown to Kotlin as a RuntimeException.
#[derive(Debug)]
struct InitError(String);

impl std::fmt::Display for InitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for InitError {}

impl From<jni::errors::Error> for InitError {
    fn from(e: jni::errors::Error) -> Self {
        InitError(e.to_string())
    }
}

static INIT: Mutex<()> = Mutex::new(());

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_init<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    rootfs: JString<'a>,
    cache_dir: JString<'a>,
) {
    env.with_env(|env| -> Result<(), InitError> {
        let _once = INIT.lock().unwrap_or_else(|e| e.into_inner());
        if SYSTEM.get().is_some() {
            return Ok(());
        }
        start_logging();
        let (rootfs, cache_dir) = (rootfs.try_to_string(env)?, cache_dir.try_to_string(env)?);
        log::info!("init: rootfs {rootfs}, cache {cache_dir}");
        let system = System::new(rootfs.into(), cache_dir.into()).map_err(|e| InitError(format!("{e:#}")))?;
        let _ = SYSTEM.set(system);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

/// Logs (and panics, with their location) go to logcat, where Settings >
/// Diagnostics reads them.
fn start_logging() {
    #[cfg(target_os = "android")]
    android_logger::init_once(
        android_logger::Config::default().with_tag("wlinux").with_max_level(log::LevelFilter::Info),
    );
    std::panic::set_hook(Box::new(|info| log::error!("panic: {info}")));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_surfaceCreated<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    surface: JObject<'a>,
    width: jint,
    height: jint,
    dpi: jint,
) {
    call(&mut env, |_env| {
        let Some(s) = sys() else {
            log::warn!("surfaceCreated before init: nothing drawn");
            return Ok(());
        };
        s.display.set_surface(px(width), px(height), px(dpi));
        #[cfg(target_os = "android")]
        {
            let mut renderer = RENDERER.lock().unwrap_or_else(|e| e.into_inner());
            *renderer = None; // a missed surfaceDestroyed: stop the old thread first
            // SAFETY: the JNIEnv and Surface reference of this native call.
            *renderer = unsafe {
                render::Renderer::start(_env.get_raw(), surface.as_raw(), s.display.clone(), px(width), px(height))
            };
        }
        #[cfg(not(target_os = "android"))]
        let _ = surface;
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_surfaceChanged<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    width: jint,
    height: jint,
    dpi: jint,
) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.display.set_surface(px(width), px(height), px(dpi));
        }
        #[cfg(target_os = "android")]
        if let Some(r) = RENDERER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            r.resize(px(width), px(height));
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_surfaceDestroyed<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) {
    call(&mut env, |_| {
        // Dropping the renderer joins its thread and releases the window.
        #[cfg(target_os = "android")]
        drop(RENDERER.lock().unwrap_or_else(|e| e.into_inner()).take());
        Ok(())
    })
}

// ---------------------------------------------------------------- display

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_setDesktopMode<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    desktop: jboolean,
) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.display.set_mode(if desktop { Mode::Desktop } else { Mode::Phone });
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_setLight<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    light: jboolean,
) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.display.set_light(light);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_isDesktopMode<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) -> jboolean {
    call(&mut env, |_| Ok(sys().is_some_and(|s| s.display.mode() == Mode::Desktop)))
}

fn input(ev: InputEvent) {
    if let Some(s) = sys() {
        s.display.input(ev);
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_touch<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    action: jint,
    pointer: jint,
    x: jfloat,
    y: jfloat,
) {
    call(&mut env, |_| {
        let pointer = pointer.max(0) as u32;
        match action {
            0 => input(InputEvent::TouchDown { pointer, x, y }),
            1 => input(InputEvent::TouchMove { pointer, x, y }),
            2 => input(InputEvent::TouchUp { pointer, x, y }),
            _ => {}
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_mouse<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    action: jint,
    button: jint,
    x: jfloat,
    y: jfloat,
) {
    call(&mut env, |_| {
        let button = button.max(0) as u32;
        match action {
            0 => input(InputEvent::MouseMove { x, y }),
            1 => input(InputEvent::MouseButton { button, down: true, x, y }),
            2 => input(InputEvent::MouseButton { button, down: false, x, y }),
            _ => {}
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_scroll<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    dx: jfloat,
    dy: jfloat,
    x: jfloat,
    y: jfloat,
) {
    call(&mut env, |_| {
        input(InputEvent::Scroll { dx, dy, x, y });
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_key<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    android_key_code: jint,
    down: jboolean,
    meta_state: jint,
) {
    call(&mut env, |_| {
        if let Some(key) = keymap::evdev(android_key_code) {
            input(InputEvent::Key { key, down, mods: keymap::mods(meta_state) });
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_text<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    text: JString<'a>,
) {
    call(&mut env, |env| {
        input(InputEvent::Text(text.try_to_string(env)?));
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_listWindows<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) -> JString<'a> {
    call(&mut env, |env| env.new_string(sys().map_or_else(|| "[]".into(), System::windows_json)))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_focusWindow<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>, id: jint) {
    call(&mut env, |_| {
        if let (Some(s), Ok(id)) = (sys(), u32::try_from(id)) {
            s.display.focus(id);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_closeWindow<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>, id: jint) {
    call(&mut env, |_| {
        if let (Some(s), Ok(id)) = (sys(), u32::try_from(id)) {
            s.display.close(id);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_waitShellEvent<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    timeout_ms: jint,
) -> JString<'a> {
    call(&mut env, |env| {
        let timeout = Duration::from_millis(timeout_ms.max(0) as u64);
        let event = match sys() {
            Some(s) => match s.display.wait_shell_event(timeout) {
                Some(ShellEvent::OpenLauncher) => "open_launcher",
                Some(ShellEvent::WindowsChanged) => "windows_changed",
                Some(ShellEvent::ShowKeyboard) => "show_keyboard",
                Some(ShellEvent::NewTerminal) => "new_terminal",
                None => "",
            },
            None => {
                // Keep a caller's polling loop from spinning before init.
                std::thread::sleep(timeout);
                ""
            }
        };
        env.new_string(event)
    })
}

// ---------------------------------------------------------------- copy, paste, text size

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_select<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    x: jfloat,
    y: jfloat,
) -> jboolean {
    call(&mut env, |_| Ok(sys().is_some_and(|s| s.display.select(x, y))))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_selectAll<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.display.select_all();
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_selection<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) -> JString<'a> {
    call(&mut env, |env| env.new_string(sys().map(|s| s.display.selection()).unwrap_or_default()))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_clearSelection<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.display.clear_selection();
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_paste<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    text: JString<'a>,
) {
    call(&mut env, |env| {
        if let Some(s) = sys() {
            s.display.paste(&text.try_to_string(env)?);
        }
        Ok(())
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_zoomText<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    zoom: jint,
) -> jint {
    call(&mut env, |_| Ok(sys().map_or(zoom, |s| s.display.zoom_text(zoom))))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_terminalFocused<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) -> jboolean {
    call(&mut env, |_| Ok(sys().is_some_and(|s| s.display.terminal_focused())))
}

// ---------------------------------------------------------------- apps and processes

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_listApps<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) -> JString<'a> {
    call(&mut env, |env| env.new_string(sys().map_or_else(|| "[]".into(), System::apps_json)))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_launch<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    app: JString<'a>,
) -> jint {
    call(&mut env, |env| {
        let app = app.try_to_string(env)?;
        let Some(s) = sys() else { return Ok(errno(Errno::Again)) };
        Ok(s.launch(&app).unwrap_or_else(|e| {
            log::warn!("launch {app}: {e:?}");
            errno(e)
        }))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_openTerminal<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>) -> jint {
    call(&mut env, |_| {
        let Some(s) = sys() else { return Ok(errno(Errno::Again)) };
        Ok(s.open_terminal().map_or_else(
            |e| {
                log::warn!("openTerminal: {e:?}");
                errno(e)
            },
            |id| id as jint,
        ))
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_listProcesses<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
) -> JString<'a> {
    call(&mut env, |env| env.new_string(sys().map_or_else(|| "[]".into(), System::processes_json)))
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_kill<'a>(mut env: EnvUnowned<'a>, _this: JObject<'a>, pid: jint) {
    call(&mut env, |_| {
        if let Some(s) = sys() {
            s.kill(pid);
        }
        Ok(())
    })
}

const NOT_READY: &str = "wlinux is still starting";

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_inspectPackage<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    path: JString<'a>,
) -> JString<'a> {
    call(&mut env, |env| {
        let path = path.try_to_string(env)?;
        let out = sys().map_or_else(|| system::error_json(NOT_READY), |s| s.inspect_package(&path));
        env.new_string(out)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_installPackage<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    path: JString<'a>,
    manifest_json: JString<'a>,
) -> JString<'a> {
    call(&mut env, |env| {
        let (path, manifest) = (path.try_to_string(env)?, manifest_json.try_to_string(env)?);
        let out = sys().map_or_else(|| system::error_json(NOT_READY), |s| s.install_package(&path, &manifest));
        env.new_string(out)
    })
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_org_wlinux_app_Native_uninstall<'a>(
    mut env: EnvUnowned<'a>,
    _this: JObject<'a>,
    app: JString<'a>,
) -> jboolean {
    call(&mut env, |env| {
        let app = app.try_to_string(env)?;
        Ok(sys().is_some_and(|s| s.uninstall(&app)))
    })
}
