//! Keeps freed memory from piling up in the allocator, which otherwise holds on to most
//! of what a video player used after it closes.

/// glibc's `M_ARENA_MAX`.
const ARENA_MAX: i32 = -8;

extern "C" {
    fn mallopt(param: i32, value: i32) -> i32;
    fn malloc_trim(pad: usize) -> i32;
}

/// Call before any thread starts: by default each busy thread gets a pool of its own.
pub fn limit_pools() {
    // SAFETY: a plain setting of the C allocator.
    unsafe { mallopt(ARENA_MAX, 2) };
}

/// Returns freed memory to the system.
pub fn release() {
    // SAFETY: takes no pointers.
    unsafe { malloc_trim(0) };
}
