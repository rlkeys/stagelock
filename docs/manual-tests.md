# Manual tests

What the automated tests cannot check, because it needs an audio interface and ears. Write down the interface, driver, sample rate, buffer and result.

Lower the volume of the speakers before starting.

**If a sound gets stuck**, turn the volume down and turn the interface off and on. It may happen if the app is ended by force while the output is open (task 1.6b). Always close the output in the app before closing the terminal.

## Stage screen

Run `pnpm tauri dev --no-watch`. Without `--no-watch`, saving any file of the backend restarts the app in the middle of the song. Prepare a folder with 3 or 4 tracks of a real song, whose tempo and first beat you know, and a second folder with any other song.

The bar at the top has the interface, the life tone and the settings (the gear). What can be done with the file of the show is in "⋯", next to its name. The settings of a song are in the button with two sliders of its row, and the mixer opens at the bottom right.

1. With a song playing, press Space, then Space again: it pauses and goes on. Press Left, Right and Down (hold, then release) and confirm by ear. While a jump waits, Esc cancels it.
2. Press Go back with the mouse and then Space: the song pauses, and does not go back again.
3. Follow BPM, time signature, bar and beat on a song you know, including one with a tempo change.
4. With a song playing, drag another one up and down the list, swap two (click one, Ctrl+click the other) and undo: the sound does not change, and the next song is the one on the screen.
5. Pause a song in the middle and press another one in the list: its timeline and mixer appear, in silence. Press the button to go back: the first one is at the same position. Double-click another one: it appears too, its settings open, and nothing plays. In a song without a tempo, when others have one, type the BPM and press Done right away: the dialog closes at the first press and the tempo is kept. With a song playing, press and double-click another one: its settings open with the double click, and the sound and the timeline do not change. In the list, the one that plays has the amber background and the Play icon, and the other one, only an outline. Pause: the number comes back.
6. Pause a song, press another one and then Play: the new one starts from the beginning. Repeat with one that is not loaded yet: it appears by itself when it is ready.
7. Unplug the interface: the warning appears at once, above the markers, with the reason, and no dialog opens by itself. Open the settings of a song: the warning is there too. Plug it back in: the warning goes away.
8. Follow the timeline of a song with a tempo: at the start the line moves until near the middle, then the waveform passes smoothly under it, without jerks, and at the end the line moves again; the loud beats cross it when they are heard, and the lines of the bars match them. In a song with a tempo change, a line over the waveform shows it, with the new BPM, also with the mixer open in a short window.
9. Skip ahead 4 bars: the bar where it will land is outlined, or its number appears at the edge. Hold: the held bars are outlined, and the waveform goes back to their start at each turn.
10. Mute and unmute a track: the waveform leaves it out. The guide and the recorded clicks never appear.

11. With a song playing and its settings open, press Left: the jump is scheduled. Esc cancels it, and Esc again closes the settings.
12. Move a fader with the mouse, choose an output and type a tempo, each followed by Space: the song pauses or goes on every time.
13. Remove a song and undo: it comes back to the same place, with the same settings. Remove the one on stage, stopped and then paused: the next one goes to the stage, in silence, or the previous one, if it was the last. Remove the only song of a show. While a song plays, its settings say to pause or stop first.
14. Change the brightness of the screen in the settings, close the app and open it again: it is the same.
15. With a song playing, drag the window by the bar at the top, also to the edges of the screen, double-click the bar, minimize and restore: the sound does not change. Resize the window by its edges. The interface and the life tone in the bar follow what happens to them.
16. With an ASIO interface connected, open the interface dialog and close the app while it still searches: the app must close within about 5 s. Do it again with the interface open and no song playing: it must close at once.

### Outputs and mixer

1. The first time the app opens, it asks for the interface. Press Cancel: a discreet warning opens it again. Use an interface: the latency appears in Measurements, in the settings.
2. Add the folder. The tracks are listed at once, all with outputs 1-2. While the song loads, scroll the list: the screen must not freeze.
3. Choose a different output for each track, as far as the interface allows, and confirm. The first song becomes the current one by itself once it loads.
4. Play. Confirm **by ear** that each track comes out of the right connector, and that the level meter of that output moves.
5. Move the volumes quickly, and use mute and solo. There must be no pops, and the volume must stay where it was released.

6. Drag the volume of a pair of outputs quickly, down to silence and back: both move together, without pops, and the other outputs do not change. Separate them with the button below and move only one.
7. Press the button to the left of the name of the song, in the mixer: the tracks change between rows and columns, with the same volumes, and the sound does not change. Close the app and start it again: the layout is the same.
8. In rows, with an interface of more than 4 outputs, press the button at the right end of the title "Show" while a song plays: the outputs get wider and the tracks narrower, without glitches in the sound. Move the volume of an output, then press the button again, at the same place: the widths go back.

### Remembered interface

1. Open an ASIO interface, close the app and start it again: the same interface is selected and opens by itself, at the same sample rate, in silence. The songs load and nothing plays.
2. Close the app, turn the interface off and start the app: the interface dialog opens by itself, with the interface still selected and the reason, and no other one is opened. Press Cancel: a warning takes its place, and its button opens the dialog again. Turn the interface on, press Search again and then OK: it opens.
3. Close the app, change the buffer in the driver panel and start the app: it opens with the new buffer.
4. Save a show that uses outputs above 2, open an interface with only 2, close the app and start it again: the second interface opens, and the tracks without an output are listed.
5. With the first app open and playing, start a second one: the sound of the first does not change, and the second one does not open the interface by itself.

### Driver panel and output names

Repeat it with each ASIO driver, above all the ones of Roland and ASIO4ALL.

Do not open the advanced options of ASIO4ALL: see the result below.

1. Start the app and, with a song stopped, open the interface dialog: the sample rate can be changed right away. Change it and press OK: the songs load again and play clean at the new rate. Try both.
   Some interfaces, such as the DUO-CAPTURE EX, only have the rate of their physical switch. With the app closed and the interface off, move the switch: the app opens it by itself at the new rate.
   Choose an interface of another ASIO driver and press OK, without pressing Stop using: it opens. Go back to the first one in the same way. Choose one that is off: the dialog tells why it did not open, and the first one can be opened again.
2. Press the button of the driver panel: it opens in front of the app, without having to stop using the interface, and the screen says so.
3. With the panel open, close the dialog and try to play with the button, with Space and with the pedal: nothing plays, and the message tells why. Close the panel: within about 1 s, or 5 s if it was closed right after opening, the warning goes away and Play works.
4. Change the buffer in the panel, more than once: the panel never says that another application is using the interface. If it does, close the other programs that may have its Windows sound open, even as a microphone. Close the panel: the interface is reopened by itself and the dialog shows the new buffer. Play a song: the sound is clean. Repeat it after changing from another ASIO driver.
5. Play a song: the interface dialog does not open. Stop it and open the dialog: Play, Live Rescue, their keys and the pedal do nothing until it is closed, with Esc or Cancel. With the life tone on, the button of the panel is off.
6. Open the panel and press Stop using: the panel closes and the interface is released. Open it again and close the app: both close.
   After each one, play something in another program, such as VLC, through the same sound card: it must still have sound. If not, restart Windows and write it down.
7. In the dialog of the outputs of a song, in the life tone and in the list that opens in the output of a track, in the mixer, the outputs have the same names as in another program. The mixer itself shows only numbers. On WASAPI there are no names.
8. With an interface of more than 4 outputs, the mixer has the ones that nothing uses in a single line. Press it, lower one of them and press it again: that one stays in sight. Send a track to another one: it appears too.

| Date | Driver | Result |
| --- | --- | --- |
| 2027-01-01 | ASIO4ALL v2 | **Failed:** the panel opened and closed as expected, but no program had sound until Windows restarted, twice: after tests that killed helper processes, and, with the app already closing the panel without killing it, after opening the advanced options of ASIO4ALL without changing anything. Cause not known. Besides, the songs were noisy at 44.1 kHz, also without opening the panel and with a song recorded at that rate. At 48 kHz the sound is clean. Ableton Live plays the same file clean with ASIO4ALL at 44.1 kHz, and ASIO4ALL had one option of the card different for each program, probably "Always Resample 44.1<->48 kHz". With the same options as Ableton Live, StageLock is clean at 44.1 kHz too, and VLC has sound after closing it. All of this was with the panel in a helper process, since replaced |
| 2027-01-01 | ASIO4ALL v2, panel opened by the app itself | Passed, without the advanced options: the rate changes right away, nothing plays with the panel open, the sound is clean after closing it, and VLC has sound after closing the app with the panel open. The interface showed as unavailable for a moment after closing the panel: fixed and confirmed. Not tried: the pedal, and changing the buffer |
| 2027-01-01 | Roland DUO-CAPTURE EX, driver 1.0.4 | **Failed:** the panel refused to change the buffer, "device currently used by another application", because the driver was running, even in silence. Fixed: the driver is stopped while its panel is open |
| 2027-01-01 | Roland DUO-CAPTURE EX, driver 1.0.4, and ASIO4ALL v2, with the fix | Passed, by an automated run: the buffer changed between 112, 160 and 320 frames without any warning, also after changing from ASIO4ALL, and the output came back with the new one. Play was refused with the panel open. A song played at 160 and at 320 without late callbacks or xruns, and a paused one stayed at its place. Changing straight between the two drivers took less than 1 s, and an interface that was off told why. Stop using and closing the app closed the panel. A change in a panel opened outside the app, with a song playing, paused it, and the output came back. The panel was left at position 6, box unchecked, 320 samples. Not tried: listening by ear, 44.1 kHz with the physical switch, the keys and the pedal |
| 2027-01-02 | Roland DUO-CAPTURE EX, driver 1.0.4, with the fix | Passed, by the user: the sound after changing the buffer, 44.1 kHz with the physical switch, and Space with the panel open. Not tried: the pedal |

### Adding songs

1. With a song playing, add another folder. Stop, Pause and Live Rescue can still be used with the outputs on the screen, and nothing changes in the sound.
2. Cancel: the song does not appear in the list. Add it again and confirm: it only enters the list, and the current one goes on.
3. Copy one more file to the folder of the song that is not the current one and press Update tracks: the other tracks keep their outputs, and the new one is highlighted, without an output. Cancel: the song is still ready, as before. Repeat and choose its output. Do the same with the song on stage, paused: it comes back to the stage, at its beginning, when it is ready.
4. With a song playing, select the next one in the list and change its volumes, mute and solo: the sound does not change. When it plays, it uses the new settings.
5. Set the current song to play the next one right away, then after a gap of 3 seconds, and let it end each time. With "Stop", the next one is ready and only starts with Play. Enter the tempo of both: the click of the show follows each one.
6. Turn the life tone on at output 1 or 2 and add a song: no output is suggested.

### Song preparation

1. Add a song and send each track to a different output. Then add another one whose files have the same names: each track comes with the same output, marked "Same as in the previous song". A file with a new name comes with 1-2.
2. Close the interface, open one with fewer outputs and add the second song again: the tracks whose output does not exist come empty, never with 1-2.
3. Click a song in the list: the mixer shows its tracks, and says that it is not the current one. Click the current one: the mixer goes back to it.
4. With 4 songs, enter the tempo of 3 of them, and set the first two to play the next one. The song without a tempo is pointed out in the list, and the third one, which stops, is not. Turn a solo on: it is pointed out too. Play the third one to its end: the fourth goes to the stage, in silence, and Play starts it. The top says what comes next, in the order it happens: a pause is before the name of the next song, in gray if it waits for Play and in green if it has a set time.
5. While a song plays, move its volume quickly, above 0 dB too. There must be no pops, the proportion between the tracks stays the same, and the click does not change. Above 0 dB with loud stems, the name of the output may turn red, with the number of clipped samples: lower the volume.
6. Level two songs recorded at different volumes, save the show, close the app and open it again: the volumes are the same.

### Overlapping songs

Needs two songs with a tempo, the second with a count-in or a guide at its start. Without an interface with more outputs, the ones of the computer will do.

1. In the settings of the first song, choose "Play the next one before the end", with the length of its last phrase. The list shows "−" and the seconds next to its name.
2. Press Play and move to 10 s before the point. The second song starts there, with its click, while the first goes on to its end, without pops. The click of the first one is no longer heard. The screen changes to the second song and tells how long the first one still has.
3. During the overlap, pause and play: both stop and go on together. Repeat with Stop: both go silent, and Play only starts the second one.
4. During the overlap, press Go back, Hold and Skip ahead: only the second song changes. Select the first one in the list and move one of its faders: only it changes.
5. Shortly before the point, press Hold: the second song does not start. Release: it starts at its point.
6. Save the show, close the app and open it again: the overlap is the same.

### Song timeline

Needs a song with its tempo, a guide and the click on. Edit it in the editor, which opens with the pencil on the stage, with the right button or the keys that its menu shows. Play and Stop work there too.

1. Paused, double-click the waveform of the stage: the editor opens at that place. Close it, press Play and double-click again: nothing happens. Open it with the pencil and, with the song playing, press M on the first beat of the verse and of the chorus: each marker goes to the right bar. Pause, select each one and rename it.
2. Close the editor, press Play and then 1 and 2, and then the names of the markers: the song jumps to each marker at the end of the bar, or on the next beat, if that was chosen, without pops and with the click on time. Esc cancels a jump that waits.
3. In the editor, paused, press M: the name is ready to be typed. Press R, choose 3 times, and drag the ends of the repeat to make 4 bars. Play from a little before: it plays exactly 3 times, without pops and with the click on time. Do it again and press Release on the first time: it goes on after the end of the section.
4. Change it to "Until released": it only goes on after Release.
5. Add a stop in the silence after a phrase: the song pauses there by itself, without a pop, and Play goes on from the same place.
6. Add a tempo change where the song has one, move it to the right bar and enter its BPM. For a ritardando, mark the change before it as gradual. Listen to the click over the recording until the end.
7. Add "Next song" where the next one should start and drag it: the seconds next to the name of the song, in the list, follow it, and the next song starts there. Dragged, it goes from beat to beat; with Ctrl, anywhere, slowly and in hundredths of a second: put it at exactly 6 s, by the number next to its name. Press Ctrl in the middle of a drag: it goes on from the same place. Release Ctrl and go on dragging: it snaps again. Release Ctrl and then the mouse, without moving: it stays at the fine place. Repeat with a marker, a stop and a repeat, which go from bar to bar, and press the waveform with Ctrl: the song goes to that exact place. In the settings of the song, only 2 decimal places can be typed.
8. With the song playing, only the markers and the next song can change, and dragging on the waveform does nothing. Prepare another song in the meantime, with "Open in the editor…" in its settings: nothing changes in the sound.
9. On the stage, drag the ruler sideways and then up and down, and use the wheel, with and without Ctrl: the view moves and zooms around the pointer. While the song plays, it follows the song again after 4 s.
10. On the stage, paused, try to drag a marker, a repeat and a stop, press the right button and the keys M, S, R, T and N: nothing changes in the song. Pressing a marker goes to it.
11. Undo each change with Ctrl+Z. Save the show, close the app and open it again: the timeline is the same.
12. In a song that starts with a count or an extra beat, drag its first tempo: it goes from beat to beat, until the click counts with the music, and with Ctrl it goes anywhere. Change the BPM in the settings: the first beat stays where it was. Change a tempo on the timeline: the editor does not blink.
13. Paused, drag the light edge at the start of the song, in one that has an extra beat there: it goes from beat to beat, what is cut is dimmed, and bar 1 starts at the cut. On the stage, the song simply starts there. Press Play: the song starts there, without a pop, with the first attack in full and the click on the music. Press Stop: it goes back to the cut. Drag the edge too far, back to the right beat, and then all the way back: the click is right each time.
14. Drag the edge at the end to some bars before, in the silence or in the middle of the music: the length in the list and the remaining time follow it, and the song ends there without a pop. Play the end with the next song joined, after a gap and overlapping: each one counts from the cut. With Ctrl, the edges go anywhere. While the song plays, they cannot be dragged.
15. Leave a marker and a stop in a cut part: they are dimmed, and the song neither stops there nor shows the marker above the line of the song. Undo: they work again. Save the show, close the app and open it again: the cuts are the same.

### Click of the show

1. In a new show, enter the tempo of a song: a warning says that the click has no output, and the song still plays. Choose the output of the click, in the mixer: the click sounds there, and only there.
2. While a song plays, move the volume of the click and mute it: no pops, and Live Rescue still works while it is muted. When the next song plays, the click has the same settings.
3. While the song plays, uncheck "Play it in this song", in its settings: only its click stops. The next song still has it.
4. Press Tap on each beat of a song, 8 times or more: the BPM found must be within 1 or 2 of the real one. Wait 4 seconds and tap at another speed: the count starts again.
5. Add a folder with a file called `Click.wav`: the app asks which click should sound. With the one in the tracks, the click of the show stays out of the song. With the click of the show, the track comes muted. Unmute it: the list warns that there are two clicks. Add another song like this one: the last answer comes selected.

### Track limit

1. Choose a folder with 33 audio files: it is refused at once, with the number of tracks and the limit, and nothing enters the list.
2. Remove one file and choose it again: the 32 tracks are listed and the song loads.

### Check of the whole show

1. Save a show with 4 songs and close the app. Rename the folder of one, delete a track of another and replace a track of the third with a text file renamed to `.wav`. Open the app, **without opening the interface**: the list marks the three, with the reason in the tooltip and in the settings of each.
2. Open the interface and play the good song: the others do not get in the way.
3. While it plays, "Check the songs again", in the options of the show, is disabled. Pause it, undo the changes of step 1 and press it: the problems disappear, and the current song stays where it was.
4. Open an interface with fewer outputs than the songs use: the tracks without an output are listed, with the output they need.
5. Add a song: its memory appears in its settings, and there is a warning if it does not fit.
6. With little free memory (many programs open), two large songs in a row show the warning. It is stronger if the first one joins the next. Change the order or close the programs: the warning follows within a few seconds.

### Save and open the show

1. With two songs, each with its own outputs, volumes, click and end, save the show. Change a volume: a dot appears next to the name of the show, until it is saved again.
2. Close the app without saving and open it again. The songs, the changed volume and the dot are still there, even before opening the interface. Open it: the songs load and the first one becomes the current one, stopped.
3. With **the output closed**, wait 2 seconds after a change and end `rl-stagelock.exe` in the Task Manager. The next start has the change.
4. With a song playing, New and Open are disabled, and saving does not affect the sound. Pause it, open another show and press Play: only songs of the new show may sound.
5. With changes not saved, press New: the app asks before losing them. Try the three answers.
6. Move the folder with the show and the songs to another place and open it from there: the songs load.
7. Save the show, close the app, delete the file and open the app again: the show is there, with a warning that its file was not found. Save asks for the place, with the `.stage` extension.
8. While choosing the outputs of a new song, press F5: the song is gone, and the others stay.

### Transport

1. Play, pause, resume and stop several times, without pops.
2. With the song paused, move the position bar: the position changes at once.
3. With the song playing and its tempo entered, move it again: the jump waits for the end of the bar and the click stays on time.
4. Without a tempo, the bar is disabled while the song plays.

### Long pause with little memory

1. With two songs loaded and the click on, play the first one and pause it in the middle.
2. In `src-tauri`, run `cargo test --release --lib -- --ignored --nocapture memory_pressure`. It fills the memory of the computer for 1 minute, which gets slow. `STAGELOCK_PAUSE` changes the time, in seconds.
3. Just before it ends, press Play: the song must resume without glitches, and there must be no new late callbacks or xruns.
4. Pause again, wait for the test to end and go to the second song: it must start without glitches too.
5. No warning about the physical memory may appear above the timeline.

The test of step 2 also measures, without an interface, the time to read a buffer of 24 channels after the pause. On 2026-12-31, on a computer with 16 GB, with 10 GB used to fill the memory and 336 MB left, the worst of 5 s of music took 0.45 ms with the song pinned and 2.43 ms without, for a deadline of 6.67 ms (320 frames at 48 kHz). One run, with the disk free.

### Click and Live Rescue

1. Enter the BPM, the time signature and the first beat. The click must match the song until the end.
2. While the song plays, press Hold in the middle of a bar. That bar repeats, without pops and with the click on time, until Release.
3. Try Go back and Skip ahead with 1, 2 and 3 bars, and Esc before the bar ends.
4. Write down the time shown in Measurements after each one. At most, it should be about one bar, plus 100 ms of notice and the output latency.

### Live Rescue on the next beat

With the click on and a song whose bars you can count:

1. Choose "On the next beat". Count out loud with your 1 falling on beat 2 of the click. Press Go back 1 on your last beat or right after it: the strong click comes in on your 1.
2. Repeat with your 1 on the last beat of the bar, and press Skip ahead 1.
3. With a guide that counts the bars, press Go back 1 many times, at any moment: the guide must always say "1" on the next beat, or on the one after if the press was almost on it. There must be no pops.
4. Press Hold on your last beat: the bar starts again on your 1 and repeats until Release.

### Live Rescue: bars, markers and silence

With a song that has its tempo, a guide, some markers, and the click on:

1. Press Go back once: the song goes back 1 bar at the end of the bar. Press it twice before the jump: it goes back 2, and the text at the top says so. Repeat with Skip ahead, and with "On the next beat". Esc cancels the jump.
2. In the middle of a part, press the previous marker: the song goes to the start of the part. Press it during the first bar: it goes to the part before. Press the next marker twice before the jump: it goes two parts ahead. Repeat with the song stopped: it goes at once. Before the first marker and after the last one, the button is off.
3. Press Hold: the button turns amber and shows the way out. Press it again: only its outline is amber until the bar ends, and the song goes on.
4. In the settings, choose "Silence, back at once" and press Hold. The bar plays to its end, and from the first repeat on only the guide and the click sound. Release: everything comes back in full on the 1, without pops.
5. Repeat with "Silence, back with a fade": the sound takes one bar to come back.
6. In the settings of the song, choose the drums too: they go on in the next hold. Save, close and open the show: the choice is still there.
7. While holding in silence, go to a marker, move on with Skip ahead, and press Stop and Play: the sound is always back.

### Pedal

Once with a pedal that acts as a keyboard, and once with a MIDI one. Without a pedal, any MIDI keyboard will do:

1. In the settings, open Pedal, press Choose for Hold and press the pedal. Its name appears. With the dialog closed, each press holds or releases.
2. Choose the same press for Go back: Hold loses it.
3. Press the pedal twice, fast: nothing happens twice by itself from a single press.
4. With a MIDI pedal, put another window in front: it still works. Unplug it and plug it back in: it works again within a few seconds.
5. Close the app and open it again: the pedal does the same.

### Life tone

1. With a free output, turn the tone on at -12 dBFS. Play, pause, stop and turn the master of the other outputs down: the tone must not change.
2. Try to route a track to the same output: it is refused.
3. Disconnect the interface: the tone stops. Reconnect it: the tone only comes back after Rearm.

### Screen

With the song and the life tone playing:

1. In Measurements, press "Freeze the screen for 10 s" (development version only). The sound must continue, with no new xruns or late callbacks.
2. Reload the screen (F5). The sound must continue, and the screen must show the same interface, songs, volumes and position.
3. Refresh the list of interfaces and add another song. The sound must continue.

### Forced exit

Checks whether the driver goes silent when the app dies. Do it with each new interface before relying on the life tone. Keep the volume very low: the sound may get stuck until the interface is turned off and on.

1. Open the output and turn on only the life tone.
2. End `rl-stagelock.exe` in the Details tab of the Task Manager. The tone must stop at once.
3. If a sound remains, turn the interface off and on, and do not rely on the life tone with this driver.
4. In development, with the tone on, press Ctrl+C in the terminal of `pnpm tauri dev --no-watch`. The tone must stop, with nothing stuck.

Results of 2026-12-30, version 0.1.0 (`eecaea3`), at 48 kHz:

| Interface and driver | Playing | Result |
| --- | --- | --- |
| Roland DUO-CAPTURE EX, ASIO, 320 frames | Song | **Failed:** the sound got stuck. The process took about 5 minutes to disappear, and the driver refused to load before and after that, until the interface was turned off and on |
| Roland DUO-CAPTURE EX, ASIO, 320 frames | Life tone | **Failed:** the tone became a buzz and did not stop |
| Roland DUO-CAPTURE EX, WASAPI | Life tone | Passed: it stopped at once |
| Sound card of the laptop, ASIO4ALL v2, 512 frames | Life tone | Passed: it stopped at once |
| Roland DUO-CAPTURE EX, ASIO, Ctrl+C with the change of task 1.6b | Life tone | Passed: it stopped at once |

The same test with another program, on 2026-12-31, with a very quiet 1 kHz tone:

| Program | Interface and driver | Result |
| --- | --- | --- |
| REAPER 7.86 | Roland DUO-CAPTURE EX, ASIO, 320 frames | **The same failure:** the tone became a buzz, a little higher than ours, and the process was still there 47 s later. The sound stopped when the interface was turned off and on |

## Stability

To test only the engine, see [Tests with a real interface](../CONTRIBUTING.md#tests-with-a-real-interface).

### The whole app (Windows)

`scripts/acceptance.mjs` starts the release app and controls it by itself: it plays two 12-stem songs in turns, loading each one again while the other plays, with seeks, holds, jumps, pauses and the life tone. It reports glitches, stops and faults, and measures the memory of the app and of the WebView. The sound is very quiet and the files take about 500 MB in `src-tauri/target/acceptance`, where the reports are also saved.

Close StageLock and the programs you do not need, then build the current version, which the script does not do by itself:

```sh
pnpm tauri build --no-bundle

# Lists the interfaces
node scripts/acceptance.mjs

# 2 hours, then 30 minutes with the CPU and the disk under load
node scripts/acceptance.mjs --device "asio:<driver>"

# Asks you to unplug the interface and plug it back in
node scripts/acceptance.mjs --device "asio:<driver>" --disconnect
```

- `--rate`, `--buffer`, `--minutes` and `--load-minutes` change the defaults. Without `--buffer`, the driver chooses.
- Do not use the app window during the test. The level meters may miss some peaks, because the script reads them too.
- Ctrl+C ends the test early and closes the output first. Never end the app by force.
- It fails with any late callback, xrun, clipping or stop, or if the memory grows from the second quarter of the test to the last by more than 20 MB in the app or 50 MB in the WebView. Tests shorter than about 35 minutes do not judge the memory.

### Results

| Date | Version | Interface and driver | Rate and buffer | Test | Result |
| --- | --- | --- | --- | --- | --- |
| 2026-12-29 | 0.1.0 (`fe24a4a`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | 2 h, then 30 min under load | Passed: 83 song changes and 586 actions, no late callbacks or xruns, worst load 13.1%. Memory: app 1116 to 1118 MB, WebView 258 to 255 MB |
| 2026-12-29 | 0.1.0 (`fe24a4a`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | Disconnection | Passed: the app stayed open, the life tone stopped and only came back after the rearm |
| 2026-12-30 | 0.1.0 (`fe24a4a`) | ASIO4ALL v2 | 48 kHz, 512 frames | 20 min, then 15 min under load | Passed: 19 song changes, no late callbacks or xruns, worst load 7.7%, stable memory |
| 2026-12-30 | 0.1.0 (`fe24a4a`) | ASIO4ALL v2 | 48 kHz, 128, 256 and 2048 frames | 3 min, then 2 min under load, each | Passed: no late callbacks or xruns, worst load 12.5% (128 frames) |
| 2026-12-30 | 0.1.0 (`fe24a4a`) | ASIO4ALL v2 | 48 kHz, 64 frames | 3 min, then 2 min under load | **Failed:** 13365 late callbacks and life tone silenced. Do not use 64 frames |
| 2026-12-30 | 0.1.0 (`fe24a4a`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 640, 1280 and 10240 frames | 3 min, then 2 min under load, each | Passed: no late callbacks or xruns, worst load 2.8% |
| 2026-12-30 | 0.1.0 (`fe24a4a`) | Roland DUO-CAPTURE EX, WASAPI | 48 kHz, 480 frames | 20 min, then 15 min under load | **Failed:** 639 late callbacks and life tone silenced. Probably a false alarm: in a 30 min measurement in silence, Windows skipped callbacks in the same way for about 6 min, but its queue never ran out (at least 96 frames, 2 ms) |
| 2026-12-30 | 0.1.0 with the fix of task 1.7b | Roland DUO-CAPTURE EX, WASAPI | 48 kHz, 480 frames | 20 min, then 15 min under load | Passed: 19 song changes, no late callbacks or xruns, worst load 6.4%, stable memory. Reported latency: 60 to 69 ms |
| 2026-12-30 | 0.1.0 with the fix of task 1.7b | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 112 frames | 20 min, then 15 min under load | **Failed:** 2 late callbacks, both under load; no xruns reported, life tone kept, worst load 24.8%, stable memory. No failures in the 20 min without load |
| 2026-12-30 | 0.1.0 with the fix of task 1.7b | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 112 frames | 30 min soak of the engine | Passed: 2810 songs loaded, no late callbacks or xruns, worst load 24.3%, longest stall 3.3 ms |
| 2026-12-30 | 0.1.0 with the changes of task 1.7c | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 224 frames | 20 min, then 15 min under load | Passed: 19 song changes, no late callbacks or xruns, worst load 8.9%, stable memory. Reported latency: 9.7 ms |
| 2026-12-30 | 0.1.0 (`eecaea3`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 224 frames | 30 min soak of the engine | Passed: 3211 songs loaded, no late callbacks or xruns, worst load 12.1%, longest stall 6 ms |
| 2026-12-30 | 0.1.0 (`eecaea3`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 224 frames | 20 min, then 15 min under load | **Failed:** 1 late callback under load, no xruns reported. No failures in the 20 min without load |
| 2026-12-30 | 0.1.0 (`eecaea3`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 224 frames | 45 min under load, twice | **Failed** once: 1 late callback and 1 that took 118% of its deadline. Passed the other time. Stable memory |
| 2026-12-30 | 0.1.0 (`78aa08a`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 224 frames | 45 min under load, twice | **Failed** once: 1 late callback and 2 that took up to 139% of their deadline. Passed the other time. Same test on the version before task 1.8, alternating with it, for comparison |
| 2026-12-31 | 0.1.0 (`19b9167`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | Save and open the show, driven by a script | Passed: 40 saves while playing, no late callbacks or xruns, worst load 2.5%. New and Open refused while playing, only the new show sounds after a paused one, a moved folder opens, a damaged file is refused and nothing is lost on closing |
| 2026-12-31 | 0.1.0 (`19b9167`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | 30 min soak of the engine | Passed: 3298 songs loaded, no late callbacks or xruns, worst load 8.7%, longest stall 8 ms |
| 2026-12-31 | 0.1.0 (`19b9167`) | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | 2 h, then 30 min under load | Passed: 58 song changes and 590 actions, no late callbacks or xruns, worst load 11.8%. Memory: app 1116 to 1117 MB, WebView 189 to 192 MB |
| 2026-12-31 | 0.1.0 with the changes of task 2.1c | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames | 30 min soak of the engine | Passed: 2175 songs loaded, no late callbacks or xruns, worst load 5.5%, longest stall 8.1 ms |
| 2027-01-01 | 0.1.0 (`7dd80a5`) with the changes of task 2.7 | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames (panel at position 6, smaller buffer unchecked) | 30 min soak of the engine | Passed: 2145 songs loaded, no late callbacks or xruns, worst load 15.5%, longest stall 8.1 ms |
| 2027-01-01 | 0.1.0 (`7dd80a5`) with the changes of task 2.7 | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames (panel at position 6, smaller buffer unchecked) | 2 h 30 min soak of the engine | Passed: 10260 songs loaded, no late callbacks or xruns, worst load 17.3%, longest stall 8.3 ms |
| 2027-01-01 | 0.1.0 (`7dd80a5`) with the changes of task 2.7 | Roland DUO-CAPTURE EX, ASIO | 48 kHz, 320 frames (panel at position 6, smaller buffer unchecked) | Opening and closing the output 200 times | Passed: no memory growth after the first 50 |

### Glitches while another program writes to the disk

Plays the same song of 32 stereo tracks in StageLock and in REAPER, in turns, while another program writes to the same disk without stopping. It takes about 7 minutes, sounds very quiet and uses about 1.5 GB in `src-tauri/target/acceptance`. REAPER opens with settings of its own, so yours do not change, and closes by itself: do not end it by force.

```sh
node scripts/acceptance.mjs --device "asio:<driver>" --reaper "C:/Program Files/REAPER (x64)/reaper.exe"
```

StageLock loads the song before the writing starts, as before a show: the test does not measure how long the next song takes to load with the disk busy.

Results of 2026-12-31, with the DUO-CAPTURE EX on ASIO at 48 kHz and 320 frames, and the files on a SATA SSD (Crucial BX500). REAPER 7.86 with its default settings, 30 s in each round:

| Round | StageLock | REAPER |
| --- | --- | --- |
| 1 | No late callbacks or xruns, worst load 3.6% | Its position advanced only 3.1 s in the 30 s. It reported no failures, but the count is not valid; the cause was not investigated |
| 2 | No late callbacks or xruns, worst load 4.0% | 9 disk underruns |
| 3 | No late callbacks or xruns, worst load 3.8% | 2 disk underruns |

The script looks at REAPER's last failure many times per second, so failures too close together count as one.

### Cost of storing the songs in 24 bits

Time of the callback with 32 stereo tracks, without an interface, on an Intel i5-10210U, on 2026-12-31. Buffer of 320 frames at 48 kHz, 20 s of music, 3 runs of each. Repeat it, in `src-tauri`, with `cargo test --release --lib -- --ignored --nocapture storage_cost`.

| Storage | Memory for 5 min | Average | Worst |
| --- | --- | --- | --- |
| 32-bit float | 3.7 GB | 0.44 to 0.55% of the deadline | 3.14% |
| 24 bits | 2.8 GB | 0.82 to 0.87% of the deadline | 2.52% |

### Cost of overlapping songs

Time of the callback with one song and then two at once, each with 32 stereo tracks in 24 bits, without an interface, on the same computer, on 2026-12-31. Buffer of 320 frames at 48 kHz, 5 s of one song and 15 s of both, 3 runs. Repeat it, in `src-tauri`, with `cargo test --release --lib -- --ignored --nocapture overlap_cost`.

| Songs | Average | Worst |
| --- | --- | --- |
| One | 0.84 to 0.96% of the deadline | 2.12% |
| Two | 1.71 to 1.85% of the deadline | 6.05% |

### Compared with REAPER

Measured on 2026-12-30 while playing the same 12 stereo stems for 20 s, without other load, on an Intel i5-10210U with the DUO-CAPTURE EX on ASIO, at 48 kHz and 112 frames. One run of each. The CPU is a percentage of one core and includes all the processes of the program, with its screen.

| Program | CPU | Private memory |
| --- | --- | --- |
| StageLock, screen updated 30 times per second | 30.7%, of which 4.0% in the main process | 1294 MB |
| StageLock, screen updated 15 times per second | 19.2%, of which 3.1% in the main process | not measured |
| REAPER 7.86, no plugins | 21.5% | 110 MB |

StageLock keeps the current and the next song whole in memory, so the show does not depend on the disk. REAPER reads and resamples the files as it plays.
