//! The show on disk: the file the operator saves and the recovery copy, which is always up to date.
//!
//! The show never depends on the operator saving it: every change reaches the recovery copy within
//! a second, even while a song plays, and the next start goes on from there.

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::audio::click::sound::ClickFiles;
use crate::audio::sequence::{EntrySettings, Sequence, SequenceError, Show, ShowClick};
use crate::message::{Explain, Message};

pub const EXTENSION: &str = "stage";
const SHOW: &str = "stagelock-show";
const RECOVERY: &str = "stagelock-recovery";
/// Increase it only when older versions of the app could not read the file without losing
/// something. Version 2 added the volume of each song and changed the click, now a single one for
/// the whole show. Version 3 added songs that overlap. Version 4 added the tracks that go on while
/// holding in silence. Version 5 added the cuts at the start and at the end of a song.
const VERSION: u32 = 5;
const AUTOSAVE: Duration = Duration::from_secs(1);

#[derive(Debug, thiserror::Error)]
pub enum ShowError {
    #[error("could not read the file: {0}")]
    Read(io::Error),
    #[error("could not save the file: {0}")]
    Write(io::Error),
    #[error("this is not a StageLock show")]
    NotShow,
    #[error("this show was saved by a newer version of StageLock; update the app to open it")]
    Newer,
    #[error("the show file is damaged: {0}")]
    Damaged(serde_json::Error),
    #[error("the show has changes that were not saved")]
    Unsaved,
    #[error(transparent)]
    Sequence(#[from] SequenceError),
}

impl Explain for ShowError {
    fn explain(&self) -> Message {
        match self {
            Self::Read(error) => Message::new("show.read", self).with("detail", error.to_string()),
            Self::Write(error) => {
                Message::new("show.write", self).with("detail", error.to_string())
            }
            Self::NotShow => Message::new("show.notShow", self),
            Self::Newer => Message::new("show.newer", self),
            Self::Damaged(error) => {
                Message::new("show.damaged", self).with("detail", error.to_string())
            }
            Self::Unsaved => Message::new("show.unsaved", self),
            Self::Sequence(error) => error.explain(),
        }
    }
}

/// Read before the rest, whose fields depend on the version.
#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[derive(Serialize, Deserialize)]
struct Document<T> {
    format: String,
    version: u32,
    #[serde(flatten)]
    content: T,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredShow {
    songs: Vec<StoredSong>,
    #[serde(default)]
    click: ShowClick,
    #[serde(default)]
    click_strong: Option<StoredPath>,
    #[serde(default)]
    click_weak: Option<StoredPath>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredSong {
    folder: StoredPath,
    settings: EntrySettings,
}

/// Works both when the show moves together with the songs and when only the show moves.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredPath {
    path: PathBuf,
    /// From the folder of the show, with `/`, if it is inside it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relative: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredRecovery {
    /// File of the show, if it was ever saved.
    path: Option<PathBuf>,
    /// The show has something that file does not.
    unsaved: bool,
    show: StoredShow,
}

impl StoredPath {
    fn new(path: &Path, base: Option<&Path>) -> Self {
        let inside = base.and_then(|base| path.strip_prefix(base).ok());
        let relative = inside.and_then(|inside| {
            let parts: Option<Vec<_>> = inside
                .components()
                .map(|part| part.as_os_str().to_str())
                .collect();
            parts.map(|parts| parts.join("/"))
        });
        Self {
            path: path.to_owned(),
            relative,
        }
    }

    /// What is next to the show comes first: the original may be an older copy.
    fn resolve(self, base: Option<&Path>) -> PathBuf {
        let near = base.zip(self.relative).map(|(base, relative)| {
            let parts = Path::new(&relative).components();
            let parts = parts.filter(|part| matches!(part, Component::Normal(_)));
            parts.fold(base.to_owned(), |path, part| path.join(part))
        });
        near.filter(|near| near.exists()).unwrap_or(self.path)
    }
}

impl StoredShow {
    /// `base` is the folder of the show file.
    fn new(show: &Show, base: Option<&Path>) -> Self {
        let click = |file: &Option<PathBuf>| file.as_ref().map(|f| StoredPath::new(f, base));
        let songs = show.songs.iter().map(|(folder, settings)| StoredSong {
            folder: StoredPath::new(folder, base),
            settings: settings.clone(),
        });
        Self {
            songs: songs.collect(),
            click: show.click,
            click_strong: click(&show.click_files.strong),
            click_weak: click(&show.click_files.weak),
        }
    }

    fn resolve(self, base: Option<&Path>) -> Show {
        let songs = self.songs.into_iter();
        let songs = songs.map(|song| (song.folder.resolve(base), song.settings));
        Show {
            songs: songs.collect(),
            click: self.click,
            click_files: ClickFiles {
                strong: self.click_strong.map(|file| file.resolve(base)),
                weak: self.click_weak.map(|file| file.resolve(base)),
            },
        }
    }
}

fn encode<T: Serialize>(format: &str, content: T) -> Result<Vec<u8>, ShowError> {
    let document = Document {
        format: format.to_owned(),
        version: VERSION,
        content,
    };
    // Only fails on a path that is not valid text.
    serde_json::to_vec_pretty(&document).map_err(|error| ShowError::Write(error.into()))
}

fn decode<T: DeserializeOwned>(format: &str, bytes: &[u8]) -> Result<T, ShowError> {
    // A file cut in half is a damaged show, not something else.
    let value: serde_json::Value = serde_json::from_slice(bytes).map_err(|error| {
        if bytes.trim_ascii_start().starts_with(b"{") {
            ShowError::Damaged(error)
        } else {
            ShowError::NotShow
        }
    })?;
    let header = Header::deserialize(&value).map_err(|_| ShowError::NotShow)?;
    if header.format != format {
        return Err(ShowError::NotShow);
    }
    if header.version > VERSION {
        return Err(ShowError::Newer);
    }
    let document = Document::deserialize(value).map_err(ShowError::Damaged)?;
    Ok(document.content)
}

fn read_show(path: &Path) -> Result<Show, ShowError> {
    let bytes = fs::read(path).map_err(ShowError::Read)?;
    let stored: StoredShow = decode(SHOW, &bytes)?;
    Ok(stored.resolve(path.parent()))
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// Whatever fails, `path` has either the previous content or the new one, always whole.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let partial = with_suffix(path, ".tmp");
    let write = || {
        let mut file = File::create(&partial)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&partial, path)
    };
    write().inspect_err(|_| {
        // What matters is the error that got here.
        let _ = fs::remove_file(&partial);
    })
}

fn write_show(path: &Path, show: &Show) -> Result<(), ShowError> {
    let bytes = encode(SHOW, StoredShow::new(show, path.parent()))?;
    // Undoes a save the operator regrets. A damaged file must not replace the last good copy.
    if let Ok(previous) = fs::read(path)
        && decode::<StoredShow>(SHOW, &previous).is_ok()
        && let Err(error) = write_whole(&with_suffix(path, ".bak"), &previous)
    {
        tracing::warn!(%error, "previous version of the show not kept");
    }
    write_whole(path, &bytes).map_err(ShowError::Write)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShowStatus {
    /// `None` if it was never saved.
    pub path: Option<PathBuf>,
    /// The file was deleted, renamed or is out of reach: the show is only in the recovery copy.
    pub missing: bool,
    /// There are changes that are only in the recovery copy.
    pub unsaved: bool,
    /// Why the recovery copy could not be read or is not being kept.
    pub problem: Option<Message>,
}

struct State {
    path: Option<PathBuf>,
    /// Content of the file. `None`: it is known to be different from the show.
    saved: Option<Show>,
    problem: Option<Message>,
}

impl State {
    fn is_missing(&self) -> bool {
        self.path.as_ref().is_some_and(|path| !path.exists())
    }
}

struct Recovery {
    path: PathBuf,
    /// Last content written.
    written: Vec<u8>,
    failing: bool,
    /// Held while the app runs, so that another one does not write to the same file.
    _lock: File,
}

struct Shared {
    sequence: Sequence,
    state: Mutex<State>,
    /// `None` if another StageLock is using it. Locked before `state`.
    recovery: Mutex<Option<Recovery>>,
}

/// The show file that is open and its recovery copy.
#[derive(Clone)]
pub struct ShowKeeper(Arc<Shared>);

fn locked<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ShowKeeper {
    /// Brings back the show of the last session, kept in `data`, and keeps following its changes
    /// until the app exits.
    pub fn spawn(sequence: Sequence, data: &Path) -> io::Result<Self> {
        let keeper = Self::new(sequence, data);
        let autosave = keeper.clone();
        std::thread::Builder::new()
            .name("show-autosave".into())
            .spawn(move || {
                loop {
                    std::thread::sleep(AUTOSAVE);
                    autosave.keep();
                }
            })?;
        Ok(keeper)
    }

    fn new(sequence: Sequence, data: &Path) -> Self {
        let path = data.join("recovery.json");
        let mut state = State {
            path: None,
            saved: Some(Show::default()),
            problem: None,
        };
        let recovery = match lock(data) {
            Ok(lock) => Some(Recovery {
                path: path.clone(),
                written: Vec::new(),
                failing: false,
                _lock: lock,
            }),
            Err(problem) => {
                tracing::warn!(%problem, "no recovery copy in this session");
                state.problem = Some(problem);
                None
            }
        };
        // Even without the lock: the other one may be a session that died and has not left yet.
        match restore(&path) {
            Ok(Some((file, saved, show))) => {
                state.path = file;
                state.saved = saved;
                if let Err(error) = sequence.replace(show) {
                    tracing::error!(%error, "show of the last session not restored");
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "recovery copy not read");
                let kept = with_suffix(&path, ".damaged");
                if recovery.is_some()
                    && let Err(error) = fs::rename(&path, &kept)
                {
                    tracing::warn!(%error, "damaged recovery copy not set aside");
                }
                let text = format!("the last session could not be recovered: {error}");
                state.problem =
                    Some(Message::new("show.notRecovered", text).with("reason", error.explain()));
            }
        }
        Self(Arc::new(Shared {
            sequence,
            state: Mutex::new(state),
            recovery: Mutex::new(recovery),
        }))
    }

    /// False if another StageLock is open, or may be.
    pub fn is_only_app(&self) -> bool {
        locked(&self.0.recovery).is_some()
    }

    pub fn status(&self) -> ShowStatus {
        let state = locked(&self.0.state);
        ShowStatus {
            path: state.path.clone(),
            missing: state.is_missing(),
            unsaved: self.is_unsaved(&state),
            problem: state.problem.clone(),
        }
    }

    fn is_unsaved(&self, state: &State) -> bool {
        state.is_missing() || state.saved.as_ref() != Some(&self.0.sequence.show())
    }

    /// Starts an empty show. Unsaved changes are only lost with `discard`.
    pub fn create(&self, discard: bool) -> Result<(), ShowError> {
        self.change_to(None, Show::default(), discard)
    }

    /// If the file cannot be used, the current show stays as it is.
    pub fn open(&self, path: PathBuf, discard: bool) -> Result<(), ShowError> {
        let show = read_show(&path)?;
        self.change_to(Some(path), show, discard)
    }

    fn change_to(&self, path: Option<PathBuf>, show: Show, discard: bool) -> Result<(), ShowError> {
        let mut state = locked(&self.0.state);
        if !discard && self.is_unsaved(&state) {
            return Err(ShowError::Unsaved);
        }
        self.0.sequence.replace(show.clone())?;
        state.path = path;
        state.saved = Some(show);
        Ok(())
    }

    /// Where the show was saved or opened from.
    pub fn path(&self) -> Option<PathBuf> {
        locked(&self.0.state).path.clone()
    }

    /// Where to save without asking. A file the operator deleted never comes back by itself.
    pub fn save_target(&self) -> Option<PathBuf> {
        self.path().filter(|path| path.exists())
    }

    pub fn save(&self, mut path: PathBuf) -> Result<(), ShowError> {
        if path
            .extension()
            .is_none_or(|extension| extension != EXTENSION)
        {
            path = with_suffix(&path, &format!(".{EXTENSION}"));
        }
        let mut state = locked(&self.0.state);
        let show = self.0.sequence.show();
        write_show(&path, &show)?;
        state.path = Some(path);
        state.saved = Some(show);
        Ok(())
    }

    /// Updates the recovery copy, if something changed.
    pub fn keep(&self) {
        let mut recovery = locked(&self.0.recovery);
        let Some(recovery) = &mut *recovery else {
            return;
        };
        let content = {
            let state = locked(&self.0.state);
            let show = self.0.sequence.show();
            StoredRecovery {
                path: state.path.clone(),
                unsaved: state.saved.as_ref() != Some(&show),
                show: StoredShow::new(&show, None),
            }
        };
        let result = encode(RECOVERY, content).and_then(|bytes| {
            if bytes != recovery.written {
                write_whole(&recovery.path, &bytes).map_err(ShowError::Write)?;
                recovery.written = bytes;
            }
            Ok(())
        });
        let failing = result.is_err();
        if failing == recovery.failing {
            return;
        }
        recovery.failing = failing;
        locked(&self.0.state).problem = result.err().map(|error| {
            tracing::error!(%error, "recovery copy not written");
            let text = format!("changes are only kept if you save them: {error}");
            Message::new("show.notKept", text).with("reason", error.explain())
        });
    }
}

fn lock(data: &Path) -> Result<File, Message> {
    let open = || {
        fs::create_dir_all(data)?;
        File::create(data.join("lock"))
    };
    let failed = |error: io::Error| {
        let error = ShowError::Write(error);
        let text = format!("changes are only kept if you save them: {error}");
        Message::new("show.notKept", text).with("reason", error.explain())
    };
    let file = open().map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => {
            let text = "another StageLock is open or still closing; changes made here are only \
                        kept if you save them";
            Err(Message::new("show.anotherOpen", text))
        }
        Err(fs::TryLockError::Error(error)) => Err(failed(error)),
    }
}

type Restored = (Option<PathBuf>, Option<Show>, Show);

/// File of the show, its content and the show as it was.
fn restore(path: &Path) -> Result<Option<Restored>, ShowError> {
    let bytes = match fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        bytes => bytes.map_err(ShowError::Read)?,
    };
    let stored: StoredRecovery = decode(RECOVERY, &bytes)?;
    let show = stored.show.resolve(None);
    let Some(file) = stored.path else {
        let saved = (!stored.unsaved).then(Show::default);
        return Ok(Some((None, saved, show)));
    };
    if !stored.unsaved {
        // The file may have been replaced since, by a version prepared on another computer.
        match read_show(&file) {
            Ok(show) => return Ok(Some((Some(file), Some(show.clone()), show))),
            Err(error) => tracing::warn!(?file, %error, "show file not read; using the copy"),
        }
    }
    Ok(Some((Some(file), None, show)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::click::tempo::{TempoChange, TempoMap};
    use crate::audio::engine::Engine;
    use crate::audio::engine::mixer::{OutputRoute, TrackSettings};
    use crate::audio::engine::timeline::{Action, AtEnd, Repeat};
    use crate::audio::loader::test_files::TempDir;
    use crate::audio::sequence::{Marker, TrackEntry, Trim};

    /// With something in every field.
    fn full(root: &Path) -> Show {
        let track = |output| TrackSettings {
            gain: 0.7,
            muted: true,
            solo: false,
            output,
        };
        let change = |bar, bpm, gradual| TempoChange {
            bar,
            beat: 0,
            bpm,
            beats: 6,
            unit: 8,
            gradual,
        };
        let settings = EntrySettings {
            gain: 1.0,
            tracks: vec![
                TrackEntry {
                    name: "Bateria é.wav".into(),
                    settings: track(OutputRoute::Pair(2)),
                    while_held: None,
                },
                TrackEntry {
                    name: "guide.mp3".into(),
                    settings: track(OutputRoute::Mono(4)),
                    while_held: None,
                },
            ],
            at_end: AtEnd::ContinueAfter(96_000),
            actions: vec![
                Action::Stop { at: 480_000 },
                Action::Repeat(Repeat {
                    start: 48_000,
                    end: 96_000,
                    passes: None,
                }),
            ],
            markers: vec![Marker {
                name: "Refrão".into(),
                at: 96_000,
            }],
            tempo: Some(TempoMap {
                first_beat: 1234,
                changes: vec![change(0, 98.6, true), change(8, 120.1, false)],
            }),
            trim: Trim::default(),
            without_click: false,
            sample_rate: 48_000,
        };
        Show {
            songs: vec![
                (root.join("songs").join("1"), settings),
                (root.join("2"), EntrySettings::default()),
            ],
            click: ShowClick {
                gain: 0.7,
                muted: true,
                output: Some(OutputRoute::Mono(5)),
            },
            click_files: ClickFiles {
                strong: Some(root.join("strong.wav")),
                weak: None,
            },
        }
    }

    fn keeper(data: &Path) -> ShowKeeper {
        ShowKeeper::new(Sequence::idle(Engine::default()), data)
    }

    fn songs(keeper: &ShowKeeper) -> usize {
        keeper.0.sequence.show().songs.len()
    }

    fn add_song(keeper: &ShowKeeper) {
        keeper
            .0
            .sequence
            .insert(0, "song".into(), EntrySettings::default(), false)
            .expect("insert");
    }

    #[test]
    fn a_saved_show_opens_exactly_as_it_was() {
        let dir = TempDir::new();
        let path = dir.join("tour.stage");
        let mut show = full(dir.path());
        show.songs[0].1.gain = 1.5;
        show.songs[0].1.tracks[0].while_held = Some(true);
        show.songs[1].1.without_click = true;
        show.songs[0].1.trim = Trim {
            start: 24_000,
            end: Some(480_000),
            beats: 1,
        };
        show.songs[1].1.at_end = AtEnd::Overlap(48_000);
        write_show(&path, &show).expect("save");
        assert_eq!(read_show(&path).expect("open"), show);
    }

    /// Never change this file: it is what version 2 of the format wrote.
    #[test]
    fn shows_saved_by_version_2_always_open() {
        let bytes = include_bytes!("../tests/fixtures/show_v2.stage");
        let stored: StoredShow = decode(SHOW, bytes).expect("decode");
        assert_eq!(stored.resolve(None), full(Path::new("C:/show")));
    }

    #[test]
    fn songs_are_found_after_the_folder_moves_and_after_only_the_show_moves() {
        let dir = TempDir::new();
        let (old, new) = (dir.join("old"), dir.join("new"));
        fs::create_dir_all(old.join("songs/1")).expect("create");
        fs::create_dir_all(&new).expect("create");
        write_show(&old.join("a.stage"), &full(&old)).expect("save");

        fs::copy(old.join("a.stage"), new.join("a.stage")).expect("copy");
        let show = read_show(&new.join("a.stage")).expect("open");
        assert_eq!(show.songs[0].0, old.join("songs").join("1"));

        fs::create_dir_all(new.join("songs/1")).expect("create");
        let show = read_show(&new.join("a.stage")).expect("open");
        assert_eq!(show.songs[0].0, new.join("songs").join("1"));
    }

    #[test]
    fn a_file_that_is_no_good_is_refused_and_the_show_stays() {
        let dir = TempDir::new();
        let keeper = keeper(&dir.join("data"));
        add_song(&keeper);
        let good = encode(SHOW, StoredShow::new(&full(dir.path()), None)).expect("encode");
        let newer = String::from_utf8_lossy(&good).replace("\"version\": 5", "\"version\": 6");
        type Check = fn(&ShowError) -> bool;
        let cases: [(&[u8], Check); 5] = [
            (&good[..good.len() / 2], |e| {
                matches!(e, ShowError::Damaged(_))
            }),
            (newer.as_bytes(), |e| matches!(e, ShowError::Newer)),
            (b"", |e| matches!(e, ShowError::NotShow)),
            (b"RIFF", |e| matches!(e, ShowError::NotShow)),
            (b"{\"songs\": []}", |e| matches!(e, ShowError::NotShow)),
        ];
        let path = dir.join("bad.stage");
        for (bytes, expected) in cases {
            fs::write(&path, bytes).expect("write");
            let error = keeper.open(path.clone(), true).expect_err("refused");
            assert!(expected(&error), "{error}");
            assert_eq!(songs(&keeper), 1);
        }
    }

    #[test]
    fn a_failed_save_keeps_the_previous_file() {
        let dir = TempDir::new();
        let path = dir.join("a.stage");
        let show = full(dir.path());
        write_show(&path, &show).expect("save");
        // The new content cannot be written.
        fs::create_dir(with_suffix(&path, ".tmp")).expect("block");
        let result = write_show(&path, &Show::default());
        assert!(matches!(result, Err(ShowError::Write(_))));
        assert_eq!(read_show(&path).expect("open"), show);
    }

    #[test]
    fn saving_keeps_the_previous_version() {
        let dir = TempDir::new();
        let path = dir.join("a.stage");
        let backup = with_suffix(&path, ".bak");
        let show = full(dir.path());
        write_show(&path, &show).expect("save");
        assert!(!backup.exists());
        write_show(&path, &Show::default()).expect("save");
        assert_eq!(read_show(&backup).expect("open"), show);

        // A damaged file does not take the place of the good copy.
        fs::write(&path, b"{").expect("damage");
        write_show(&path, &Show::default()).expect("save");
        assert_eq!(read_show(&backup).expect("open"), show);
    }

    #[test]
    fn a_session_that_ends_without_saving_goes_on_in_the_next() {
        let dir = TempDir::new();
        let first = keeper(dir.path());
        assert!(!first.status().unsaved);
        add_song(&first);
        assert!(first.status().unsaved);
        first.keep();
        drop(first);

        let second = keeper(dir.path());
        assert_eq!(songs(&second), 1);
        assert!(second.status().unsaved);
        assert_eq!(second.status().problem, None);

        // Without the extension, it is added.
        second.save(dir.join("tour")).expect("save");
        let path = dir.join("tour.stage");
        assert_eq!(second.path(), Some(path.clone()));
        assert!(!second.status().unsaved);
        second.keep();
        drop(second);

        // Without unsaved changes, what counts is the file, which may have been replaced.
        write_show(&path, &full(dir.path())).expect("replace");
        let third = keeper(dir.path());
        assert_eq!(songs(&third), 2);
        assert!(!third.status().unsaved);
        third.keep();
        drop(third);

        // If the file is gone, the copy is still there.
        fs::remove_file(&path).expect("remove");
        let fourth = keeper(dir.path());
        assert_eq!(songs(&fourth), 2);
        assert!(fourth.status().unsaved);
    }

    #[test]
    fn a_deleted_file_is_not_saved_again_without_asking() {
        let dir = TempDir::new();
        let path = dir.join("tour.stage");
        let keeper = keeper(&dir.join("data"));
        add_song(&keeper);
        keeper.save(path.clone()).expect("save");
        assert_eq!(keeper.save_target(), Some(path.clone()));
        assert!(!keeper.status().missing);

        fs::remove_file(&path).expect("remove");
        assert_eq!(keeper.save_target(), None);
        let status = keeper.status();
        assert!(status.missing && status.unsaved);
        // The only copy left is not lost by accident.
        assert!(matches!(keeper.create(false), Err(ShowError::Unsaved)));

        keeper.save(dir.join("other.stage")).expect("save");
        assert!(!keeper.status().missing);
        assert!(!path.exists());
    }

    #[test]
    fn unsaved_changes_are_only_lost_on_purpose() {
        let dir = TempDir::new();
        let keeper = keeper(dir.path());
        add_song(&keeper);
        assert!(matches!(keeper.create(false), Err(ShowError::Unsaved)));
        assert_eq!(songs(&keeper), 1);
        keeper.create(true).expect("create");
        assert_eq!(songs(&keeper), 0);
        assert!(!keeper.status().unsaved);
    }

    #[test]
    fn a_damaged_recovery_copy_is_reported_and_set_aside() {
        let dir = TempDir::new();
        fs::write(dir.join("recovery.json"), b"{\"for").expect("write");
        let keeper = keeper(dir.path());
        assert!(keeper.status().problem.is_some());
        keeper.keep();
        let kept = fs::read(dir.join("recovery.json.damaged")).expect("read");
        assert_eq!(kept, b"{\"for");
    }

    #[test]
    fn a_second_app_never_writes_over_the_copy_of_the_first() {
        let dir = TempDir::new();
        let first = keeper(dir.path());
        add_song(&first);
        first.keep();
        let copy = fs::read(dir.join("recovery.json")).expect("read");

        let second = keeper(dir.path());
        assert!(second.status().problem.is_some());
        second.create(true).expect("create");
        second.keep();
        assert_eq!(fs::read(dir.join("recovery.json")).expect("read"), copy);
    }

    #[test]
    fn a_recovery_copy_that_cannot_be_written_is_reported_until_it_can() {
        let dir = TempDir::new();
        let keeper = keeper(dir.path());
        let block = dir.join("recovery.json.tmp");
        fs::create_dir(&block).expect("block");
        keeper.keep();
        assert!(keeper.status().problem.is_some());
        fs::remove_dir(&block).expect("unblock");
        keeper.keep();
        assert_eq!(keeper.status().problem, None);
    }
}
