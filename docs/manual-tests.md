# Manual tests

What the automated tests cannot check, because it needs an audio interface and ears. Write down the interface, driver, sample rate, buffer and result.

Lower the volume of the speakers before starting.

**If a sound gets stuck**, turn the volume down and turn the interface off and on. It may happen if the app is ended by force while the output is open (task 1.6b). Always close the output in the app before closing the terminal.

## Audio bench

Run `pnpm tauri dev --no-watch`. Without `--no-watch`, saving any file of the backend restarts the app in the middle of the song. Prepare a folder with 3 or 4 tracks of a real song, whose tempo and first beat you know, and a second folder with any other song.

### Outputs and mixer

1. Choose the interface and open it. The state changes to "Open" and the latency appears.
2. Add the folder. While it loads, scroll and use the other panels: the screen must not freeze.
3. Choose a different output for each track, as far as the interface allows, and put the song in the engine.
4. Play. Confirm **by ear** that each track comes out of the right connector, and that the level meter of that output moves.
5. Move the volumes quickly, and use mute and solo. There must be no pops, and the volume must stay where it was released.

6. In the master, drag the volume of a pair quickly, down to silence and back: L and R move together, without pops, and the other outputs do not change. Unlink them and move only one side.

### Transport

1. Play, pause, resume and stop several times, without pops.
2. With the song paused, move the position bar: the position changes at once.
3. With the song playing and the click enabled, move it again: the jump waits for the end of the bar and the click stays on time.
4. Without a click, the bar is disabled while the song plays.

### Click and Live Rescue

1. Enter the BPM, the time signature and the first beat. The click must match the song until the end.
2. While the song plays, press Hold in the middle of a bar. That bar repeats, without pops and with the click on time, until Release.
3. Try Go back and Skip ahead with 1, 2 and 4 bars, and Cancel jump before the bar ends.
4. Write down the times shown. At most, they should be about one bar, plus 100 ms of notice and the output latency.

### Life tone

1. With a free output, turn the tone on at -12 dBFS. Play, pause, stop and turn the master of the other outputs down: the tone must not change.
2. Try to route a track to the same output: it is refused.
3. Disconnect the interface: the tone stops. Reconnect it: the tone only comes back after Rearm.

### Screen

With the song and the life tone playing:

1. Press "Freeze the screen for 10 s" (development version only). The sound must continue, with no new xruns or late callbacks.
2. Reload the screen (F5). The sound must continue, and the screen must show the same interface, songs, volumes and position.
3. Refresh the list of interfaces and load the second song. The sound must continue.

## Stability

See [Tests with a real interface](../CONTRIBUTING.md#tests-with-a-real-interface).
