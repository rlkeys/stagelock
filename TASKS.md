# TASKS.md — Build Roadmap

> **What sets the product apart: Live Rescue.** Getting the tracks and the stage back together live, without breaking the band's timing, when a performance takes a different turn from the recording. It appears in several tasks (1.4d, 1.5, 1.6, 1.8 and 2.6) and deserves new ideas and tests with real songs and people.
> - **Hold:** the vocals have not come in yet; repeat the current bars until released.
> - **Go back:** the stage is behind the tracks; go back some bars or to a marker.
> - **Skip ahead:** the stage is ahead of the tracks or skipped a part; go to the marker where it is.
> - **While a song is playing, jumps and corrections wait for the end of the bar or, if the operator chooses, for the next beat**, joined without pops and with the click on time. There is no option to act immediately. Only Stop and Pause are immediate.
> - Ideas to assess when working on it: a single "Rescue" button that holds the current bars while the operator decides; tapping the verse or marker on the screen to take the band there; a voice in the guide warning the band; detecting through the microphone that the vocals did not come in, only as a warning.

## Phase 1: Multichannel Audio Engine and Master Clock
- [x] **1.1 Initial Tauri v2 + Rust Project Setup:**
  - Install the toolchain (Rust, LLVM 21.x, ASIO SDK).
  - Initialize the Tauri v2 structure with a Rust backend and a React + TypeScript + Tailwind frontend.
  - Set up the base dependencies in `Cargo.toml`: `cpal` (with ASIO), `serde`, `serde_json`, `thiserror`, `tracing` and `hound` (tests only).
  - Expose the `engine_info` command and test that ASIO and WASAPI were compiled in on Windows.
  - Make sure the checks in `CONTRIBUTING.md`, the development window and the release build run without errors.

- [x] **1.2 Device Enumeration and Multichannel Outputs:**
  - Create the permanent `audio-control` thread, owner of all `cpal` access.
  - Create the `audio::device` module to list interfaces (ASIO/WASAPI on Windows, CoreAudio on macOS) with a stable ID, maximum output channels, sample rates and supported buffer sizes.
  - Expose the Tauri command `list_audio_devices`. A faulty driver must not prevent the others from being listed, and ASIO drivers are not queried again while a stream is open.

- [x] **1.3 Stem Loading and Pre-decoding (WAV/AIFF/FLAC/MP3 -> PCM f32):**
  - Add `symphonia` (`wav`, `aiff`, `pcm`, `flac`, `mp3`) and `rubato`, with `opt-level = 3` per crate in dev (compilation on Windows already validated).
  - Create the `audio::loader` module, which reads the files of a song folder, converts them to planar `f32` at the target sample rate (resampling with `rubato`) and stores them in immutable buffers ready for zero-allocation reads.
  - Compute the memory needed before loading and refuse with a clear error if it exceeds the budget. Report progress and allow cancelling.
  - Write unit tests: 16/24/32-bit and float WAV, mono and stereo, AIFF, FLAC, MP3, corrupted files, length after resampling and alignment between stems.

- [x] **1.4a Playback Engine: Callback, Clock and Transport:**
  - Add `rtrb` (compilation on Windows already validated).
  - Create the `audio::engine` module using `cpal` and `rtrb`, with the processing separate from the device so it can be tested without hardware.
  - Open the chosen ASIO driver by name, without loading the ones listed before it (`cpal` 0.18.2 loads them when looking up a device; expect a small patch), and tell `audio-control` when an ASIO stream is open.
  - Keep the `AtomicU64` of delivered frames (Master Clock, monotonic) and the transport position separate.
  - Implement Play / Pause / Stop / Seek with short fades, without pops, and convert to the device's native format.

- [x] **1.4b Mixer and Output Routing:**
  - Per track: volume (linear `f32`/dB, smoothed), mute/solo and explicit routing to any physical stereo pair or mono output (e.g. backing tracks L/R on outputs 1-2, guide on output 3, click on output 4).
  - Protect the output against clipping and invalid values (NaN/infinity). Test mixing to N channels without hardware.

- [x] **1.4c Engine Robustness:**
  - Handle device loss and `StreamInvalidated` with controlled recovery. Count xruns.
  - Validate the processing with `assert_no_alloc` in the tests (RTSan does not support Windows).
  - Reproduce [#1432](https://github.com/RustAudio/cpal/issues/1432) (changing the buffer in the ASIO panel with the stream open) and fix it in the `cpal` copy. (Fixed and validated on the DUO-CAPTURE EX. The original failure was not reproduced with the old version, to avoid corrupting memory on purpose.)
  - Assess removing the `Mutex` from the ASIO callback in `cpal` and `asio-sys`. Offer the fixes upstream. (Assessed: keep the `Mutex`, see `docs/architecture.md`. Fix for #1432 submitted on 2026-12-29: [PR #1489](https://github.com/RustAudio/cpal/pull/1489).)
  - **Performance:** measure the time of each callback against the buffer deadline (worst case and average), without allocating or blocking. Goal: worst case below 50% of the deadline with 12 stereo stems and the interface's smallest stable buffer.
  - **Hangs:** a driver that does not respond when opening or closing must not freeze the UI or leave commands waiting forever; reply with an error after a time limit.
  - **Load during the show:** load the next song, with many stems and resampling, while the current one plays, without xruns or running out of memory.
  - **Memory:** a test that changes songs and reopens the output hundreds of times and confirms that memory returns to its initial level.

- [x] **1.4d Continuous Sequence and Timeline Actions:**
  - Queue of upcoming songs inside the engine. Each song defines what happens at the end: **stop and wait** (default), **continue directly** (joined at the exact frame) or **continue after a while**.
  - Preload as many songs as fit in the RAM budget, not just the next one: a short interlude leaves no time to load the song after it. If the next one is not ready, stop in silence and warn, without glitches.
  - Actions tied to a position in the song, executed by the callback at the exact frame, without a manual command or MIDI: **stop** and **repeat a section** (a fixed number of times or until the operator releases it, leaving at the end of the section). The repeat must join without pops.
  - Reorder, insert or remove songs in the queue without affecting the one playing.
  - Named markers in each song (e.g. chorus, ending), stored with the actions. Jump to one of them without pops: immediately with the song stopped, at a scheduled point while it is playing.
  - Foundation of Live Rescue: **scheduled jump** (on reaching a frame, go to another) and **repeat created during the song**, both joined without pops.
  - Test without hardware: joins and repeats at the exact frame with any block size.

- [x] **1.5 Synthesized Click Generator and Life Tone (1 kHz):**
  - Create the `audio::click` module, which synthesizes the metronome (strong and weak beats from a mathematical oscillator/envelope) based on a map with BPM/time signature changes and on the Master Clock.
  - Optional custom click sound: one file for the strong beat and another for the weak one, converted to the device rate and loaded in memory before Play. If missing or faulty, warn and use the synthesized sound.
  - Each song has its own map, with the position of the first beat (the recording may have silence or a pickup before it). Stems are never stretched: the click adapts to them.
  - The map accepts immediate and gradual tempo changes (accelerando/ritardando) within the same song.
  - Live Rescue: from the map, find the end of the current bar and the equivalent destination of the jump, so that the downbeat falls in the right place.
  - Compute each beat from the absolute position, without accumulating rounding errors.
  - The click follows the song position: it stays on time after a seek, a repeated section and a join between songs.
  - Add an optional dedicated channel for the **life tone (continuous 1 kHz sine)**, routable to any physical output, independent of the transport and the mixer, silenced by a watchdog on a fault.
  - Write unit tests for beat accuracy (including after hours), the 1 kHz tone and the watchdog.

- [x] **1.6 Minimal Test UI for Phase 1 (Audio Bench):**
  - Create a working screen to select the audio interface, load 3 or 4 test files, route each one to different physical outputs, adjust volumes, enable the click (BPM) and the life tone, and test Play / Pause / Stop / Seek without glitches.
  - Live Rescue: simple Hold, Go back and Skip ahead buttons, to try with a real song and measure the time between the press and the correction.
  - Show level meters, xrun counter, latency and position.
  - Master: volume of each physical output, in L/R pairs. (Requested during the tests.)
  - Warn the operator not to open the driver panel during the show: each confirmation cuts the sound for about 1 s and leaves the song paused (in Roland's panel, Apply and OK count as two).
  - No operation (loading, listing, opening an interface) may freeze the screen. Hanging or reloading the UI on purpose must not interrupt the audio. (Tested by ear on the DUO-CAPTURE EX on 2026-12-29, including F5 and a 10 s freeze. Soak of 30 min without xruns or late callbacks, worst load 5.5%.)

- [x] **1.7 Phase 1 Acceptance (Stability Criterion):**
  - Run for 2 hours straight in release, without xruns, with seeks and song changes.
  - Repeat part of it with CPU and disk under load. Memory use, of the app and the WebView, must not grow over the test.
  - Disconnect the interface during playback: the app must not close and the life tone must stop.
  - Record the interface, driver, buffer and result. Phase 2 only starts after approval. (Approved on 2026-12-30 with the DUO-CAPTURE EX on ASIO, 320 frames. Results in `docs/manual-tests.md`.)

- [x] **1.7b WASAPI Queue and Late Callbacks:** (Tested on 2026-12-30; results in `docs/manual-tests.md`.)
  - Windows sometimes skips a 10 ms callback and asks for twice as much in the next one. The sound is not cut, since its queue still has audio, but it counted as late and silenced the life tone, which would hand the show to the backup for nothing.
  - On WASAPI, count a callback as late only when the queue may have run out. ASIO and CoreAudio stay as they are.
  - Ask for a queue of about 40 ms instead of 22: only 2 ms were left when a callback was skipped.
  - Repeat the 35 min acceptance on WASAPI and the 30 min soak on ASIO.

- [x] **1.7c Lighter Than the Alternatives:** (Requested and tested on 2026-12-30; results in `docs/manual-tests.md`.)
  - Find out what limits small buffers and what uses the CPU, and compare with REAPER playing the same 12 stems.
  - Small buffers: raising the ASIO thread to the "Pro Audio" priority made no measurable difference in the time between callbacks, with the CPU, the disk and the memory busy, so it was left out. The 2 late callbacks at 112 frames did not happen again in 10 minutes of these measurements, and their cause is unknown.
  - CPU: the screen used far more than the audio. It now follows the show 15 times per second instead of 30.
  - The DUO-CAPTURE EX passed the 35 min acceptance at 224 frames.

- [x] **1.8 Live Rescue on the Next Beat:** (Requested and approved by ear on 2026-12-30. The 30 min soak passed; results in `docs/manual-tests.md`.)
  - Waiting for the bar cannot fix a performance that is off by less than a bar: the vocals come in on beat 2 instead of 1, for example.
  - Let the operator choose when the existing corrections act: at the end of the **bar** (default) or on the **next beat**. The amounts are still whole bars: no buttons to move by beats, which would confuse whoever is counting.
  - On the next beat, the operator counts along with the stage and presses on its last beat or right after it, as in Ableton Live. The tracks join on beat 1, together with the stage, so the downbeat moves.
  - Pressing on beat 1 itself, with the join on beat 2, was tried and removed: the 1 of the correction was never heard, so it was not clear where the song went. (Decided on 2026-12-30.)
  - The song always comes in on beat 1. A press without enough notice for the next beat (100 ms, plus the output latency) counts for the one after it: whoever presses almost on a beat usually means that one. Joining on beat 2 to keep the count was tried, and it sounded as if the song had not gone back. (Changed after the listening test on 2026-12-30.)
  - The joins stay without pops and with the click on time. Test tempo and time signature changes, presses slightly early or late, and fast tempos.
  - Update the rule at the top of this file and in `docs/architecture.md`, which today only allow jumps at the bar.

- [x] **1.8b Outputs Chosen When Adding a Song:** (Requested and approved in the app on 2026-12-30. The 30 min soak passed; results in `docs/manual-tests.md`.)
  - After choosing the folder, a panel lists the tracks right away, each with its output. For a new song, all of them come with outputs 1-2 selected: a test takes one click, and nobody adds a song without seeing where the guide goes.
  - The song loads while the operator chooses, so the panel adds no waiting. This needs a command that lists the tracks of a folder without decoding them.
  - **OK** adds the song to the sequence with those outputs. If the engine has no song, it is also placed there, ready to play; otherwise the current one is not touched. **Cancel** adds nothing and frees what was loaded.
  - **Forgotten track:** after putting the file in the folder, "Update tracks" opens the same panel with the current outputs kept. The new track is highlighted and has no output: it must never start to sound by itself. Not available for the song that is playing. (Changed on 2027-01-01: it used to be refused for the one in the engine, even stopped.)
  - The panel must not cover or block Stop, Pause and Live Rescue: a song may be added while another one plays.
  - If the interface has a single output, use it. If the life tone uses 1 or 2, or no interface is open, leave the outputs empty. A track without an output keeps the song from being ready, as today.
  - The output field of the click also comes with 1-2, but the click still only turns on when applied.
  - Volume, mute, solo and output of the tracks and the click of every song, not only the current one, to prepare the next while one plays. What is playing must not change. (Requested on 2026-12-30.)
  - Choose on the screen what happens at the end of each song: stop and wait (default), join the next one or play it after a while. The engine already did it, but the screen had no control. (Requested on 2026-12-30.)
  - Say why a song cannot be chosen while another one plays, and stop calling it "put in the engine".
  - Update the comments and texts that say no output is suggested.

> **Life tone:** not yet validated with a real switcher, for lack of equipment. Before relying on it in a show, calibrate the level (suggestion: -12 dBFS) and, with it on, force-kill the process: some drivers may repeat the last buffer instead of going silent.

> **Smaller buffers:** the DUO-CAPTURE EX goes down to 112 frames when its panel is set to the smallest buffer. At 112 it had 2 late callbacks in 15 minutes with the computer under load, so do not use it in a show. At 224 it is clean without load, but with the CPU and the disk saturated it had 3 glitches in 105 minutes, both before and after task 1.8. The cause is unknown. Prefer 320, which passed 2 h and then 30 min under load, on an earlier version (`fe24a4a`).

> **macOS:** keeping the screen on while the output is open only works on Windows (`audio/awake.rs`). Implement and test it when a Mac is available.

> **macOS:** pinning the songs in physical memory only works on Windows (`audio/loader/pin.rs`). On macOS they are only read every 30 s. Implement and test it when a Mac is available.

> **Outputs 3-4:** the DUO-CAPTURE EX has 2 outputs. ASIO4ALL opened with 16 and ran for 1 minute without errors (2026-12-28). Still to be confirmed by ear: that each output plays on the right connector. No interface with more outputs is available, so it does not hold back 1.7, which runs on 2 outputs; confirm it before the first show that uses more.

---
## Before the first show that relies on the life tone
Postponed on 2026-12-29: it is rare, has a manual way out and does not hold back 1.7 or Phase 2.

- [x] **1.6b Sound Stuck After a Forced Exit:** (Closed on 2026-12-30: it is a limit of the driver, with a manual way out.)
  - If the app is killed or crashes with the output open, the driver may keep repeating the last bit of sound. Closing the app normally does not cause it.
  - **Emergency procedure:** turn the volume down and turn the interface off and on. If there is a backup computer, switch to it by hand.
  - Tested on 2026-12-30 by killing the app on purpose (results in `docs/manual-tests.md`): it happens with the Roland driver of the DUO-CAPTURE EX on ASIO. On WASAPI, and with ASIO4ALL on the sound card of the laptop, the sound stops at once.
  - **Life tone:** it gets stuck too, as a buzz. A switcher may take it for a good signal, and then the backup never takes over. Do not rely on the life tone alone with an ASIO driver that has not passed this test.
  - A helper process that opens the interface again to silence it was discarded: the driver refused to load for as long as the sound was stuck, even after the dead process was gone, about 5 minutes later. Only turning the interface off and on solved it.
  - REAPER fails in the same way with the same driver, tested on 2026-12-31 (results in `docs/manual-tests.md`), which supports that it is a limit of the driver. Ableton Live was not tested: REAPER was considered enough. (Decided on 2026-12-31.)
  - Close the output on Ctrl+C (`audio/console.rs`), which is how the app is ended during development. (Tested on the DUO-CAPTURE EX on ASIO: the tone stops at once.)

---
## Phase 2: The Complete Audio App (Setlist and Stage Screen)
> **Order of the phases:** the audio app comes first, ready for a whole show, then video and then redundancy. (Decided on 2026-12-30; until then, video was Phase 2, redundancy Phase 3 and this one Phase 4.)

- [x] **2.1 Save and Open the Show:** (Approved in the app on 2026-12-31. The long tests passed; results in `docs/manual-tests.md`.)
  - The show is a setlist, not a single timeline. Save and open it as a file: order, folders, track outputs and volumes, click and tempo map, actions, markers and what happens at the end of each song.
  - Closing the app must not lose the show.
  - The file has a format version, so that later phases can add to it (video, for example) and older files still open.
  - A failure while saving must not damage the file that was already there.
  - Opening another show never interrupts a song that is playing.

- [x] **2.1b Songs Kept in Physical Memory:** (Requested on 2026-12-31. Tested without an interface; the long pause in the app, with a real one, was left for 2.9.)
  - When memory is short, Windows may move to the disk what has not been used for a while. Only the next song is protected, by reading it again every 30 s: the current one, paused for long, may cause a glitch when it resumes.
  - Keep the current and the next song locked in physical memory, without blocking the callback. If the system refuses, warn and go on as today.
  - Test it with the memory under pressure and a long pause.

- [x] **2.1c Track Limit:** (Requested and tested on 2026-12-31. The 30 min soak passed; results in `docs/manual-tests.md`.)
  - Up to 32 tracks per song, mono or stereo, the same as Stage Traxx 4. A song with more is refused before loading, saying how many it has and the limit: no track is ever left out in silence.
  - Songs stay whole in memory. 32 stereo tracks of 5 min at 48 kHz take 3.7 GB, so the current and the next one do not always fit in a computer with 16 GB. Assess storing them in 24 bits (2.8 GB) and measure what it costs in the callback.
    - Only the storage changes: the mix stays in 32-bit float. Files in 16 or 24 bits lose nothing.
    - A track with peaks above 0 dBFS, possible in MP3, in float files and after resampling, stays in 32-bit float: 24 bits would clip it.
  - Prove the choice: play the same song in StageLock and in REAPER while another program writes to the disk nonstop, and compare the glitches. On 2026-12-31, reading 64 stereo tracks from a SATA SSD (Crucial BX500) was 16 times faster than needed with the disk free, but fell to 1 MB/s in that situation, in one run of 15 s.
  - The processing is not what limits it: 128 mono tracks took 4% of a 320-frame buffer at worst, in a short test without an interface on 2026-12-31.
  - **Results of 2026-12-31** (details in `docs/manual-tests.md`): stored in 24 bits. With 32 stereo tracks, the callback takes 0.8% of a 320-frame buffer on average, against 0.5% in 32-bit float. With the disk busy, StageLock had no glitches in 3 rounds of 30 s; REAPER had 9 and 2 disk underruns in two of them and got stuck in the other.
  - **Postponed:** reading from the disk what does not fit in memory. Assess it again if real shows need more than 32 tracks or often run out of memory.

- [x] **2.2 Check of the Whole Show:** (Done on 2026-12-31 and tried in the app with test songs, on WASAPI. The steps with real songs are in `docs/manual-tests.md`.)
  - When opening the setlist, report before going on stage: missing, corrupted or unsupported files, outputs that the interface does not have and songs that do not fit in memory.
  - A song with a problem stays in the setlist, with the reason, and does not prevent the others from being used.
  - **Memory of this computer:** judge each song by its real size, not by its number of tracks: 20 short mono tracks weigh less than 12 long stereo ones. The limit of 32 tracks (2.1c) is the same on every computer. (Requested on 2026-12-31.)
    - When adding a song, show how much memory it takes and whether it fits.
    - Warn when two songs in a row do not fit together, since the second only loads after the first ends. Do not block it, and make the warning stronger if the first one should join the next.
    - Work it out again when the show is opened on another computer, when the order changes and before the show: the free memory depends on what else is open. When little is left, suggest closing other programs.

- [x] **2.3 Song Preparation:** (Done on 2026-12-31. Still to be tried in the app and on a real interface, with the steps in `docs/manual-tests.md`.)
  - Preparing a song has several steps (folder, outputs, click, volumes, what happens at the end), and it is easy to forget one. Rethink the flow, and show at a glance what is still missing in each song before the show, such as a song without a click or that stops at the end when the others go on. (Noted by the operator on 2026-12-30.)
  - Outputs of a new song: tracks with the same file name as in the previous song come with the same output in the panel of 1.8b, before falling back to 1-2.
  - Volume of each song, with room to go above 0 dB, to level songs recorded at different volumes while preparing the show. The output faders still stop at 0 dB: above it, loud stems would distort, and a bump on stage must not make anything louder than what was prepared. (Decided on 2026-12-30.)
  - **Decisions of 2026-12-31:** all the steps of a song open right below it in the list, which shows how each one was left. A song is only pointed out for having no click (since 2.3b, no tempo), or for stopping, when it differs from the others. The volume of a song goes up to +12 dB (since 2.5, +6 dB on the screen, like the tracks) and does not change the click.

- [x] **2.3b One Click for the Whole Show:** (Requested and done on 2026-12-31. Still to be tried in the app and on a real interface, with the steps in `docs/manual-tests.md`.)
  - The tempo belongs to the song and the click to the show: one sound, volume, mute and output for all the songs, instead of setting them again in each one.
  - The only exception is a song that leaves the click out, because its recording already has one. When a folder has a file named as a click, the app asks which one should sound and silences the other.
  - Find the BPM by tapping the tempo.
  - Shows of version 1 are not converted: nobody else uses the app yet. (Decided on 2026-12-31.)
  - Uncommitted idea: find the BPM and the first beat by itself from the click among the tracks, which is much more viable than from the whole song. Test it with real files first.

- [x] **2.4a Remembered Interface:** (Requested and done on 2026-12-31. Tried in the app on WASAPI; ASIO still to be tried, with the steps in `docs/manual-tests.md`.)
  - The audio interface is a setting of the program, not of the show: the last one opened is saved with its sample rate and buffer.
  - When the app starts, that interface is already selected and, if it is available, opened. If it is not, the screen says so, and no other one takes its place: that could send the guide to the audience.
  - A show prepared on another interface opens as usual, with its missing outputs pointed out.

- [x] **2.4b Waveforms:** (Done on 2026-12-31.)
  - Compute a summary of the waveform of each song outside the audio callback, for the timeline of 2.4c. Each track has its own, also in songs that are not in memory.

- [x] **2.4c Stage Screen:** (Design approved by the user on 2026-12-31, after nine prototypes.)
  - **Built in stages, for the user to see each one.**
    - [x] Setlist, song on stage, transport, Live Rescue, shortcuts and warnings (2026-12-31).
    - [x] Timeline of the song (2026-12-31).
    - [x] Mixer, song settings, menu and choice of the interface. Adding and removing songs too. The bench is gone (2026-12-31).
  - The final screen for running the show, in place of the audio bench. **A single screen, with no separate modes to prepare and to play:** the operator may also be playing an instrument, and must never be in the wrong mode when something has to change during the show.
  - Made for laptops, with a mouse and shortcuts, not for touch: compact controls. Flat look, from the app icon, without copying Apple's programs, fonts or symbols. Low-light palette for dark stages, readable without glare, and a brightness setting that belongs to the app.
  - **Setlist:** a vertical list on the left, with number, name and duration.
    - Current song highlighted with its progress, past ones dimmed, and a mark between songs that follow each other, with the interval.
    - Reorder by dragging, with Alt+Up/Down, or by selecting two songs and swapping them. Moving, swapping and removing can be undone. Nothing here affects the song playing.
    - Problems are icons, not messages: one for something missing, another for an error. The reason is in the tooltip and in the settings of the song.
    - Pressing a song puts it on the stage, in silence, and only Play starts it. While one plays, pressing another only selects it. (Changed on 2026-12-31: a double click and a button in each row used to play it at once, which could happen by accident.)
  - **Song on stage:** name, next song, BPM, time signature, bar and beat (one dot for each beat). The remaining time is at the end of the line of the song. What a waiting jump will do is shown, and Esc cancels it.
  - **Timeline of the song:** a continuous waveform that scrolls under a fixed line (at the start and at the end of the song, the line moves instead), with numbers and a stronger line at the start of each bar, and a thin line with the progress of the whole song.
    - Markers are points, never sections: the operator only knows where each part starts. The same name has the same color, and pressing it jumps there.
    - Only the changes of tempo and time signature are drawn, attached to the waveform: the current ones are already on top. (Since 2027-01-01, a line over the waveform, always in sight. The editor has a lane for it, below.)
    - It has a minimum height, and scrolls vertically when the window is short.
  - **Live Rescue:** Go back, Hold and Skip ahead, with any number of bars, next to Play and Stop, always visible and always in the same place. The bar where the song will land and the held ones are outlined. When it acts (end of the bar or next beat) is in the settings.
  - **Song settings** (tempo, time signature, first beat, end, volume, click, tracks) in their own dialog, opened from the list, which never covers the show controls.
  - **Mixer:** faders with meters, mute, solo and output, in rows or, if the operator prefers, in columns (since 2026-12-31: in columns, long names were cut). The song is the parent of its tracks, in a group with its name, and the click and the masters are in another, fixed on the right. The tracks scroll. It opens by default when the window is tall enough.
  - **Choosing the interface:** the first time the app opens, a dialog asks for the interface and the sample rate. "Cancel" closes it, for those who only want to prepare the show, and leaves a discreet warning that opens it again. It also opens by itself when the saved interface does not open at the start. Later it only opens from the warning or from the bar at the top: if the interface is lost during the show, the warning tells the reason, without getting in the way on stage. (Decided on 2026-12-31.)
  - **Bar at the top,** in place of the title bar of the system, for what belongs to the app: interface and life tone, always in sight, and the settings (Live Rescue moment, brightness, language and measurements). The file of the show is in the "⋯" next to its name, over the setlist, with shortcuts (Ctrl+N, Ctrl+O, Ctrl+S). (Decided on 2026-12-31.)
  - Shortcuts: Space, Left, Right, Down (hold and release) and Esc. The pedal is in 2.6.
  - No operation may freeze the screen, and Stop, Pause and Live Rescue are always within reach.

- [x] **2.4d Overlapping Songs:** (Done on 2026-12-31. Approved by ear by the user. The soak passed on 2027-01-01. The listening test on the DUO-CAPTURE EX passed on 2027-01-02. Requested from a real show: the click and the guide of the first song start over the last phrase of the opening.)
  - Another option for the end of a song: the next one starts some seconds before it ends. Choosing that point on the timeline comes with 2.5.
  - From that point on, the next song is the current one, with its click, guide, mixer and position. The previous one goes on underneath until its end, without the click of the show.
  - Stop and Pause act on both. Go back, Hold and Skip ahead only on the new one, and the previous one ends normally.
  - Two songs sounding at once in the callback, under the rules of `CONTRIBUTING.md`: nothing allocated or freed there, and the ended song goes back through the queue. Measure the callback with two large songs.
  - Decide what happens when the next song is not ready at that point, when its outputs are the same, and when the operator jumps back before it.
  - An older app would lose this setting, so the version of the show file goes up.
  - Tests of the engine without hardware, then the soak and a listening test on a real interface.
  - **Decisions of 2026-12-31:** a next song that is not ready at that point starts at the end, as if there were no overlap. Songs with the same outputs are summed. Going back or holding before the point delays the overlap; landing past it brings in the next song already ahead, to keep the distance between the two. Only two songs sound at once. Two songs of 32 stereo tracks take 1.8% of a 320-frame buffer on average, and 6% at worst.

- [x] **2.5 Song Timeline:** (Done on 2026-12-31 and tried in the app with test songs, on WASAPI. Still to be tried with a real song and by ear, with the steps in `docs/manual-tests.md`.)
  - Uncommitted idea: draw the show as one continuous timeline, with the songs one after the other as planned, their tempo maps, the gaps in seconds and the overlaps. It shows what will happen if nothing is changed; the songs stay independent. (Requested on 2026-12-31.)
  - Each song has its own timeline, with markers, actions (stop, repeat section) and an editable tempo envelope, snapped to the bar grid.
  - Buttons and shortcuts to jump straight to a marker (chorus, ending). While the song is playing, the jump follows the rule at the top of this file: at the end of the bar or, if the operator chooses, on the next beat.
  - Uncommitted idea: an action that jumps to a marker automatically.
  - **Decisions of 2026-12-31:** the song on stage is edited on its own timeline, with the right button, keys and dragging, and a dialog opens only for what needs more than a place. A separate, larger editor is only for a song that is not on stage, also while another one plays. The keys from 1 to 9 go to the markers. The point where the next song starts is chosen there too (2.4d). The BPM is typed, and its changes are dragged along the bars. The two uncommitted ideas were left out. The mixer got a layout in rows, now the default, and a button that gives more width to the outputs.

- [x] **2.6 Final Live Rescue:** (Done on 2026-12-31, with the choices made by the user, and tried in the app with test songs, on WASAPI. Passed by ear on the DUO-CAPTURE EX on 2027-01-02. Still to be tried with real pedals, above all a MIDI one, with the steps in `docs/manual-tests.md`.)
  - Pedal that acts as a keyboard or MIDI: the app learns what each press does. Actions: play or pause, stop, previous marker, go back, hold or release, skip ahead and next marker.
  - Optional silence while holding, off by default. The click of the show, the guide and the clicks among the tracks go on, and it can be changed for each track. The sound comes back at once or, by choice, over one bar.
  - Five buttons with only icons and tooltips: previous marker, back 1 bar, hold, ahead 1 bar and next marker. Pressing one again before the jump moves one more.
  - **Revised on 2027-01-01:** the first version had a number of bars for each action and a button to undo the last correction. In the app, the numbers looked like a number field, and the user doubted that anyone would use the undo, so both were removed.
  - The ideas at the top of this file, such as the warning voice and the microphone, were left as ideas: Hold already keeps the current bars while the operator decides, and markers already take the band to a part.

- [x] **2.7 Audio Interface Settings:** (Programmed on 2027-01-01, with the look chosen by the user. The driver panel passed with ASIO4ALL and, after a fix, with the DUO-CAPTURE EX. By ear, at 44.1 kHz with the physical switch and with Space, it passed on 2027-01-02. Only the pedal is still to be tried, with the steps in "Driver panel and output names", in `docs/manual-tests.md`. Opening the advanced options of the panel of ASIO4ALL is not recommended: the computer was twice without sound until it restarted, and the cause is not known.)
  - The names the driver gives to the outputs are next to their numbers, in the outputs of a song, in the life tone and in the list of outputs of each track. The mixer itself shows only numbers: the names made it cluttered. They are read by the helper process that queries the ASIO drivers. WASAPI has no name for each output.
  - In the mixer, the names of the tracks have up to two lines, the faders in rows have no scale numbers, and the outputs that nothing uses are in a single line, which opens when pressed.
  - A button in the interface dialog opens the driver panel, with the interface in use. Nothing plays while it is open, and it does not open while a song plays or the life tone is on. The driver is stopped meanwhile, since the one of the DUO-CAPTURE EX refuses any change while it runs. (It was first in a helper process, which needed the interface to be released before.)
  - The sample rate can be changed as soon as the dialog opens, with the song stopped or paused. An interface with a physical switch only has the rate it is set to.
  - Every installed ASIO driver is listed, also while one is in use, and going to another one is choosing it and pressing OK.
  - On Windows, the buffer is set only in the driver, so the screen just shows the one in use. On macOS there is a field for it, never tried on a real machine.

- [x] **2.7b Trim the Start and the End of a Song:** (Requested on 2027-01-01. It may be done while 2.7 waits for the interface.)
  - Who comes from audio editing thinks first of cutting what is left over, such as an extra beat at the start or a long silence at the end. Overlapping the next song to hide that silence is not the logical way.
  - Drag the two edges of the song on its timeline. The files are never changed: what is cut is dimmed, and comes back by dragging the edge again. Only the edges: cuts and changes in the middle are out, since this is not an audio editor.
  - The end goes from bar to bar and the start from beat to beat, since the bars may still be wrong there. With Ctrl, both go anywhere.
  - A start that passes the first beat takes it along, so that the click counts from the cut. Before it, there is only silence to remove, and the first beat stays.
  - Markers, stops and sections stay on the same place of the recording. The ones in what was cut are kept, without effect, and come back with it.
  - Everything follows the new start and end: length in the list, remaining time, Play, Stop, gap, overlap and the next song. A very short fade at each cut, without pops.
  - Saved in the show file. An older app would play what was cut, so its version goes up.
  - Done on 2027-01-01. The stability test passed on that day, with songs without cuts, and the cuts passed by ear on the DUO-CAPTURE EX on 2027-01-02.
  - **The stage plays and the editor edits** (decided and done on 2027-01-01, in place of what was decided in 2.5): with the edges, the same things could be dragged in two places, and only the first beat was missing from the stage. Now the timeline of the stage only shows what was prepared, and everything that changes a song is in the editor, which opens with the pencil, a double click on the waveform or the settings of the song.
  - Uncommitted idea: trim the ends of each track in the editor, which would show the tracks with a button. The stage goes on showing the sum. A track would only be silent outside its ends, never moved against the others. The editor chooses what plays and when, but never touches the sound: cuts in the middle, effects and equalization stay out. First, use the cuts of the whole song in real ones. (Requested on 2027-01-01.)

- [ ] **2.8 Large Shows and Live Changes:**
  - The size of the show must not be limited by RAM: only the current song and the upcoming ones that fit stay in memory. Test it with a setlist much larger than the memory.
  - Live order changes: measure the time to load a song out of sequence (the soak of 2.1c loaded 2175 songs in 30 min, against 3298 before the 24-bit storage: check whether the conversion is the cause) and, if it is long, keep an already converted version on disk.
  - Uncommitted idea: leave a track of a song out of the show, without touching its file. Today it can only be muted, and still takes memory. (Requested on 2027-01-01.)
  - Uncommitted idea: a clock of the show, between Stop and the Live Rescue buttons. It counts from the first Play to the end of the show, which the app cannot know for sure: decide what ends it. (Requested on 2027-01-01.)
  - Uncommitted idea: an option in the settings of the click to use a single tone for strong and weak beats. Some drummers get confused when the tone changes place in a rescue. (Requested on 2027-01-01.)

- [ ] **2.9 Phase 2 Acceptance:**
  - Rehearse a whole show from a saved setlist, with real songs and an operator: automatic joins, order changes, jumps to markers and Live Rescue.
  - Repeat the acceptance of 1.7 on this version (2 h, then 30 min under load) with the DUO-CAPTURE EX on ASIO at 320 frames. It has not been repeated since the changes of 1.7b to 1.8b.
  - Measure how smoothly the screen draws, with a release build, no other instance open and, if possible, a slow computer too. In development, with a second instance open, some frames took about 60 ms. (Noted on 2026-12-31.)
  - Include a long pause with little memory, on the real interface (task 2.1b; steps in `docs/manual-tests.md`).
  - Record the results in `docs/manual-tests.md`. Phase 3 only starts after approval.

---
## Next phases (detailed after 2.9 is approved)
- **Phase 3 — Video:** playback on the stage screen, synchronized with the Master Clock.
  - Starts with a `libmpv` spike in a native window on the second monitor, measuring the drift from the Master Clock.
  - Includes its own part of the UI: choosing the video of each song and the monitor, saved with the show.
- **Phase 4 — Master/Slave Redundancy (OSC + MIDI):**
  - The backup must notice over the network that the main computer is gone, without depending on the life tone: with some ASIO drivers it keeps sounding after the app dies (task 1.6b).
