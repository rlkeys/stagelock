//! Examines the folder of a song without loading it, to find its problems before the show.

use std::path::Path;
use std::sync::atomic::AtomicBool;

use super::memory::{self, Need};
use super::pcm::Measured;
use super::waveform::{Peaks, Waveform};
use super::{
    FolderFiles, LoadError, RejectedFile, Song, StemError, StemFile, decode, guarded, inspect_all,
    list_folder,
};

/// What is known about the files of a song.
pub struct FolderCheck {
    files: Vec<CheckedFile>,
    rejected: Vec<RejectedFile>,
}

struct CheckedFile {
    file: StemFile,
    /// Read to the end, without errors.
    read: bool,
    /// Has peaks above 0 dBFS, so it takes more memory. Only known after reading it.
    loud: bool,
    /// `None` until it is computed, after reading the file.
    waveform: Option<Waveform>,
}

/// What is only known after reading a file to the end.
pub struct Reading {
    loud: bool,
    waveform: Waveform,
}

impl FolderCheck {
    /// Reads only the properties of the files, except in MP3, which has to be gone through. Fails
    /// if the song could not be loaded.
    pub fn look(folder: &Path, cancel: &AtomicBool) -> Result<Self, LoadError> {
        let FolderFiles {
            stems,
            mut rejected,
        } = list_folder(folder)?;
        let files = inspect_all(stems, cancel, &mut rejected)?;
        if files.is_empty() {
            return Err(LoadError::AllRejected(rejected));
        }
        let files = files.into_iter().map(|file| CheckedFile {
            file,
            read: false,
            loud: false,
            waveform: None,
        });
        Ok(Self {
            files: files.collect(),
            rejected,
        })
    }

    /// Tracks the song would have.
    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.files.iter().map(|checked| checked.file.name.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.names().any(|other| other == name)
    }

    pub fn rejected(&self) -> &[RejectedFile] {
        &self.rejected
    }

    /// Tracks that may sound late relative to the others.
    pub fn unknown_delay(&self) -> impl Iterator<Item = &str> {
        let files = self.files.iter().map(|checked| &checked.file);
        let files = files.filter(|file| file.info.unknown_delay);
        files.map(|file| file.name.as_str())
    }

    /// Stores what `Song::waveforms` found.
    pub fn draw(&mut self, waveforms: Vec<(String, Waveform)>) {
        for (name, waveform) in waveforms {
            if let Some(checked) = self.files.iter_mut().find(|c| c.file.name == name) {
                checked.waveform = Some(waveform);
            }
        }
    }

    /// Length of the longest track.
    pub fn seconds(&self) -> f64 {
        let infos = self.files.iter().map(|checked| &checked.file.info);
        let seconds = infos.map(|info| info.frames as f64 / f64::from(info.sample_rate));
        seconds.fold(0.0, f64::max)
    }

    /// Name and waveform of the tracks. `None` until all of them are known.
    pub fn waveforms(&self) -> Option<Vec<(&str, &Waveform)>> {
        let files = self.files.iter();
        files
            .map(|checked| Some((checked.file.name.as_str(), checked.waveform.as_ref()?)))
            .collect()
    }

    /// First file not read to the end yet.
    pub fn next_unread(&self) -> Option<&StemFile> {
        let unread = self.files.iter().find(|checked| !checked.read);
        unread.map(|checked| &checked.file)
    }

    /// Stores what `StemFile::read_through` found. Fails if no file is left.
    pub fn record(
        &mut self,
        name: &str,
        result: Result<Reading, StemError>,
    ) -> Result<(), LoadError> {
        let index = self.files.iter().position(|c| c.file.name == name);
        let Some(index) = index else {
            return Ok(());
        };
        match result {
            Ok(Reading { loud, waveform }) => {
                let checked = &mut self.files[index];
                checked.read = true;
                checked.loud = loud;
                checked.waveform = Some(waveform);
            }
            Err(StemError::Cancelled) => {}
            Err(error) => {
                let file = self.files.remove(index).file;
                self.rejected.push(RejectedFile::new(file.name, &error));
            }
        }
        if self.files.is_empty() {
            return Err(LoadError::AllRejected(std::mem::take(&mut self.rejected)));
        }
        Ok(())
    }

    /// Loading a song reads all of it, so there is nothing left to check. False if the folder has
    /// changed since `look`. The waveforms are left for `draw`.
    pub fn confirm(&mut self, song: &Song) -> bool {
        self.files.retain_mut(|checked| {
            let stem = song.stems.iter().find(|s| s.name == checked.file.name);
            checked.read = true;
            checked.loud = stem.is_some_and(|stem| stem.is_loud());
            checked.waveform = None;
            stem.is_some()
        });
        self.rejected.clone_from(&song.rejected_files);
        self.files.len() == song.stems.len()
    }

    /// Memory the song takes at this rate.
    pub fn need(&self, sample_rate: u32) -> Need {
        let stems = self.files.iter().map(|c| (&c.file.info, c.loud));
        memory::need(stems, sample_rate)
    }
}

impl StemFile {
    /// Decodes the whole file without keeping it.
    pub fn read_through(&self, cancel: &AtomicBool) -> Result<Reading, StemError> {
        guarded(|| {
            let channels: Vec<Measured> = decode::decode(&self.path, &self.info, cancel, |_| {})?;
            Ok(Reading {
                loud: channels.iter().any(Measured::is_loud),
                waveform: Peaks::waveform(&channels, self.info.sample_rate),
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::load_folder;
    use super::super::test_files::{TempDir, fixture, write_wav};
    use super::*;
    use hound::{SampleFormat, WavSpec};

    static NEVER: AtomicBool = AtomicBool::new(false);

    fn wav(path: &Path, peak: f32) {
        let spec = WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        write_wav(path, spec, 5000, |_, _| peak);
    }

    fn read_all(check: &mut FolderCheck) -> Result<(), LoadError> {
        while let Some(file) = check.next_unread().cloned() {
            check.record(&file.name, file.read_through(&NEVER))?;
        }
        Ok(())
    }

    /// Damages the audio of a FLAC, but not its header.
    fn damaged_flac(path: &Path) {
        let mut bytes = std::fs::read(fixture("pulse.flac")).expect("fixture");
        // Most of this small file is an empty block before the audio.
        let audio = bytes.len() - 600;
        for byte in &mut bytes[audio..audio + 40] {
            *byte ^= 0x55;
        }
        std::fs::write(path, bytes).expect("write");
    }

    #[test]
    fn finds_damage_that_only_shows_when_reading_the_whole_file() {
        let dir = TempDir::new();
        wav(&dir.join("a.wav"), 0.5);
        damaged_flac(&dir.join("b.flac"));
        std::fs::write(dir.join("c.wav"), b"not audio").expect("write");
        std::fs::write(dir.join("d.ogg"), b"").expect("write");
        let rejected = |check: &FolderCheck| {
            let mut names: Vec<_> = check.rejected().iter().map(|f| f.name.clone()).collect();
            names.sort();
            names
        };

        let mut check = FolderCheck::look(&dir.join(""), &NEVER).expect("usable");
        assert_eq!(rejected(&check), ["c.wav", "d.ogg"]);
        let reasons: Vec<_> = check.rejected().iter().map(|f| f.reason.clone()).collect();
        assert!(reasons.contains(&StemError::NotAudio.into()));
        assert!(check.has("b.flac"));

        read_all(&mut check).expect("one file is left");
        assert_eq!(rejected(&check), ["b.flac", "c.wav", "d.ogg"]);
        assert_eq!(check.names().collect::<Vec<_>>(), ["a.wav"]);
    }

    #[test]
    fn the_waveform_is_the_same_whether_the_song_is_loaded_or_only_read() {
        let dir = TempDir::new();
        wav(&dir.join("a.wav"), 0.5);
        std::fs::copy(fixture("pulse.flac"), dir.join("b.flac")).expect("copy");
        let mut check = FolderCheck::look(&dir.join(""), &NEVER).expect("usable");
        assert_eq!(check.waveforms(), None, "nothing was read yet");
        read_all(&mut check).expect("usable");

        let song = load_folder(&dir.join(""), 44_100, || Ok(u64::MAX), &NEVER, |_| {});
        let song = song.expect("load");
        let loaded = song.waveforms();

        let read = check.waveforms().expect("all read");
        assert_eq!(read.len(), 2);
        // The first one was resampled, which may change its edges.
        assert_eq!(read[0].1.levels()[1..5], [128; 4]);
        assert_eq!(loaded[0].1.levels()[1..5], [128; 4]);
        assert_eq!(read[1], (loaded[1].0.as_str(), &loaded[1].1));
        // The pulse is at 0.25 s.
        assert_eq!(read[1].1.levels()[12], 204);

        assert!(check.confirm(&song));
        assert_eq!(check.waveforms(), None, "the files may have changed");
        check.draw(loaded.clone());
        let drawn = check.waveforms().expect("drawn").into_iter();
        assert!(
            drawn.eq(loaded
                .iter()
                .map(|(name, waveform)| (name.as_str(), waveform)))
        );
    }

    #[test]
    fn a_folder_without_usable_files_fails() {
        let dir = TempDir::new();
        damaged_flac(&dir.join("a.flac"));
        let mut check = FolderCheck::look(&dir.join(""), &NEVER).expect("valid header");
        assert!(matches!(
            read_all(&mut check),
            Err(LoadError::AllRejected(files)) if files.len() == 1
        ));
        assert!(matches!(
            FolderCheck::look(&dir.join("missing"), &NEVER),
            Err(LoadError::Folder(_))
        ));
    }

    #[test]
    fn the_estimate_matches_the_loaded_song() {
        let dir = TempDir::new();
        wav(&dir.join("a.wav"), 0.5);
        wav(&dir.join("b.wav"), 1.5);
        let mut check = FolderCheck::look(&dir.join(""), &NEVER).expect("usable");
        read_all(&mut check).expect("usable");

        let song = load_folder(&dir.join(""), 48_000, || Ok(u64::MAX), &NEVER, |_| {});
        let song = song.expect("load");

        assert_eq!(check.need(48_000).bytes, song.bytes());
        assert!(check.confirm(&song));
        assert_eq!(check.need(48_000).bytes, song.bytes());

        std::fs::remove_file(dir.join("a.wav")).expect("remove");
        let mut check = FolderCheck::look(&dir.join(""), &NEVER).expect("usable");
        assert!(!check.confirm(&song));
    }
}
