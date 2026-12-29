//! Test allocator: aborts on any allocation inside `assert_no_alloc` and counts the bytes in use
//! per thread.

use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;

use assert_no_alloc::AllocDisabler;

thread_local! {
    static LIVE_BYTES: Cell<isize> = const { Cell::new(0) };
}

struct TestAllocator;

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

/// Bytes allocated minus bytes freed by this thread.
pub fn live_bytes() -> isize {
    LIVE_BYTES.get()
}

// SAFETY: only forwards the calls; the counting does not allocate.
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE_BYTES.set(LIVE_BYTES.get() + layout.size() as isize);
        // SAFETY: same conditions required from the caller.
        unsafe { AllocDisabler.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE_BYTES.set(LIVE_BYTES.get() - layout.size() as isize);
        // SAFETY: same conditions required from the caller.
        unsafe { AllocDisabler.dealloc(pointer, layout) }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    const CHILD_ENV: &str = "STAGELOCK_FORBIDDEN_ALLOCATION";

    /// Not a test in itself: this is the process that the next test expects to abort.
    #[test]
    fn forbidden_allocation_process() {
        if std::env::var_os(CHILD_ENV).is_some() {
            assert_no_alloc::assert_no_alloc(|| std::hint::black_box(Box::new(1)));
        }
    }

    #[test]
    fn an_allocation_in_the_callback_would_be_caught() {
        let status = |forbid: bool| {
            let mut child = Command::new(std::env::current_exe().expect("test executable"));
            child.args(["--exact", "test_alloc::tests::forbidden_allocation_process"]);
            if forbid {
                child.env(CHILD_ENV, "1");
            }
            child.output().expect("start the process").status
        };
        assert!(status(false).success());
        assert!(!status(true).success());
    }
}
