# Architecture

How StageLock is built and the decisions that are not obvious from the code. The rules every change must follow are in the [contributing guide](../CONTRIBUTING.md); the roadmap is in [TASKS.md](../TASKS.md).

## Overview

- **`src/`**: the UI, in React. It sends commands and polls the status; it never takes part in producing audio.
  - `engine.ts`: the backend commands. `status.ts`: what is polled, and how often. `stage/`: the only screen, where the show is prepared and run.
- **`src-tauri/src/lib.rs`**: the commands the UI can call.
- **`src-tauri/src/show.rs`**: the show file and the recovery copy.
- **`src-tauri/src/settings.rs`**: the settings of this computer, such as the audio interface.
- **`src-tauri/src/pedal.rs`**: the MIDI ports of the pedal. What each press does is chosen in the UI (`stage/pedal.ts`).
- **`src-tauri/src/message.rs`**: errors and warnings for the operator, as codes the UI translates.
- **`src-tauri/src/audio/`**:
  - `control.rs`: the `audio-control` thread, which owns the devices, opens the output and recovers it when it is lost.
  - `device.rs`, `asio_probe.rs`: listing of the interfaces.
  - `asio_panel.rs`: the panel of the ASIO driver in use. `asio_sdk.rs`: what the app uses from the ASIO SDK and `asio-sys` does not expose.
  - `loader/`: reads, decodes and resamples the stems into memory, and keeps them there. It also examines the files of songs that are not loaded.
  - `sequence.rs`: order of the show, settings of each song and preloading.
  - `click/`: tempo map and click sounds.
  - `engine/`: transport, clock, mixer, timeline and life tone. `engine/render.rs` is what runs in the audio callback.
  - `watchdog.rs`: silences the life tone when the engine fails.
  - `console.rs`: closes the output on Ctrl+C, during development.
  - `awake.rs`: keeps the screen on while the output is open.

## Sequence and timeline
- **While a song is playing, jumps, markers and corrections wait for the bar or, if the operator chooses, for the next beat.** Only Stop and Pause are immediate.
- The current and the next song are pinned in physical memory (`loader/pin.rs`), so a long pause cannot send them to the disk. Only them: the rest of the memory stays free for the system. If Windows refuses, the operator is warned, the songs are read every 30 s and it is asked again.
- A song has up to 32 tracks, mono or stereo. A folder with more is refused before any file is opened, never loaded in part.
- Songs are stored in 24 bits (`loader/pcm.rs`), which takes 25% less memory than `f32` and loses nothing from files of up to 24 bits. The mix is in `f32`, and the callback converts each sample as it reads it. A channel with peaks above 0 dBFS stays in `f32`: 24 bits would clip it.
- A song that is not ready is never skipped, and nothing starts by itself after a stop caused by it.
- **The whole show is examined, not only what fits in memory** (`loader/check.rs`), even before an output is open:
  - First the properties of the files of every song, right before loading each one. Then every file that was not loaded is decoded to the end and discarded, one at a time, since some damage only shows there. That second part waits while a song plays, to leave the disk alone.
  - It runs on the loading thread, so it never competes with a load, and any change in the sequence interrupts it.
  - A song that is in memory still plays if its files are gone: this is a warning, not a failure.
  - The waveform of each track (`loader/waveform.rs`) comes from the same reading or, in a song that loads, is computed right after it, when it can already play: 50 peaks per second, whatever the sample rate. It stays with the examination, so a song that leaves the memory can still be drawn. The tracks are kept apart, so the screen can leave out the muted ones, the guide or a click.
  - Outputs and memory are not part of the examination: they are worked out at every status, so they follow the interface, the order and the other programs.
- Whether a song fits is judged by its real size: what the songs can use is the free memory plus what the loaded ones take, minus 1 GB for the system. Two songs in a row must fit together. It is only a warning: the loader checks the memory again by itself.
- **Songs may overlap** (`AtEnd::Overlap`): the next one starts some seconds before the end of this one and becomes the current song, with its click, mixer and position. The previous one (`Tail`, in `engine/render.rs`) goes on underneath until its end, without the click of the show or its own timeline.
  - Pause and Stop act on both. Live Rescue and moving the position, only on the current one.
  - A correction still to happen in the first song comes before the overlap: holding or going back delays it. If the operator lands past the point, or releases after it, the next song enters already ahead, so the distance between the two is always the one that was prepared.
  - If the next song is not ready at that point, this one goes on and the next one starts from its beginning at the end, as if there were no overlap.
  - Only two songs sound at once: a third one waits for the end of the second. If the second ends first and the show would stop there, it stops when both have ended.
  - Songs that use the same outputs are summed.
  - If the interface is lost, only the current song stays paused: the previous one does not come back.
- The stops, the repeated sections and the tempo map reach the engine ready made, so they only change with the song stopped or paused (`Sequence::replan`), which puts it back in the engine at the same position. A change that could not be played is refused and nothing changes, also in a song that is not loaded, as soon as its length is known. Markers and what happens at the end may change at any time.
- Tracks are bound to outputs by **file name**, never by index: a missing file would send the guide to the audience.
- The callback advances through the queue by itself. The `Engine` only finds out later (`Control::sync`), so commands about a song carry its `SongId`.
- There is one click for the whole show (`ShowClick`): sound, volume, mute and output. Each song only has its tempo, which Live Rescue needs even with the click muted, and may leave the click out (`without_click`), since some recordings already have one. Until an output is chosen, the click is silent and the songs still play.
- The click is a `Deck` track computed only from the song position (`audio/click`), with no state of its own. The map becomes a table of beats outside the callback.
- BPM is always quarter notes per minute. A tempo change may be on any beat; a time signature change, only at the start of a bar. In gradual changes, the BPM varies equally every second, as in REAPER (`gradual_changes_match_reaper`).
- With a tempo map, `hold_bars`, `jump_bars` and `go_to_marker` without `at` act at the end of the current bar and land on a downbeat.
- On the next beat (`RescueMoment::Beat`), the operator presses on the last beat of the stage or right after it. The next beat of the tracks becomes beat 1, so the downbeat moves:
  - Without enough notice, the jump is on the beat after, still to a beat 1: landing on beat 2 to keep the count sounded as if the song had not gone back.
  - Going back 1 means the last beat 1 before the jump, and skipping ahead 1, the first one after it. At the end of the bar, skipping ahead 1 skips a whole bar, which could not fix a stage that is less than a bar ahead. On a downbeat of the tracks, both move a whole bar.
  - Holding goes to the start of the current bar and repeats from there.
  - In a repeating section, a jump that falls after its end happens in the next pass.
- **Holding in silence** is a choice of the operator, off by default: a held bar may sound like a stuck recording, but a band that leans on the tracks would lose them. The tracks go silent when the song first goes back, never in the middle of a bar, and come back in full on the downbeat or, by choice, over one bar.
  - The click of the show always goes on. Each track has its own choice, saved with the song (`while_held`). Until it is made, the names of the files decide: the guide and the clicks go on.
  - The tracks that go on are sent with the order to hold (`HoldSilence`), so a change only applies to the next one and nothing starts or stops in between.
- The volume of a song (`EntrySettings::gain`) multiplies the volume of each of its tracks in the mixer. It does not change the click of the show, which is the same in every song. The engine takes up to about +12 dB, but its fader stops at +6 dB, like the ones of the tracks: two scales, one over the other, were confusing. A song saved above that keeps its volume until the fader is moved.
- The master (`engine/master.rs`) is the volume of each physical output, after the mix and before the clipping limit. It only attenuates, and the life tone does not go through it. The volumes belong to the output number and survive a change of song or interface.
- Lock order: show, sequence, then engine. Never the reverse.

- **The start and the end of a song may be cut** (`Trim`, in `sequence.rs`), since a silence or an extra beat left over is the first thing that whoever comes from audio editing looks for. Only the two ends: this is not an audio editor.
  - The files never change, and the whole song stays in memory: the cut comes back by dragging, at once. Every position is still counted from the start of the files, so the markers, the sections and the waveform do not move. Each song only has its own start and end (`Kept`, in `engine/timeline.rs`), and everything that used zero and the length uses them.
  - What is in a cut part is kept, without effect. A section that only partly fits has none either: shorter, it would not be what was prepared.
  - The tracks fade for 2 ms inside each cut (`Edges`, in `engine/mixer.rs`), by the position alone: a longer fade would soften an attack right at the cut. The click does not fade.
  - A bar starts at the cut. The first beat moves by less than a bar, since whole bars do not change the count, and every tempo change stays where it is in the recording. How many beats it moved is saved (`Trim::beats`), so that it goes back with the cut. This is not done with a gradual change from the start, which would change the tempo, nor past a new time signature, where the count starts again by itself. What was cut is not counted in the numbers of the bars.

## Show file
- The operator saves the show by hand: a mute in an emergency on stage must not change what was prepared. Even so, nothing is lost: a recovery copy, in the data folder of the app, gets every change within a second, also while a song plays, and the next start goes on from it.
- The file has the songs and the click of the show. The interface, the master and the life tone belong to the computer and the venue, so they stay out.
- The last interface opened is a setting of the app (`settings.json`, in its data folder), opened again at the next start. It is tried once, and never replaced by another one: that could send the guide to the audience. A second StageLock does not open it by itself, as that could interrupt the show of the first one.
- Its extension is `.stage`.
- If the file is gone, the show goes on from the recovery copy, with a warning, but Save asks where to put it: a file the operator deleted never comes back by itself.
- It is JSON, with a format version. New fields are optional, and `tests/fixtures/show_v2.stage` must always open. The version only goes up when an older app would lose something by opening the file: it refuses to. Version 2 added the volume of each song and made the click a single one. Version 3 added songs that overlap. Version 4 added the tracks that go on while holding in silence. Version 5 added the cuts at the start and at the end of a song: an older app would play what was cut. Files of version 1 are not converted: their songs open without a tempo, and the click without an output.
- Each folder is stored twice: from the folder of the show, which comes first, and in full. It opens after moving everything together or only the show.
- Every write goes to a temporary file that then takes the place of the old one, and saving keeps the previous version in a `.bak` file.
- Opening another show is refused while a song plays. One that is paused leaves the engine (`Engine::unload`), so Play can never sound a song of the previous show.
- A song whose outputs are still being chosen is a `draft`: it loads, but is not part of the show.
- Only one app at a time keeps the recovery copy. `STAGELOCK_DATA_DIR` changes its folder, for the tests.

## Screen
- Everything about the show comes from the backend, so reloading the screen loses nothing. Each status is only asked for again after the previous answer, and each fader sends one value at a time.
- Space, the arrows, Esc and the numbers from 1 to 9, which go to the markers in the order they are heard, always do the same, whatever has the focus, except while typing a number: after pressing Go back with the mouse, Space must pause, not go back again.
- The buttons of Live Rescue have only icons (`RescueIcon`): a line is where a bar starts, with a flag if it has a marker, and the arrow is where the song goes. Words were read as the previous and the next song, and curved arrows, as undo and redo. A number of bars for each action, with buttons to change it, looked like a number field and not like something to press in a hurry.
  - Each one moves 1 bar. Pressed again while the jump waits, one more.
  - Hold shows what the press does, like Play and Pause: while it repeats, the way out. After that, only its outline stays lit until the section ends.
  - The previous marker is the start of the part being heard or, during its first bar, the part before. While the song plays, this is counted in bars, since jumps land on the start of one (`neighborsOf`, in `stage/plan.ts`).
  - Undoing a correction was built and removed: it was not worth one more button. The opposite one corrects a mistake, and Esc cancels a jump that still waits.
- A pedal (`stage/pedal.ts`) is either a keyboard, for the system, or MIDI, and any of its presses may be learned for an action. A key it takes no longer does what it did. It acts through the screen, like the buttons, so it follows the same choices.
  - Only the MIDI ports in use are open, since a port may not be shared with other programs. All of them are, only while a press is being learned. They are searched for every 2 s, so a pedal that was disconnected comes back by itself.
  - Two equal presses within 60 ms are one: a worn switch would hold and release at once.
- The screen follows the show: when the next song starts by itself, the song that ended is no longer selected and the mixer shows the new one. Another song, selected to be prepared, stays.
- Pressing a song in the list puts it on the stage if nothing plays, so it can be seen, edited and played. If another one was paused, a button goes back to it, at the same position. While a song plays, pressing another one only selects it, and the mixer shows it: the timeline and the controls always belong to what sounds. A double click also opens the settings of the song. Nothing in the list starts a song, so that it never happens by accident: only Play does. One that is still loading goes to the stage when it is ready, unless something starts playing before.
  - With the song stopped, selecting without putting it on the stage was considered and ruled out: the mixer would show one song and Play would start another.
  - In the list, the song on stage has an amber background, with the Play icon instead of its number while it plays, and the selected one has an outline. With two backgrounds, the selected one stood out more, and a song that was both looked like only one of them.
  - The song on stage can be removed, or have its tracks updated, unless it is playing. It leaves the engine: when removed, the next one takes its place, or the previous one at the end of the show; when updated, it comes back at its beginning.
- Bars, beats and the length of a song come from the backend (`song_beats`), so the screen never works out the tempo map differently from the click.
- A new song comes with the outputs of the song before it, for the tracks with the same file name. If one of those outputs cannot be used now, none is suggested: falling back to 1-2 could send the guide to the audience.
- What may have been forgotten in a song (`pendingOf`, in `units.ts`) is found by comparing it with the others, and nothing about it is saved: a show without any tempo is that way on purpose. A song that stops when most of the others go on was pointed out too, and this was removed: it is usually a pause to talk to the audience, and the list already shows which songs are joined.
- Commands without `async` run on the window's thread. Only the short ones, such as the transport, stay there, which keeps their order; whatever uses the sequence may wait or free gigabytes.
- The level meters are cleared when read (`live_status`), so no peak is lost between two reads. They must have a single reader.
- While the song plays, moving the position bar waits for the bar too (`jump_to_bar_of`). `seek` acts at once and is only for a stopped or paused song.
- The timeline of the song (`stage/tape.ts`) slides at the pace of the monitor, by fractions of a pixel. Drawing it on every frame used about twice the CPU, and at 30 drawings per second it visibly jerked: a stretch longer than the screen is drawn in two canvases, already played and still to come, only when it runs out or something changes, and in between only their position moves. Between two reads of the status it runs by itself and is corrected little by little, and it takes the output latency into account. A jump shows up at once. At the start and at the end of a song the waveform stands still and the line of the present moves instead, so there is never an empty space.
  - The waveform leaves out the silent tracks, the guide and the clicks, found by file name, and its height is relative to the loudest part of the song. Quiet sounds are drawn a little taller than they are (`CURVE`), or a few loud hits would flatten the rest. The stronger shape inside the peaks is an estimate of how loud it sounds, worked out from them.
  - The callback only tells that a jump is waiting. Where it lands comes from the last order sent (`Control::last_jump`), so nothing was added to the callback.
- **The stage plays and the editor edits.** The timeline of the stage (`stage/Timeline.tsx`) only shows what was prepared: pressing a marker goes to it, and pressing the waveform moves a song that is not playing. What was cut is not there: the song starts and ends at its cuts.
  - Everything that changes the song is in the editor (`stage/Editor.tsx`): the right button opens a menu, the keys M, S, R, T and N add, and what is there is dragged by its name. What each edit does is in `stage/plan.ts`, without the screen.
  - On the stage, the tempo is a line over the waveform, below the names of the markers. In a lane of its own, as in the editor, it was out of sight when the window was short. Only the value is written, with its unit: the line already shows that it changes.
  - It opens from the pencil, from the settings of any song and, at the place pressed, with a double click on the waveform of the stage. That one does nothing while the song plays, so that the editor never covers the show by accident.
  - Editing on the stage too was built and removed. Some things could only be done in the editor, such as setting the first beat, so there were two places to learn, and something prepared could be dragged by accident between two songs.
  - The editor chooses what plays and when, but never touches the sound: cuts in the middle, moving a track against the others, effects and equalization are out.
  - There is no Apply: each change is sent when it is released, and can be undone with Ctrl+Z.
  - The keys add at the position of the song, which allows adding markers in time with the music, and the menu, at the place pressed. Both use the nearest bar.
  - While the song plays, nothing can be dragged, the key M is the only one that adds, and pressing the waveform does nothing, except on the name of a marker on the stage: an edit must never become a jump.
  - Dragging the ruler moves the view and, up or down, changes the zoom. The wheel and Ctrl with the wheel do the same, and a double click on the ruler goes back to normal. While the song plays, the view follows it again after 4 s.
  - What is dragged snaps to the bar and, with Ctrl, goes anywhere, in hundredths of a second and 10 times slower than the pointer, since a pixel is more than a hundredth. Shift was tried: pressed a few times, it makes Windows offer Sticky Keys. When Ctrl is released, it snaps again once the pointer moves a few pixels, so that releasing it just before the button does not lose the adjustment. The name of the next song's point has how long it overlaps, to be seen while dragging. Choosing between bar, beat and nothing was one more thing to remember before each drag, and was removed: a beat can be typed. The first beat, where the bars come from, goes from beat to beat, and so does the next song, which may start with a pickup. On a bar it is exact, or two songs with a beat would sound doubled, and only what is shown is rounded.
  - The two ends of the song are handles, dragged to cut it (`EdgeHandle.tsx`). The end goes from bar to bar, and the start from beat to beat, since the bars may still be wrong there. What is cut stays in sight, dimmed.
  - Markers, stops and sections are kept in frames of the recording, not in bars: a new tempo moves the bars under them. A section left off the beats would break the count, so it is pointed out, never moved by itself.
- Until the app draws its screen, `index.html` shows the logo on the background of the app (`backgroundColor` in `tauri.conf.json`): the WebView would be white.
- Dialogs are in the middle of the window and cover the setlist and the song, but never the controls: Stop, Pause and Live Rescue must always be at hand. The interface dialog is the exception: it does not open while a song plays and, while it is open, the controls, their keys and the pedal do nothing, except for Esc. Esc first cancels a waiting jump, and only then closes what is open.
- The warnings are between the name of the song and its markers: the markers and the timeline are the same thing at two scales, so nothing goes between them. The urgent ones, about the engine, the interface and the life tone, are repeated in the dialogs, which cover them (`CoveredAlerts`).
- The app draws its own title bar (`stage/TitleBar.tsx`), except for the buttons of the window on macOS (`tauri.macos.conf.json`). It has what belongs to the app: the interface and the life tone, always in sight, and the settings. What belongs to the show stays with the setlist. The menu bar of the system was ruled out: while it is open, the shortcuts of the show would not work.
- Pressing outside a small panel (`Popover`) closes it, and that press still counts: Stop never needs two.
- The interface dialog opens by itself only at the start, when no interface was ever chosen or the last one does not open. If it is lost later, there is just a warning while the app reconnects: a dialog would cover the song in the middle of the show.
- The meter of each track comes from its waveform, at the position being played and with the volumes applied: the engine only measures what leaves each output. The ones of the outputs are real.
- The mixer has two layouts (`InRows`, in `Mixer.tsx`), chosen by the operator and kept on this computer:
  - In rows, the default, there is room for long names, and the volume of the song is next to its name. There are no scale numbers, since the value is next to each fader, and the meter is small. With more than 2 pairs of outputs, they are in rows too, and a button gives them most of the width for a while.
  - The outputs have only numbers there. Their names, next to the numbers, were tried and removed: with a driver such as ASIO4ALL, which repeats long names, they cluttered the whole mixer. They appear while choosing an output and with the mouse over it.
  - With more than 2 pairs, the ones that nothing uses are in a single line, which opens when pressed. A pair is only there if no song, not even a muted track, nor the click or the life tone uses it, and its volume was not changed: nothing that changes the sound is hidden.
  - In columns, the scale between a fader and its meter is for both, so they must stay aligned (`CAP`).
- When the window is short, the mixer and the waveform shrink: the controls must never leave the screen.
- Changing the tempo in the settings of a song only replaces its first change: the others stay.
- Going from one interface to another is choosing it and pressing OK, without having to stop using the first one. While an ASIO driver is in use, the others are listed only by name (`AsioInventory`), since querying them could interrupt it: they are queried after it is closed. If the chosen one does not open, none stays open, and the dialog tells why.
- Some interfaces have a physical switch for the sample rate, such as the DUO-CAPTURE EX, and only take the rate it is set to. If the one asked for is not possible, when the operator opens it or when the app starts, it opens with the nearest one. An interface lost during the show only comes back at the same rate.
- The interface dialog also lists what cannot be used now, with the reason only when it is chosen. It must be found again before it can be used.
- On Windows, the interface dialog has no buffer: it is asked for the default of the driver, which is set in its panel, and on WASAPI the system decides. On macOS there is a field.
- A button opens the panel of the ASIO driver, with the interface in use, as in other audio programs. A change there may stop the sound, so it is refused while a song plays or the life tone is on, and nothing plays until the panel is closed (`Engine::block_for_panel`), whatever asks for it: the screen, a key or the pedal.
  - The panel was first opened in a helper process, which needed the interface to be released before. It was not worth it: with nothing playing, a panel that hangs cannot stop a show.
  - The app finds out that it was closed by its windows, in the app itself (ASIO4ALL) or in a program the driver starts (Roland). One opened from outside the app is not noticed.
  - The driver is stopped while its panel is open, but stays loaded (`OpenOutput::stop_driver`), and the output is always reopened 0.5 s after it is closed, shown as opening. While it runs, even in silence, the DUO-CAPTURE EX answers any change with "device currently used by another application". Closing the output right after a change, instead, crashed a test program inside the driver, which then only worked after the USB cable was reconnected.
  - The same message appears if another program has the Windows sound of that interface open, even in silence. Only closing that program helps.
- While the interface opens, a cover blocks the whole screen (`OpeningCover`). Never while one that was lost is being recovered: that may take long, and the show needs its controls. Changing or closing the output closes the panel first.
  - With ASIO4ALL, the sound card of a laptop was twice silent in every program until Windows restarted: after tests that killed helper processes, and after someone opened the advanced options of its panel. The cause is not known.
- The outputs are shown by number, and, where one is chosen, next to it is the name given by the driver, which ASIO tells when the interface is opened. WASAPI has none, and the ones of CoreAudio are not read yet. The tracks are still bound to numbers: names may repeat or change with the driver.
- The time of a Live Rescue is measured by the master clock, from the arrival of the command to the exact frame where the callback changed course, plus the latency the driver reports. The few milliseconds from the press to the backend are not counted.

## Tech stack
Minimum versions checked on 2026-12-27. `Cargo.lock` and `pnpm-lock.yaml` are always committed.

- **Backend / Core Engine:** Rust 1.101.0 (pinned in `rust-toolchain.toml`), Edition 2024.
- **App shell:** Tauri 2.13 (do not use 3.0 while it is alpha).
- **Real-time audio:** `cpal` 0.18.2: ASIO and WASAPI on Windows (features `asio` + `realtime`), CoreAudio on macOS.
- **Decoding:** `symphonia` 0.6 (WAV/AIFF/FLAC/MP3), always ahead of time and in memory. `hound` only in tests, to generate WAVs.
- **Resampling:** `rubato` 5, always offline (while loading).
- **Available RAM:** `sysinfo` 0.40 (only the `system` feature), for the loading memory budget.
- **Lock-free communication:** `rtrb` 0.4 (SPSC) and `std::sync::atomic`.
- **Errors and logs:** `thiserror` 2 and `tracing` (never in the audio callback).
- **Video (Phase 3):** `libmpv` in its own native window, outside the WebView, with hardware decoding (D3D11VA / VideoToolbox). The bindings crate will be chosen in a spike at the start of the phase.
- **Folder picker:** `tauri-plugin-dialog` 2, used only from Rust, so the UI needs no extra permission.
- **Windows APIs:** `windows-sys` 0.61, to lower the loading priority, keep the screen on and pin the songs in memory.
- **Real-time tests:** `assert_no_alloc` 1.1 (tests only, without the default feature, which disables it in release). The allocator is in `src/test_alloc.rs`.
- **MIDI:** `midir` 0.11, for the pedal and, in Phase 4, the synchronization.
- **Network / Sync (Phase 4):** `rosc` 0.11 (OSC over UDP).
- **Frontend / UI:** React 19, TypeScript 7, Vite 8, Tailwind CSS 4 (`@tailwindcss/vite`), Vitest 5, pnpm 12. High-contrast interface for the stage.
- **Icons:** `lucide-react` 1 (ISC). Only the ones listed in `stage/icons.tsx` go into the app.
- **JS lint / formatting:** Biome 2 (`typescript-eslint` does not support TypeScript 7 yet).

Only add dependencies when the current task needs them.

## Known limitations of `cpal` 0.18.2 (review on every update)
- The ASIO backend uses `Mutex` internally. It is the only tolerated exception to rule 2 (see the real-time audio rules in the [contributing guide](../CONTRIBUTING.md)). Assessed in task 1.4c: with the stream open and the fix for #1432, only opening and closing contend for those locks, and rule 7 prevents both during playback. It is not worth vendoring `asio-sys` too; reassess when a `cpal` version ships the new ASIO host (feature `asio-new`, [PR #1331](https://github.com/RustAudio/cpal/pull/1331), already merged into `master`).
- Looking up an ASIO device by ID loads every driver listed before it. Mitigation: a copy of `cpal` in `src-tauri/vendor/cpal` with a small patch, described in `src-tauri/vendor/README.md`. When updating `cpal`, reapply or remove the patch.
- `Stream::pause` on ASIO stops filling the driver buffers. Call `play` only once, on opening; pause is an engine state.
- On WASAPI, Windows calls every 10 ms, whatever buffer is requested, and sometimes skips a call and asks for twice as much in the next one. The app asks for a queue of 40 ms, which absorbs it, and a callback only counts as late when that queue may have run out (`CallbackTimer::with_queue`).
- WASAPI only works in shared mode, limited to the channels of the Windows mixer (usually 2). Multichannel on Windows requires ASIO.
- [#1393](https://github.com/RustAudio/cpal/issues/1393): ASIO timestamps may run away and overflow after ~10 min. Mitigation: rule 5 and `overflow-checks = false` for `cpal` in dev.
- [#1302](https://github.com/RustAudio/cpal/issues/1302): enumerating WASAPI in short-lived threads may crash the process. Mitigation: rule 6.
- [#1432](https://github.com/RustAudio/cpal/issues/1432): changing the buffer in the ASIO panel with the stream open could crash the process. Fixed in the `cpal` copy and submitted upstream ([PR #1489](https://github.com/RustAudio/cpal/pull/1489)): the output is reopened and the song stays paused where it stopped.
- A disconnected interface may stop calling the callback without reporting an error. Mitigation: `audio-control` considers the output lost if the clock stands still for 1 s.
