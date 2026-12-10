//! The render thread: draws `Compositor::render` into the Android surface
//! through `ANativeWindow` (CPU buffers, RGBA8888).

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use ndk_sys as ndk;
use wlx_api::{Compositor, FrameBuffer};

const RGBA_8888: i32 = ndk::ANativeWindow_LegacyFormat::WINDOW_FORMAT_RGBA_8888.0 as i32;
const RGBX_8888: i32 = ndk::ANativeWindow_LegacyFormat::WINDOW_FORMAT_RGBX_8888.0 as i32;

/// How long the thread may wait before it sees a stop request.
const POLL: Duration = Duration::from_millis(50);

/// An `ANativeWindow` reference we own; released on drop.
struct Window(*mut ndk::ANativeWindow);

// SAFETY: ANativeWindow is reference counted and its functions may be called
// from any thread; only the render thread uses this reference.
unsafe impl Send for Window {}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: we hold one reference, taken by ANativeWindow_fromSurface.
        unsafe { ndk::ANativeWindow_release(self.0) }
    }
}

/// A running render thread bound to one Android surface.
pub struct Renderer {
    stop: Arc<AtomicBool>,
    size: Arc<Mutex<(u32, u32)>>,
    thread: Option<JoinHandle<()>>,
}

impl Renderer {
    /// Take a reference to `surface`'s window and start drawing into it.
    ///
    /// # Safety
    /// `env` must be the calling thread's JNIEnv and `surface` a live local or
    /// global reference to an `android.view.Surface`.
    pub unsafe fn start(
        env: *mut jni::sys::JNIEnv,
        surface: jni::sys::jobject,
        compositor: Arc<dyn Compositor>,
        width: u32,
        height: u32,
    ) -> Option<Renderer> {
        // SAFETY: per this function's contract; jni-sys 0.3 and 0.4 declare the same C types.
        let raw = unsafe { ndk::ANativeWindow_fromSurface(env.cast(), surface.cast()) };
        if raw.is_null() {
            log::error!("ANativeWindow_fromSurface returned null");
            return None;
        }
        let window = Window(raw);
        let stop = Arc::new(AtomicBool::new(false));
        let size = Arc::new(Mutex::new((width, height)));
        let thread = std::thread::Builder::new()
            .name("wlinux-render".into())
            .spawn({
                let (stop, size) = (stop.clone(), size.clone());
                move || run(window, &*compositor, &stop, &size)
            })
            .map_err(|e| log::error!("cannot start the render thread: {e}"))
            .ok()?;
        Some(Renderer { stop, size, thread: Some(thread) })
    }

    /// The surface changed size: the next frame uses buffers of this size.
    pub fn resize(&self, width: u32, height: u32) {
        *self.size.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
    }
}

impl Drop for Renderer {
    /// Stop drawing and release the window before returning, so the caller
    /// (`surfaceDestroyed`) can hand the surface back to Android.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(window: Window, compositor: &dyn Compositor, stop: &AtomicBool, size: &Mutex<(u32, u32)>) {
    let mut applied = None;
    // A frame is owed: the surface is new or resized, the scene changed, or
    // the last attempt could not lock a buffer.
    let mut owed = true;
    while !stop.load(Ordering::Acquire) {
        let want = *size.lock().unwrap_or_else(|e| e.into_inner());
        if applied != Some(want) {
            // SAFETY: valid window reference (see Window).
            let r = unsafe {
                ndk::ANativeWindow_setBuffersGeometry(window.0, want.0 as i32, want.1 as i32, RGBA_8888)
            };
            if r != 0 {
                log::warn!("ANativeWindow_setBuffersGeometry({want:?}) failed: {r}");
            }
            applied = Some(want);
            owed = true;
        }
        if !owed {
            owed = compositor.wait_dirty(POLL);
        }
        if owed {
            owed = !draw(&window, compositor);
            if owed {
                std::thread::sleep(POLL);
            }
        }
    }
}

/// Lock a buffer, render a full frame into it and post it. False if no
/// buffer could be locked.
fn draw(window: &Window, compositor: &dyn Compositor) -> bool {
    let mut buf = ndk::ANativeWindow_Buffer {
        width: 0,
        height: 0,
        stride: 0,
        format: 0,
        bits: std::ptr::null_mut(),
        reserved: [0; 6],
    };
    // SAFETY: valid window reference; `buf` is a valid out-pointer.
    if unsafe { ndk::ANativeWindow_lock(window.0, &mut buf, std::ptr::null_mut()) } != 0 {
        return false;
    }
    let usable = (buf.format == RGBA_8888 || buf.format == RGBX_8888)
        && !buf.bits.is_null()
        && buf.width > 0
        && buf.height > 0
        && buf.stride >= buf.width;
    if usable {
        let len = buf.stride as usize * buf.height as usize;
        // SAFETY: a locked 32-bit buffer holds `stride * height` pixels, is
        // 4-byte aligned, and is ours until unlockAndPost.
        let pixels = unsafe { std::slice::from_raw_parts_mut(buf.bits.cast::<u32>(), len) };
        let mut fb = FrameBuffer {
            pixels,
            width: buf.width as u32,
            height: buf.height as u32,
            stride: buf.stride as u32,
        };
        if catch_unwind(AssertUnwindSafe(|| compositor.render(&mut fb, true))).is_err() {
            log::error!("Compositor::render panicked");
        }
    } else {
        log::error!("unexpected surface buffer: format {} {}x{} stride {}", buf.format, buf.width, buf.height, buf.stride);
    }
    // SAFETY: the buffer was locked above.
    unsafe { ndk::ANativeWindow_unlockAndPost(window.0) };
    true
}
