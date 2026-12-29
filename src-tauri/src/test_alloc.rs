//! Alocador dos testes: aborta se houver alocação dentro de `assert_no_alloc` e conta os bytes em
//! uso por thread.

use std::alloc::{GlobalAlloc, Layout};
use std::cell::Cell;

use assert_no_alloc::AllocDisabler;

thread_local! {
    static LIVE_BYTES: Cell<isize> = const { Cell::new(0) };
}

struct TestAllocator;

#[global_allocator]
static ALLOCATOR: TestAllocator = TestAllocator;

/// Bytes alocados menos os liberados por esta thread.
pub fn live_bytes() -> isize {
    LIVE_BYTES.get()
}

// SAFETY: só repassa as chamadas; a contagem não aloca.
unsafe impl GlobalAlloc for TestAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE_BYTES.set(LIVE_BYTES.get() + layout.size() as isize);
        // SAFETY: mesmas condições exigidas de quem chamou.
        unsafe { AllocDisabler.alloc(layout) }
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        LIVE_BYTES.set(LIVE_BYTES.get() - layout.size() as isize);
        // SAFETY: mesmas condições exigidas de quem chamou.
        unsafe { AllocDisabler.dealloc(pointer, layout) }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    const CHILD_ENV: &str = "STAGELOCK_FORBIDDEN_ALLOCATION";

    /// Não é um teste em si: é o processo que deve ser abortado pelo teste seguinte.
    #[test]
    fn forbidden_allocation_process() {
        if std::env::var_os(CHILD_ENV).is_some() {
            assert_no_alloc::assert_no_alloc(|| std::hint::black_box(Box::new(1)));
        }
    }

    #[test]
    fn an_allocation_in_the_callback_would_be_caught() {
        let status = |forbid: bool| {
            let mut child = Command::new(std::env::current_exe().expect("executável de teste"));
            child.args(["--exact", "test_alloc::tests::forbidden_allocation_process"]);
            if forbid {
                child.env(CHILD_ENV, "1");
            }
            child.output().expect("iniciar processo").status
        };
        assert!(status(false).success());
        assert!(!status(true).success());
    }
}
