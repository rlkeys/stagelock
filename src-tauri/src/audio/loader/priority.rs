//! Prioridade das threads que carregam músicas e que vigiam o áudio.

/// Reduz a prioridade da thread atual enquanto existir, para que o carregamento ceda a CPU ao áudio
/// e à UI. No macOS não faz nada: a thread de áudio do CoreAudio já é de tempo real.
pub struct LowPriority {
    #[cfg(windows)]
    previous: Option<i32>,
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        THREAD_PRIORITY_HIGHEST,
    };

    /// Valor que `GetThreadPriority` devolve quando falha.
    const UNKNOWN: i32 = i32::MAX;

    pub fn current() -> Option<i32> {
        // SAFETY: o pseudo-handle da thread atual é sempre válido.
        let priority = unsafe { GetThreadPriority(GetCurrentThread()) };
        (priority != UNKNOWN).then_some(priority)
    }

    pub fn set(priority: i32) -> bool {
        // SAFETY: o pseudo-handle da thread atual é sempre válido.
        unsafe { SetThreadPriority(GetCurrentThread(), priority) != 0 }
    }

    pub fn lower() -> bool {
        set(THREAD_PRIORITY_BELOW_NORMAL)
    }

    pub fn raise() -> bool {
        set(THREAD_PRIORITY_HIGHEST)
    }
}

/// Aumenta a prioridade da thread atual, para que ela rode mesmo com a CPU ocupada.
pub fn raise_current_thread() {
    #[cfg(windows)]
    if !system::raise() {
        tracing::warn!("não foi possível aumentar a prioridade da thread");
    }
}

impl LowPriority {
    pub fn enter() -> Self {
        #[cfg(windows)]
        {
            Self {
                previous: system::current().filter(|_| system::lower()),
            }
        }
        #[cfg(not(windows))]
        Self {}
    }
}

#[cfg(windows)]
impl Drop for LowPriority {
    fn drop(&mut self) {
        // A thread pertence a um pool e será usada para outras coisas.
        if let Some(previous) = self.previous {
            system::set(previous);
        }
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_previous_priority_is_restored() {
        let before = system::current().expect("prioridade da thread");
        let low = LowPriority::enter();
        assert!(system::current().expect("prioridade da thread") < before);
        drop(low);
        assert_eq!(system::current(), Some(before));
    }
}
