//! Mantém a tela acesa e o computador acordado enquanto a saída de áudio está em uso.
//!
//! Além de o operador não poder encontrar a tela apagada, religá-la pode segurar o sistema por mais
//! de um buffer e atrasar o áudio: medido em 3 de 10 vezes, cerca de 1,5 s depois de acender.
//!
//! Não impede que alguém apague a tela ou suspenda o computador de propósito. No macOS ainda não faz
//! nada.

use std::marker::PhantomData;

/// O pedido vale enquanto este valor existir, na thread que o criou.
pub struct KeepAwake {
    /// O Windows guarda o pedido por thread: o valor não pode mudar de thread.
    _same_thread: PhantomData<*const ()>,
}

#[cfg(windows)]
mod system {
    use windows_sys::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, EXECUTION_STATE,
        SetThreadExecutionState,
    };

    pub const AWAKE: EXECUTION_STATE = ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED;
    pub const NORMAL: EXECUTION_STATE = ES_CONTINUOUS;

    /// Devolve o estado anterior, ou zero se falhar.
    pub fn set(state: EXECUTION_STATE) -> EXECUTION_STATE {
        // SAFETY: a função só recebe opções e não acessa memória do app.
        unsafe { SetThreadExecutionState(state) }
    }
}

impl KeepAwake {
    pub fn start() -> Self {
        #[cfg(windows)]
        if system::set(system::AWAKE) == 0 {
            tracing::warn!("não foi possível impedir a tela de apagar");
        }
        Self {
            _same_thread: PhantomData,
        }
    }
}

#[cfg(windows)]
impl Drop for KeepAwake {
    fn drop(&mut self) {
        system::set(system::NORMAL);
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn the_request_lasts_only_while_the_value_exists() {
        let awake = KeepAwake::start();
        assert_eq!(system::set(system::AWAKE), system::AWAKE);
        drop(awake);
        assert_eq!(system::set(system::NORMAL), system::NORMAL);
    }
}
