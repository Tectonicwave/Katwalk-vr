pub mod activity;
pub mod backend;
pub mod battery;
pub mod calibration;
pub mod haptics;
pub mod output_status;
pub mod runtime;
pub mod secure_fs;
pub mod sensors;
pub mod session;
pub use session::journal as fitness_journal;
pub mod steam;
pub mod store;
pub mod vr_config;

#[cfg(test)]
mod alloc_probe {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static TRACK: Cell<bool> = const { Cell::new(false) };
        static COUNT: Cell<usize> = const { Cell::new(0) };
    }
    pub struct Probe;
    // SAFETY: delegates allocation calls to the system allocator and only records thread-local counts.
    unsafe impl GlobalAlloc for Probe {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let _ = TRACK.try_with(|t| {
                if t.get() {
                    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
                }
            });
            // SAFETY: delegates to the system allocator with the caller's layout.
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            let _ = TRACK.try_with(|t| {
                if t.get() {
                    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
                }
            });
            // SAFETY: delegates to the system allocator with the caller's layout.
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let _ = TRACK.try_with(|t| {
                if t.get() {
                    let _ = COUNT.try_with(|c| c.set(c.get() + 1));
                }
            });
            // SAFETY: pointer, layout and size come from the GlobalAlloc caller.
            unsafe { System.realloc(ptr, layout, new_size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: pointer and layout come from the GlobalAlloc caller.
            unsafe { System.dealloc(ptr, layout) }
        }
    }
    #[global_allocator]
    static GLOBAL: Probe = Probe;

    pub fn count<T>(f: impl FnOnce() -> T) -> (T, usize) {
        let _ = TRACK.try_with(|t| t.set(true));
        let _ = COUNT.try_with(|c| c.set(0));
        let result = f();
        let _ = TRACK.try_with(|t| t.set(false));
        let n = COUNT.try_with(|c| c.get()).unwrap_or(0);
        (result, n)
    }
}
