//! Settings of this computer, which are not part of any show.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::{fs, io};

use serde::{Deserialize, Serialize};

use crate::audio::engine::output::{OutputInfo, OutputRequest};
use crate::show::write_whole;

/// Audio interface to open when the app starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SavedOutput {
    /// Shown while the interface is not available.
    pub name: String,
    pub host: String,
    pub request: OutputRequest,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Stored {
    output: Option<SavedOutput>,
}

struct Shared {
    path: PathBuf,
    stored: Mutex<Stored>,
}

#[derive(Clone)]
pub struct Settings(Arc<Shared>);

impl Settings {
    /// Without a readable file, starts with no settings.
    pub fn load(data: &Path) -> Self {
        let path = data.join("settings.json");
        let stored = read(&path).unwrap_or_else(|error| {
            tracing::warn!(%error, "settings not read");
            Stored::default()
        });
        Self(Arc::new(Shared {
            path,
            stored: Mutex::new(stored),
        }))
    }

    pub fn output(&self) -> Option<SavedOutput> {
        self.stored().output.clone()
    }

    /// Keeps the interface that was just opened.
    pub fn remember_output(&self, info: &OutputInfo, request: OutputRequest) {
        let output = Some(SavedOutput {
            name: info.name.clone(),
            host: info.host.to_owned(),
            request: request.for_reopening(),
        });
        // Held while writing, so the file always ends with the last choice.
        let mut stored = self.stored();
        if stored.output == output {
            return;
        }
        stored.output = output;
        if let Err(error) = write(&self.0.path, &stored) {
            tracing::error!(%error, "settings not saved");
        }
    }

    fn stored(&self) -> MutexGuard<'_, Stored> {
        self.0.stored.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn read(path: &Path) -> io::Result<Stored> {
    match fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(error) => Err(error),
    }
}

fn write(path: &Path, stored: &Stored) -> io::Result<()> {
    write_whole(path, &serde_json::to_vec_pretty(stored)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::loader::test_files::TempDir;

    fn open(settings: &Settings, device_id: &str) {
        let info = OutputInfo {
            device_id: device_id.into(),
            name: "Interface".into(),
            host: "Test",
            channels: 4,
            output_names: Vec::new(),
            sample_rates: Vec::new(),
            sample_rate: 48_000,
            buffer_frames: Some(320),
            sample_format: "i32".into(),
        };
        let request = OutputRequest {
            device_id: device_id.into(),
            sample_rate: 48_000,
            buffer_frames: Some(256),
        };
        settings.remember_output(&info, request);
    }

    #[test]
    fn the_last_interface_is_there_in_the_next_session() {
        let data = TempDir::new();
        let settings = Settings::load(data.path());
        assert_eq!(settings.output(), None);
        open(&settings, "wasapi:first");
        open(&settings, "coreaudio:last");

        let saved = Settings::load(data.path()).output().expect("saved");
        assert_eq!(saved.name, "Interface");
        assert_eq!(saved.request.device_id, "coreaudio:last");
        assert_eq!(saved.request.sample_rate, 48_000);
        assert_eq!(saved.request.buffer_frames, Some(256));
    }

    #[test]
    fn asio_goes_back_to_the_buffer_of_the_driver_panel() {
        let data = TempDir::new();
        open(&Settings::load(data.path()), "asio:Test");

        let saved = Settings::load(data.path()).output().expect("saved");
        assert_eq!(saved.request.buffer_frames, None);
    }

    #[test]
    fn a_damaged_file_does_not_prevent_saving_again() {
        let data = TempDir::new();
        fs::write(data.join("settings.json"), "{\"output\":").expect("write");

        let settings = Settings::load(data.path());
        assert_eq!(settings.output(), None);
        open(&settings, "wasapi:x");
        assert!(Settings::load(data.path()).output().is_some());
    }
}
