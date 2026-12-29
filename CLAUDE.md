# CLAUDE.md — StageLock: Show Control & Playback Engine (Windows / macOS)

## Project Overview
Lightweight, free, open-source (**GPLv3**), ultra-low-latency desktop app for running live shows.
Core features:
- Synchronized multichannel playback of audio stems (backing tracks, guides, click) in WAV, AIFF, FLAC and MP3, with no VST plugins or destructive editing.
- Click (metronome) synthesized in real time from a tempo map (BPM and time signatures) per song.
- Video playback in a secondary window (stage screen) strictly slaved to the audio sample clock.
- Stage redundancy (Master/Slave between two computers over OSC/MIDI) and a continuous life tone (1 kHz) for automatic switchers (e.g. PlayAUDIO12, Radial SW8 or setups with two interfaces).

**License:** GPLv3 allows using the ASIO SDK without a contract with Steinberg and adopting GPL builds of libmpv/FFmpeg. Every new dependency must be GPLv3-compatible.

## Rules and Design
The contributing guide and the architecture below are mandatory, including the versions in the tech stack and the real-time audio rules, which have ZERO EXCEPTIONS in our code.

@CONTRIBUTING.md
@docs/architecture.md

## Mandatory Workflow for the Agent
- Always read `TASKS.md` before starting any change.
- Work on **only ONE task (`[ ]`) at a time**.
- Before marking a task as `[x]` in `TASKS.md`, run and fix every error and warning from the checks in the contributing guide.
- Whatever depends on hardware goes into the manual test script.
- When a task is finished and the tests pass, stop and report what was done and how to test it manually.
