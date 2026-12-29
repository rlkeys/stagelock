//! Música carregada e controle do carregamento em andamento.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::priority::LowPriority;
use super::{LoadError, LoadProgress, Song, SongSummary, load_folder, memory};

/// Guarda a música pronta. Só a substitui quando a nova termina de carregar.
#[derive(Clone, Default)]
pub struct SongLibrary(Arc<Shared>);

#[derive(Default)]
struct Shared {
    /// Sinal de cancelamento do carregamento mais recente.
    cancel: Mutex<Arc<AtomicBool>>,
    /// Mantido durante o carregamento: dois simultâneos disputariam o mesmo orçamento de RAM.
    loading: Mutex<()>,
    song: Mutex<Option<Arc<Song>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SongLibrary {
    /// Bloqueia até terminar. Cancela o carregamento anterior, se houver.
    pub fn load(
        &self,
        folder: &Path,
        sample_rate: u32,
        on_progress: impl FnMut(LoadProgress),
    ) -> Result<SongSummary, LoadError> {
        let cancel = Arc::new(AtomicBool::new(false));
        std::mem::replace(&mut *lock(&self.0.cancel), Arc::clone(&cancel))
            .store(true, Ordering::Relaxed);

        let _loading = lock(&self.0.loading);
        let _priority = LowPriority::enter();
        let available = memory::available_bytes;
        let song = load_folder(folder, sample_rate, available, &cancel, on_progress)?;
        let summary = song.summary();
        *lock(&self.0.song) = Some(Arc::new(song));
        Ok(summary)
    }

    /// Última música carregada por completo.
    pub fn current(&self) -> Option<Arc<Song>> {
        lock(&self.0.song).clone()
    }

    pub fn cancel(&self) {
        lock(&self.0.cancel).store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_files::{TempDir, fixture};
    use super::*;

    fn song_folder() -> TempDir {
        let dir = TempDir::new();
        std::fs::copy(fixture("pulse.flac"), dir.join("a.flac")).expect("copiar");
        dir
    }

    #[test]
    fn a_failed_load_keeps_the_current_song() {
        let library = SongLibrary::default();
        let folder = song_folder();
        library
            .load(folder.path(), 48_000, |_| {})
            .expect("carregar");
        let before = library.current().expect("música carregada");

        let empty = TempDir::new();
        assert!(library.load(empty.path(), 48_000, |_| {}).is_err());

        assert!(Arc::ptr_eq(
            &before,
            &library.current().expect("música mantida")
        ));
    }

    #[test]
    fn can_be_cancelled_while_loading_and_used_again() {
        let library = SongLibrary::default();
        let folder = song_folder();

        let result = library.load(folder.path(), 48_000, |_| library.cancel());

        assert!(matches!(result, Err(LoadError::Cancelled)), "{result:?}");
        assert!(library.current().is_none());
        assert!(library.load(folder.path(), 48_000, |_| {}).is_ok());
    }

    #[test]
    fn a_new_load_cancels_the_previous_one() {
        let library = SongLibrary::default();
        let folder = song_folder();
        let mut second = None;

        let first = library.load(folder.path(), 48_000, |_| {
            if second.is_none() {
                let (library, path) = (library.clone(), folder.path().to_owned());
                let previous = Arc::clone(&lock(&library.0.cancel));
                second = Some(std::thread::spawn(move || {
                    library.load(&path, 44_100, |_| {})
                }));
                while !previous.load(Ordering::Relaxed) {
                    std::thread::yield_now();
                }
            }
        });

        assert!(matches!(first, Err(LoadError::Cancelled)), "{first:?}");
        let second = second
            .expect("segundo carregamento")
            .join()
            .expect("thread");
        assert_eq!(second.expect("carregar").sample_rate, 44_100);
        assert_eq!(library.current().expect("música").sample_rate, 44_100);
    }
}
