//! Audio processing, independent of the device.
//!
//! Everything in `Renderer`, except its creation, runs in the callback: it must not allocate, free,
//! block or panic.

use std::sync::Arc;

use rtrb::{Consumer, Producer};

use super::clock::{Activity, EngineClock, SongId, Transport, TransportState};
use super::life_tone::ToneGenerator;
use super::master::Master;
use super::mixer::{Crossfade, Deck, Hush, Silence};
use super::timeline::{AtEnd, Repeat, fade_frames};

/// A change may return the song that was waiting for the fade and then the one that was playing.
const RETIRED_PER_CUE: usize = 2;
/// The same two songs, and the list of upcoming ones.
const RETIRED_PER_UNLOAD: usize = 3;
/// Samples of the previous song faded at a time, on the stack.
const TAIL_BLOCK: usize = 1024;

pub enum Command {
    Play,
    Pause,
    Stop,
    /// Ignored, like the others that name a song, if it is no longer the current one.
    Seek {
        song: SongId,
        frame: u64,
    },
    /// Changes the song and empties the queue, which belonged to the previous sequence.
    Cue(Box<Deck>),
    /// Leaves the engine without a song or a queue, as before the first `Cue`.
    Unload,
    /// Replaces the upcoming songs, without affecting the current one.
    Queue(Box<Upcoming>),
    /// Leaves the repeated section at the end of the current pass.
    ReleaseRepeat,
    /// Repeats a section until released, without changing the timeline.
    Hold {
        song: SongId,
        hold: Hold,
    },
    /// Replaces the previous jump.
    ScheduleJump {
        song: SongId,
        jump: Jump,
    },
    CancelJump,
}

/// On reaching `at`, continues from `to` without losing the beat.
#[derive(Clone, Copy)]
pub struct Jump {
    pub at: u64,
    pub to: u64,
    /// Section to repeat from the landing on, until released.
    pub hold: Option<Hold>,
}

/// Section the operator repeats.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Hold {
    pub start: u64,
    pub end: u64,
    /// From the first time it goes back.
    pub silence: Option<Silence>,
}

/// Upcoming songs, in order.
pub struct Upcoming {
    /// Identifies this list to the `Engine`.
    pub serial: u64,
    /// Current song when the list was built. If it is another one by now, the list is outdated.
    after: SongId,
    /// Boxed, so that one can leave the list in the callback.
    decks: Vec<Option<Box<Deck>>>,
    /// Index of the next one. Earlier positions hold songs already played, waiting to be dropped.
    next: usize,
    /// Another song follows these, but it is not ready yet.
    more_pending: bool,
}

impl Upcoming {
    pub fn new(serial: u64, after: SongId, decks: Vec<Deck>, more_pending: bool) -> Self {
        Self {
            serial,
            after,
            decks: decks.into_iter().map(|deck| Some(Box::new(deck))).collect(),
            next: 0,
            more_pending,
        }
    }

    fn next_deck(&mut self) -> Option<&mut Option<Box<Deck>>> {
        self.decks.get_mut(self.next).filter(|deck| deck.is_some())
    }

    fn is_next_ready(&self) -> bool {
        self.next < self.decks.len()
    }
}

/// Previous song, which goes on underneath the current one until its end. It ignores its timeline
/// and Live Rescue, but not Pause and Stop.
struct Tail {
    deck: Box<Deck>,
    /// Next frame to be read.
    position: u64,
    /// As in `Renderer`.
    gain: u32,
    /// Fading out for good.
    leaving: bool,
}

impl Tail {
    fn is_over(&self) -> bool {
        self.position >= self.deck.frames || (self.leaving && self.gain == 0)
    }
}

/// What the callback no longer uses, to be freed outside it.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "the song only exists to be dropped")
)]
pub enum Retired {
    Deck(Box<Deck>),
    Upcoming(Box<Upcoming>),
}

/// Progress of the repeated section containing the position.
#[derive(Default)]
struct RepeatProgress {
    /// Completed passes.
    passes: u32,
    released: bool,
}

#[derive(Clone, Copy)]
struct LiveRepeat {
    start: u64,
    end: u64,
    silence: Option<Silence>,
    released: bool,
}

impl LiveRepeat {
    fn new(hold: Hold) -> Self {
        Self {
            start: hold.start,
            end: hold.end,
            silence: hold.silence,
            released: false,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransitionKind {
    /// With the section to hold after it, if any.
    Scheduled(Option<Hold>),
    Live,
    Timeline,
    /// Goes on past the end of a section held in silence, so the sound is already back there.
    Leave,
}

/// Detours from the normal course of the song. A transport jump or another song discards them all.
#[derive(Default)]
struct Detours {
    /// Of the timeline section containing the position.
    repeat: RepeatProgress,
    live: Option<LiveRepeat>,
    scheduled: Option<Jump>,
    /// Jump in progress. Decided when the crossfade begins, so it does not change halfway through.
    transition: Option<(Crossfade, TransitionKind)>,
    /// Frame of the stop and length of the fade that ends there.
    stop: Option<(u64, u64)>,
}

impl Detours {
    /// Section to hold after a jump that has not landed yet.
    fn pending_hold(&mut self) -> Option<&mut Option<Hold>> {
        let hold = match &mut self.transition {
            Some((_, TransitionKind::Scheduled(hold))) => hold,
            _ => &mut self.scheduled.as_mut()?.hold,
        };
        hold.is_some().then_some(hold)
    }
}

/// The renderer's ends of the queues shared with the `Engine`.
pub struct Queues {
    pub commands: Consumer<Command>,
    pub retired: Producer<Retired>,
}

pub struct Renderer {
    commands: Consumer<Command>,
    retired: Producer<Retired>,
    clock: Arc<EngineClock>,
    deck: Option<Box<Deck>>,
    tail: Option<Tail>,
    upcoming: Option<Box<Upcoming>>,
    state: TransportState,
    /// Next frame to be read.
    position: u64,
    /// Frames of silence left before the next song, in the `Waiting` state.
    wait: u64,
    detours: Detours,
    /// Orders received after a jump that is still waiting for the fade: they apply from the
    /// destination on.
    next_detours: Detours,
    /// The operator has just changed the position, or let the song go on from it. If the next song
    /// should have started before it, it starts now, as far ahead as it would be.
    moved: bool,
    /// Song change and jump waiting for the fade-out to finish.
    next_deck: Option<Box<Deck>>,
    /// The current song leaves at the end of the fade, and no other takes its place.
    unloading: bool,
    jump: Option<u64>,
    /// Fade gain, from 0 to `fade_frames`. An integer, so errors do not accumulate.
    gain: u32,
    fade_frames: u32,
    /// Frames of the current block already produced, which the master clock does not count yet.
    produced: u64,
    master: Master,
    /// Independent of the transport: plays even without a song.
    life_tone: ToneGenerator,
}

impl Renderer {
    pub fn new(
        Queues { commands, retired }: Queues,
        clock: Arc<EngineClock>,
        deck: Option<Box<Deck>>,
        upcoming: Option<Box<Upcoming>>,
        master: Master,
        life_tone: ToneGenerator,
        sample_rate: u32,
    ) -> Self {
        // A new output never starts playing.
        let last = clock.now();
        let same_song = last.song == deck.as_ref().map(|deck| deck.id);
        let start = deck.as_ref().map_or(0, |deck| deck.start);
        let (state, position) = match last.state {
            // The song was changed without the previous output ever knowing.
            _ if !same_song => (TransportState::Stopped, start),
            state if state.is_running() => (TransportState::Paused, last.position),
            state => (state, last.position),
        };
        Self {
            commands,
            retired,
            clock,
            deck,
            tail: None,
            upcoming,
            state,
            position,
            wait: 0,
            detours: Detours::default(),
            next_detours: Detours::default(),
            moved: false,
            next_deck: None,
            unloading: false,
            jump: None,
            gain: 0,
            fade_frames: fade_frames(sample_rate),
            produced: 0,
            master,
            life_tone,
        }
    }

    /// Applies pending commands and reads the mixer settings. Call once at the start of each
    /// callback.
    pub fn take_commands(&mut self) {
        // The change in progress will return a song too.
        let reserved = usize::from(self.next_deck.is_some() || self.unloading);
        if self.retired.slots() > reserved
            && let Some(tail) = self.tail.take_if(|tail| tail.is_over())
        {
            self.retire(Retired::Deck(tail.deck));
        }
        while let Ok(command) = self.commands.peek() {
            let retired = match command {
                Command::Cue(_) => RETIRED_PER_CUE,
                Command::Unload => RETIRED_PER_UNLOAD,
                // The change in progress will return a song too.
                Command::Queue(_) => 1 + usize::from(self.next_deck.is_some() || self.unloading),
                _ => 0,
            };
            if self.retired.slots() < retired {
                // No room to return what goes out of use; tries again on the next callback.
                break;
            }
            let Ok(command) = self.commands.pop() else {
                break;
            };
            self.apply(command);
        }
        self.master.read_volumes();
        let tail = self.tail.as_mut().map(|tail| &mut tail.deck);
        let decks = [self.deck.as_mut(), self.next_deck.as_mut(), tail];
        for deck in decks.into_iter().flatten() {
            deck.read_controls();
        }
    }

    fn apply(&mut self, command: Command) {
        match command {
            // While waiting or after the end, there is nothing left to play of the current song.
            Command::Play
                if self.state != TransportState::Playing
                    && self.is_at_end()
                    && !self.is_outlasted() =>
            {
                self.advance(TransportState::Playing);
            }
            Command::Play if self.target().is_some() => {
                self.state = TransportState::Playing;
            }
            Command::Pause if self.state.is_running() => {
                self.state = TransportState::Paused;
            }
            Command::Play | Command::Pause => {}
            Command::Stop => {
                self.state = TransportState::Stopped;
                self.leave_tail();
                self.jump_to(self.target().map_or(0, |deck| deck.start));
            }
            Command::Seek { song, frame } if self.is_current(song) => {
                let (start, end) = self
                    .target()
                    .map_or((0, 0), |deck| (deck.start, deck.frames));
                self.jump_to(frame.min(end).max(start));
                if self.state == TransportState::Waiting {
                    self.state = TransportState::Playing;
                }
            }
            Command::Cue(deck) => {
                self.state = TransportState::Stopped;
                self.leave_tail();
                self.jump_to(deck.start);
                if let Some(upcoming) = &mut self.upcoming {
                    upcoming.next = upcoming.decks.len();
                    upcoming.more_pending = false;
                }
                self.unloading = false;
                if let Some(unused) = self.next_deck.replace(deck) {
                    self.retire(Retired::Deck(unused));
                }
            }
            Command::Unload => {
                self.state = TransportState::Stopped;
                self.leave_tail();
                self.jump_to(0);
                self.unloading = true;
                if let Some(unused) = self.upcoming.take() {
                    self.retire(Retired::Upcoming(unused));
                }
                if let Some(unused) = self.next_deck.take() {
                    self.retire(Retired::Deck(unused));
                }
            }
            Command::Queue(upcoming) if !self.is_current(upcoming.after) => {
                // The `Engine` sends another one when it notices the song has changed.
                self.retire(Retired::Upcoming(upcoming));
            }
            Command::Queue(upcoming) => {
                if let Some(old) = self.upcoming.replace(upcoming) {
                    self.retire(Retired::Upcoming(old));
                }
                // It stopped at the end because the next song was not ready: now it can be
                // prepared.
                if self.state == TransportState::Stopped && self.is_at_end() {
                    self.advance(TransportState::Stopped);
                }
            }
            Command::ReleaseRepeat => {
                let detoured = self.is_detoured();
                self.release_repeat();
                self.moved |= detoured && !self.is_detoured();
            }
            Command::Hold { song, hold } if self.is_current(song) => {
                self.orders().live = Some(LiveRepeat::new(hold));
            }
            Command::ScheduleJump { song, jump } if self.is_current(song) => {
                self.orders().scheduled = Some(jump);
            }
            Command::CancelJump => {
                let detoured = self.is_detoured();
                self.orders().scheduled = None;
                self.moved |= detoured && !self.is_detoured();
            }
            Command::Seek { .. } | Command::Hold { .. } | Command::ScheduleJump { .. } => {}
        }
    }

    fn jump_to(&mut self, position: u64) {
        self.jump = Some(position);
        self.next_detours = Detours::default();
    }

    /// Where the operator's orders are kept: a pending transport jump discards the ones before it,
    /// but not the ones that came after.
    fn orders(&mut self) -> &mut Detours {
        if self.jump.is_some() {
            &mut self.next_detours
        } else {
            &mut self.detours
        }
    }

    /// Releases the section containing the position, the operator's before the timeline's. Outside
    /// both, gives up on the one the operator created further ahead. If a jump is about to start a
    /// hold, only the hold is given up.
    fn release_repeat(&mut self) {
        if let Some(hold) = self.orders().pending_hold() {
            *hold = None;
            return;
        }
        let position = self.position;
        let in_timeline =
            self.jump.is_none() && !self.detours.repeat.released && self.current_repeat().is_some();
        let live = &mut self.orders().live;
        let inside = live
            .as_ref()
            .is_some_and(|live| !live.released && live.start <= position && position < live.end);
        if in_timeline && !inside {
            self.detours.repeat.released = true;
        } else if let Some(live) = live {
            live.released = true;
        }
    }

    /// Fills `out`, interleaved in `channels` channels, and advances the clocks.
    pub fn process(&mut self, out: &mut [f32], channels: usize) {
        if channels == 0 {
            return;
        }
        out.fill(0.0);
        let total = out.len() / channels;
        self.produced = 0;
        let mut rest = &mut *out;
        while !rest.is_empty() {
            self.settle();
            let (own, tail) = (self.run_length(), self.tail_length());
            let limit = [own, tail].into_iter().filter(|&frames| frames > 0).min();
            let available = rest.len() / channels;
            let frames = limit.map_or(0, |limit| {
                available.min(usize::try_from(limit).unwrap_or(usize::MAX))
            });
            if frames == 0 {
                break;
            }
            // The current song may stop at the end of this stretch, but not before.
            let tail_sounds = self.tail_should_sound();
            let Some((run, tail)) = rest.split_at_mut_checked(frames * channels) else {
                break;
            };
            if own > 0 && self.state == TransportState::Waiting {
                self.count_down(frames as u64);
            } else if own > 0 {
                self.play(run, channels, frames as u64);
            }
            // After it, whose fades must not affect the previous song.
            self.play_tail(run, channels, tail_sounds);
            self.produced += frames as u64;
            rest = tail;
        }
        self.settle();
        self.master.apply(out, channels);
        self.life_tone.render(out, channels);
        self.clock.advance_device(total as u64);
        self.clock.set_activity(self.activity());
        self.clock.set_repeating(self.repeating());
        let tail = self.tail.as_ref().filter(|tail| !tail.leaving);
        let left = tail.map(|tail| (tail.deck.id, tail.deck.frames.saturating_sub(tail.position)));
        self.clock.set_ending(left.filter(|(_, left)| *left > 0));
        self.clock.set_transport(Transport {
            state: self.state,
            song: self.target().map(|deck| deck.id),
            position: self.jump.unwrap_or(self.position),
        });
    }

    /// The current song or the one that will replace it at the end of the fade.
    fn target(&self) -> Option<&Deck> {
        if self.unloading {
            return None;
        }
        self.next_deck.as_deref().or(self.deck.as_deref())
    }

    fn is_current(&self, song: SongId) -> bool {
        self.target().is_some_and(|deck| deck.id == song)
    }

    fn activity(&self) -> Activity {
        let Detours {
            live,
            scheduled,
            transition,
            ..
        } = if self.jump.is_some() {
            &self.next_detours
        } else {
            &self.detours
        };
        let jumping = transition.and_then(|(_, kind)| match kind {
            TransitionKind::Scheduled(hold) => Some(hold),
            _ => None,
        });
        let pending_hold = jumping.or(scheduled.map(|jump| jump.hold)).flatten();
        Activity {
            wait: if self.state == TransportState::Waiting {
                self.wait
            } else {
                0
            },
            repeating: pending_hold.is_some()
                || live.is_some_and(|live| !live.released)
                || self.current_repeat().is_some_and(|r| self.will_repeat(&r)),
            jump_scheduled: scheduled.is_some() || jumping.is_some(),
            silenced: self.jump.is_none() && self.is_hushed(),
        }
    }

    fn is_hushed(&self) -> bool {
        let deck = self.deck.as_ref();
        deck.is_some_and(|deck| matches!(deck.hush, Hush::Silent(_)))
    }

    /// Section containing the position that will repeat. If there are two, the one that ends first.
    fn repeating(&self) -> Option<(u64, u64)> {
        if self.jump.is_some() {
            return None;
        }
        let live = self.detours.live;
        let live = live.filter(|live| !live.released && live.start <= self.position);
        let timeline = self.current_repeat().filter(|r| self.will_repeat(r));
        let sections = [
            live.map(|live| (live.start, live.end)),
            timeline.map(|repeat| (repeat.start, repeat.end)),
        ];
        sections.into_iter().flatten().min_by_key(|(_, end)| *end)
    }

    /// Where the current song starts.
    fn song_start(&self) -> u64 {
        self.deck.as_ref().map_or(0, |deck| deck.start)
    }

    /// Where the current song ends.
    fn song_frames(&self) -> u64 {
        self.deck.as_ref().map_or(0, |deck| deck.frames)
    }

    fn current_repeat(&self) -> Option<Repeat> {
        self.next_repeat()
            .filter(|repeat| repeat.start <= self.position)
    }

    /// The current section or the next one.
    fn next_repeat(&self) -> Option<Repeat> {
        self.deck.as_ref()?.timeline.next_repeat(self.position)
    }

    fn next_stop(&self) -> Option<u64> {
        self.deck.as_ref()?.timeline.next_stop(self.position)
    }

    /// Whether the song should sound. Otherwise, whatever is sounding is fading out.
    fn is_sounding(&self) -> bool {
        self.state == TransportState::Playing && self.jump.is_none() && self.next_deck.is_none()
    }

    /// Whether the current song has ended and is still the chosen one.
    fn is_at_end(&self) -> bool {
        self.deck.is_some()
            && self.position >= self.song_frames()
            && self.jump.is_none()
            && self.next_deck.is_none()
    }

    /// Completes what can only happen in silence and handles the end of the song.
    fn settle(&mut self) {
        if self.position >= self.song_frames() {
            self.gain = 0;
        }
        if self.gain == 0 {
            if std::mem::take(&mut self.unloading)
                && let Some(old) = self.deck.take()
            {
                self.retire(Retired::Deck(old));
            }
            if let Some(deck) = self.next_deck.take()
                && let Some(old) = self.deck.replace(deck)
            {
                self.retire(Retired::Deck(old));
            }
            if let Some(position) = self.jump.take() {
                self.position = position;
                self.moved = true;
                self.detours = std::mem::take(&mut self.next_detours);
                if let Some(deck) = &mut self.deck {
                    deck.hush = Hush::Open;
                }
            }
            if let Some(deck) = &mut self.deck {
                deck.skip_ramps();
            }
        }
        // This terminates: each iteration consumes a song from the queue or stops playing.
        while self.is_sounding() {
            if self.overlap_is_due() && self.start_overlap() {
                continue;
            }
            if self.position < self.song_frames() || self.is_outlasted() {
                break;
            }
            self.finish_song();
        }
        if self.is_sounding() && self.position == self.song_start() && self.gain == 0 {
            // There is no previous sound to blend with, and a fade would soften the first attack.
            self.gain = self.fade_frames;
        }
    }

    fn at_end(&self) -> AtEnd {
        let deck = self.deck.as_ref();
        deck.map_or(AtEnd::Stop, |deck| deck.timeline.at_end())
    }

    fn is_next_ready(&self) -> bool {
        let upcoming = self.upcoming.as_ref();
        upcoming.is_some_and(|upcoming| upcoming.is_next_ready())
    }

    /// Whether another song follows, even if it is not ready.
    fn has_next(&self) -> bool {
        let upcoming = self.upcoming.as_ref();
        self.is_next_ready() || upcoming.is_some_and(|upcoming| upcoming.more_pending)
    }

    /// Frame of the current song where the next one starts, if they overlap.
    fn overlap_point(&self) -> Option<u64> {
        match self.at_end() {
            AtEnd::Overlap(frames) => {
                let point = self.song_frames().saturating_sub(frames);
                Some(point.max(self.song_start()))
            }
            _ => None,
        }
    }

    /// Whether the song will leave its normal course before going on.
    fn is_detoured(&self) -> bool {
        let detours = &self.detours;
        detours.scheduled.is_some()
            || detours.transition.is_some()
            || detours.live.is_some_and(|live| !live.released)
            || self.current_repeat().is_some_and(|r| self.will_repeat(&r))
    }

    /// Whether the next song starts now, over this one. What the operator ordered comes first, and
    /// only two songs sound at once. Without an overlap, the next one waits for the end of this one.
    fn overlap_is_due(&self) -> bool {
        let reached = self
            .overlap_point()
            .is_some_and(|point| self.position == point || (self.moved && self.position > point));
        reached
            && self.position < self.song_frames()
            && self.is_next_ready()
            && self.tail.as_ref().is_none_or(Tail::is_over)
            && !self.is_detoured()
            && self.detours.stop.is_none()
    }

    /// The next song becomes the current one, and this one goes on underneath it. False if there is
    /// none.
    fn start_overlap(&mut self) -> bool {
        let ahead = self.position - self.overlap_point().unwrap_or(self.position);
        let Some(queue) = self.upcoming.as_deref_mut() else {
            return false;
        };
        let (Some(slot), Some(deck)) = (queue.next_deck(), &mut self.deck) else {
            return false;
        };
        let Some(next) = slot.take() else {
            return false;
        };
        let mut old = std::mem::replace(deck, next);
        // One that has ended and could not be returned yet goes back with the queue.
        *slot = self.tail.take().map(|tail| tail.deck);
        queue.next += 1;
        old.leave_click();
        // It is no longer being held, and nothing would bring its sound back.
        old.hush = old.hush.interrupted(self.fade_frames);
        self.tail = Some(Tail {
            deck: old,
            position: self.position,
            gain: self.gain,
            leaving: false,
        });
        deck.read_controls();
        deck.skip_ramps();
        self.position = deck.start.saturating_add(ahead).min(deck.frames);
        self.gain = 0;
        self.detours = Detours::default();
        self.moved = false;
        true
    }

    /// Whether the previous song is still sounding when the show would stop after this one: it stops
    /// once both have ended.
    fn is_outlasted(&self) -> bool {
        let goes_on = match self.at_end() {
            AtEnd::Stop => false,
            AtEnd::ContinueAfter(_) => self.has_next(),
            AtEnd::Continue | AtEnd::Overlap(_) => self.is_next_ready(),
        };
        let tail = self.tail.as_ref();
        !goes_on && tail.is_some_and(|tail| !tail.leaving && !tail.is_over())
    }

    fn leave_tail(&mut self) {
        if let Some(tail) = &mut self.tail {
            tail.leaving = true;
        }
    }

    fn tail_should_sound(&self) -> bool {
        self.state.is_running() && self.tail.as_ref().is_some_and(|tail| !tail.leaving)
    }

    /// As `run_length`, for the previous song.
    fn tail_length(&self) -> u64 {
        let Some(tail) = self.tail.as_ref().filter(|tail| !tail.is_over()) else {
            return 0;
        };
        let fade = if !self.tail_should_sound() {
            u64::from(tail.gain)
        } else if tail.gain < self.fade_frames {
            u64::from(self.fade_frames - tail.gain)
        } else {
            u64::MAX
        };
        fade.min(tail.deck.frames - tail.position)
    }

    /// Adds a stretch of the previous song, which does not go past the end of its fade.
    fn play_tail(&mut self, run: &mut [f32], channels: usize, sounds: bool) {
        let full = self.fade_frames;
        let Some(tail) = self.tail.as_mut().filter(|tail| !tail.is_over()) else {
            return;
        };
        if !sounds && tail.gain == 0 {
            return;
        }
        let start = |position| usize::try_from(position).unwrap_or(usize::MAX);
        if sounds && tail.gain == full {
            tail.deck.mix(start(tail.position), run, channels, None);
            tail.position += (run.len() / channels) as u64;
            return;
        }
        // Apart from the current song, which has its own fade.
        let mut block = [0.0; TAIL_BLOCK];
        for part in run.chunks_mut((TAIL_BLOCK / channels).max(1) * channels) {
            // No interface has as many channels as the block has samples.
            if let Some(faded) = block.get_mut(..part.len()) {
                faded.fill(0.0);
                tail.deck.mix(start(tail.position), faded, channels, None);
                let faded = faded.chunks_exact(channels);
                for (frame, faded) in part.chunks_exact_mut(channels).zip(faded) {
                    tail.gain = if sounds {
                        (tail.gain + 1).min(full)
                    } else {
                        tail.gain.saturating_sub(1)
                    };
                    let gain = tail.gain as f32 / full as f32;
                    for (sample, faded) in frame.iter_mut().zip(faded) {
                        *sample += faded * gain;
                    }
                }
            }
            tail.position += (part.len() / channels) as u64;
        }
    }

    fn finish_song(&mut self) {
        let has_next = self.has_next();
        match self.at_end() {
            AtEnd::ContinueAfter(frames) if has_next && frames > 0 => {
                self.state = TransportState::Waiting;
                self.wait = frames;
            }
            // The next one was not ready at the point of the overlap, or the point was changed.
            AtEnd::Continue | AtEnd::ContinueAfter(_) | AtEnd::Overlap(_) => {
                self.advance(TransportState::Playing);
            }
            AtEnd::Stop => self.advance(TransportState::Stopped),
        }
    }

    /// Moves to the start of the next song. If it is not ready, stops at the end of the current
    /// one; if there is no other, goes back to the start of the current one.
    fn advance(&mut self, state: TransportState) {
        self.gain = 0;
        self.detours = Detours::default();
        if let Some(deck) = &mut self.deck {
            deck.hush = Hush::Open;
        }
        let upcoming = self.upcoming.as_deref_mut();
        let more_pending = upcoming.as_ref().is_some_and(|queue| queue.more_pending);
        let next = upcoming.and_then(|queue| {
            let index = queue.next;
            let next = queue.decks.get_mut(index)?.as_mut()?;
            queue.next += 1;
            Some(next)
        });
        if let (Some(next), Some(deck)) = (next, &mut self.deck) {
            // The finished song takes the place of the next one until the queue is replaced.
            std::mem::swap(deck, next);
            deck.read_controls();
            deck.skip_ramps();
            self.state = state;
            self.position = deck.start;
        } else {
            self.state = TransportState::Stopped;
            self.position = if more_pending {
                self.song_frames()
            } else {
                self.song_start()
            };
        }
        if self.state == TransportState::Stopped {
            self.leave_tail();
        }
    }

    /// Frames that can be processed at once, up to the next change. Zero in silence.
    fn run_length(&self) -> u64 {
        if self.state == TransportState::Waiting {
            self.wait
        } else {
            let fade = if !self.is_sounding() {
                u64::from(self.gain)
            } else if self.gain < self.fade_frames {
                u64::from(self.fade_frames - self.gain)
            } else {
                u64::MAX
            };
            fade.min(self.next_boundary().saturating_sub(self.position))
        }
    }

    /// Next frame where something may start or end: end of the song, next song, stop, jump, repeated
    /// section and the fades that precede them.
    fn next_boundary(&self) -> u64 {
        let Detours {
            live,
            scheduled,
            transition,
            ..
        } = &self.detours;
        let repeat = self.next_repeat();
        let starts = [
            live.map(|live| live.start),
            repeat.map(|repeat| repeat.start),
            transition.map(|(crossfade, _)| crossfade.at),
            self.overlap_point(),
        ];
        let ends = [
            self.next_stop(),
            scheduled.map(|jump| jump.at),
            live.map(|live| live.end),
            repeat.map(|repeat| repeat.end),
        ];
        let fade = u64::from(self.fade_frames);
        let ends = ends.into_iter().flatten();
        let ends = ends.flat_map(|end| [end.saturating_sub(fade), end]);
        starts
            .into_iter()
            .flatten()
            .chain(ends)
            .filter(|&frame| frame > self.position)
            .fold(self.song_frames(), u64::min)
    }

    fn count_down(&mut self, frames: u64) {
        self.wait = self.wait.saturating_sub(frames);
        if self.wait == 0 {
            self.advance(TransportState::Playing);
        }
    }

    /// Plays a stretch that ends, at most, at the next change.
    fn play(&mut self, run: &mut [f32], channels: usize, frames: u64) {
        let repeat = self.current_repeat();
        self.moved = false;
        if self.detours.transition.is_none() {
            self.detours.transition = self.choose_transition().map(|(crossfade, kind)| {
                let into = self.hush_after(kind, crossfade.frames);
                (Crossfade { into, ..crossfade }, kind)
            });
        }
        let crossfade = self.detours.transition.map(|(crossfade, _)| crossfade);
        if let Some(deck) = &mut self.deck {
            let start = usize::try_from(self.position).unwrap_or(usize::MAX);
            deck.mix(start, run, channels, crossfade);
        }
        self.fade_into_stop(run, channels);
        self.apply_fade(run, channels);
        self.position += frames;

        if self
            .detours
            .stop
            .take_if(|(at, _)| *at <= self.position)
            .is_some()
        {
            // Already in silence, even if another fade-out was in progress.
            if self.is_sounding() {
                self.state = TransportState::Paused;
            }
            self.gain = 0;
        }
        let arrived = |(crossfade, _): &mut (Crossfade, _)| crossfade.at <= self.position;
        if let Some((crossfade, kind)) = self.detours.transition.take_if(arrived) {
            self.position = crossfade.to;
            self.moved = true;
            if let Some(deck) = &mut self.deck {
                deck.hush = crossfade.into;
            }
            if matches!(kind, TransitionKind::Scheduled(_) | TransitionKind::Live) {
                let now = self.clock.device_frames() + self.produced + frames;
                self.clock.set_corrected(now);
            }
            match kind {
                TransitionKind::Scheduled(hold) => {
                    self.detours.live = hold.map(LiveRepeat::new);
                }
                TransitionKind::Live => {}
                TransitionKind::Timeline => {
                    let passes = &mut self.detours.repeat.passes;
                    *passes = passes.saturating_add(1);
                }
                TransitionKind::Leave => self.detours.live = None,
            }
        } else {
            let position = self.position;
            self.detours.live.take_if(|live| live.end <= position);
        }
        // Released too late for the crossfade that brings the sound back.
        if self.detours.live.is_none()
            && let Some(deck) = &mut self.deck
        {
            deck.hush = deck.hush.interrupted(self.fade_frames);
        }
        if self.current_repeat() != repeat {
            self.detours.repeat = RepeatProgress::default();
        }
    }

    /// Jump that should start now, if any. An operator order outranks the timeline.
    fn choose_transition(&mut self) -> Option<(Crossfade, TransitionKind)> {
        let position = self.position;
        let fade = u64::from(self.fade_frames);
        // In a repeating section, one that is behind waits for the next pass.
        let repeating = self.repeating();
        let missed = self.detours.scheduled.take_if(|jump| {
            jump.at <= position && repeating.is_none_or(|(start, _)| jump.at <= start)
        });
        self.moved |= missed.is_some();
        let stop = self.detours.stop.map_or(0, |(at, _)| at);
        // Shorter than usual if the order arrived, or a jump landed, close to the end.
        let begin = |at: u64, to: u64| {
            let frames = at.checked_sub(position)?;
            (frames > 0 && frames <= fade && at > stop).then_some(Crossfade {
                at,
                to,
                frames,
                into: Hush::Open,
            })
        };

        let scheduled = self.detours.scheduled;
        if let Some(jump) = scheduled
            && let Some(crossfade) = begin(jump.at, jump.to)
        {
            self.detours.scheduled = None;
            return Some((crossfade, TransitionKind::Scheduled(jump.hold)));
        }
        // A higher-priority jump right after the end of the section must not be blocked by it.
        let overtaken = |end: u64, other: Option<u64>| {
            other.is_some_and(|at| at.checked_sub(end).is_some_and(|after| after < fade))
        };
        let scheduled = scheduled.map(|jump| jump.at);
        let live = self
            .detours
            .live
            .filter(|live| !live.released && live.start <= position);
        if let Some(live) = live
            && !overtaken(live.end, scheduled)
            && let Some(crossfade) = begin(live.end, live.start)
        {
            return Some((crossfade, TransitionKind::Live));
        }
        let repeat = self.current_repeat().filter(|repeat| {
            self.will_repeat(repeat)
                && !overtaken(repeat.end, scheduled)
                && !overtaken(repeat.end, live.map(|live| live.end))
        });
        if let Some(repeat) = repeat
            && let Some(crossfade) = begin(repeat.end, repeat.start)
        {
            return Some((crossfade, TransitionKind::Timeline));
        }
        let left = self.detours.live.filter(|live| live.released)?;
        let blocked = overtaken(left.end, scheduled) || overtaken(left.end, repeat.map(|r| r.end));
        if blocked || !self.is_hushed() {
            return None;
        }
        Some((begin(left.end, left.end)?, TransitionKind::Leave))
    }

    /// Which tracks sound after a jump.
    fn hush_after(&self, kind: TransitionKind, frames: u64) -> Hush {
        let hush = self.deck.as_ref().map_or(Hush::Open, |deck| deck.hush);
        let hush = hush.advanced(frames);
        let live = self.detours.live;
        let silence = match kind {
            TransitionKind::Scheduled(hold) => hold.and_then(|hold| hold.silence),
            TransitionKind::Live => live.and_then(|live| live.silence),
            // Inside what the operator is holding.
            TransitionKind::Timeline if live.is_some_and(|live| !live.released) => return hush,
            TransitionKind::Timeline | TransitionKind::Leave => None,
        };
        silence.map_or_else(|| hush.lifted(), Hush::Silent)
    }

    /// Whether the timeline section containing the position will still go back to its start.
    fn will_repeat(&self, repeat: &Repeat) -> bool {
        let progress = &self.detours.repeat;
        let next = progress.passes.saturating_add(1);
        !progress.released && repeat.passes.is_none_or(|passes| next < passes)
    }

    /// Reaches silence on the last frame before the stop, so nothing after it is heard.
    fn fade_into_stop(&mut self, run: &mut [f32], channels: usize) {
        if self.detours.stop.is_none() {
            // A jump before the stop, or at the same frame, avoids it.
            let jump = self.detours.transition.map(|(crossfade, _)| crossfade.at);
            let left = |stop: u64| stop - self.position;
            self.detours.stop = self
                .next_stop()
                .filter(|&stop| left(stop) <= u64::from(self.fade_frames))
                .filter(|&stop| jump.is_none_or(|at| stop < at))
                .map(|stop| (stop, left(stop)));
        }
        let Some((stop, frames)) = self.detours.stop else {
            return;
        };
        let left = stop.saturating_sub(self.position);
        for (frame, left) in run.chunks_exact_mut(channels).zip((0..left).rev()) {
            let gain = left as f32 / frames as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    fn apply_fade(&mut self, run: &mut [f32], channels: usize) {
        let rising = self.is_sounding();
        if rising && self.gain == self.fade_frames {
            return;
        }
        for frame in run.chunks_exact_mut(channels) {
            self.gain = if rising {
                (self.gain + 1).min(self.fade_frames)
            } else {
                self.gain.saturating_sub(1)
            };
            let gain = self.gain as f32 / self.fade_frames as f32;
            for sample in frame {
                *sample *= gain;
            }
        }
    }

    fn retire(&mut self, unused: Retired) {
        if let Err(rtrb::PushError::Full(unused)) = self.retired.push(unused) {
            // `take_commands` guarantees the room. If that failed, leaking would be better than
            // freeing.
            std::mem::forget(unused);
        }
    }
}

#[cfg(test)]
mod tests {
    use assert_no_alloc::assert_no_alloc;
    use rtrb::RingBuffer;

    use super::*;
    use crate::audio::click::tests::test_click;
    use crate::audio::engine::mixer::{MixControls, OutputRoute, TrackSettings};
    use crate::audio::engine::timeline::{Action, Kept, Timeline};
    use crate::audio::loader::pcm::Pcm;
    use crate::audio::loader::{Song, Stem};
    use TransportState::{Paused, Playing, Stopped, Waiting};

    const RATE: u32 = 48_000;
    const FADE: usize = 240;

    fn song(stems: Vec<Vec<Vec<f32>>>) -> Arc<Song> {
        Arc::new(Song {
            sample_rate: RATE,
            stems: stems
                .into_iter()
                .map(|channels| Stem {
                    name: String::new(),
                    channels: channels.into_iter().map(Pcm::Float).collect(),
                    unknown_delay: false,
                })
                .collect(),
            rejected_files: Vec::new(),
            pin: Default::default(),
        })
    }

    const DEFAULT: TrackSettings = TrackSettings {
        gain: 1.0,
        muted: false,
        solo: false,
        output: OutputRoute::Pair(0),
    };

    /// All tracks on outputs 1-2, without changing the volume.
    fn deck(song: Arc<Song>) -> Box<Deck> {
        let controls = MixControls::new(&vec![DEFAULT; song.stems.len()]);
        Box::new(Deck::new(
            SongId::FIRST,
            song,
            Arc::new(controls),
            Arc::default(),
            None,
        ))
    }

    fn seek(frame: u64) -> Command {
        Command::Seek {
            song: SongId::FIRST,
            frame,
        }
    }

    fn constant(value: f32, frames: usize) -> Arc<Song> {
        song(vec![vec![vec![value; frames]]])
    }

    /// Each sample identifies its own frame, without loss in `f32`.
    fn ramp(frames: usize) -> Arc<Song> {
        song(vec![vec![(0..frames).map(|i| i as f32).collect()]])
    }

    struct Rig {
        commands: Producer<Command>,
        retired: Consumer<Retired>,
        clock: Arc<EngineClock>,
        renderer: Renderer,
    }

    impl Rig {
        fn new(song: Option<Arc<Song>>) -> Self {
            Self::with_retired_capacity(song, 8)
        }

        fn with_retired_capacity(song: Option<Arc<Song>>, capacity: usize) -> Self {
            let (commands, consumer) = RingBuffer::new(16);
            let (producer, retired) = RingBuffer::new(capacity);
            let clock = Arc::new(EngineClock::default());
            let renderer = Renderer::new(
                Queues {
                    commands: consumer,
                    retired: producer,
                },
                Arc::clone(&clock),
                song.map(deck),
                None,
                Master::new(Arc::default(), RATE),
                ToneGenerator::new(Arc::default(), RATE),
                RATE,
            );
            Self {
                commands,
                retired,
                clock,
                renderer,
            }
        }

        fn send(&mut self, command: Command) {
            assert!(self.commands.push(command).is_ok(), "queue full");
        }

        /// One stereo callback; returns the left channel.
        fn run(&mut self, frames: usize) -> Vec<f32> {
            let mut out = vec![f32::NAN; frames * 2];
            assert_no_alloc(|| {
                self.renderer.take_commands();
                self.renderer.process(&mut out, 2);
            });
            out.chunks(2).map(|frame| frame[0]).collect()
        }
    }

    fn largest_step(samples: &[f32]) -> f32 {
        samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max)
    }

    #[test]
    fn starts_at_full_volume_and_stops_at_the_end() {
        let mut rig = Rig::new(Some(ramp(1000)));
        assert_eq!(rig.run(10), [0.0; 10]);
        rig.send(Command::Play);

        let out = rig.run(1200);

        let expected: Vec<f32> = (0..1000).map(|i| i as f32).collect();
        assert_eq!(out[..1000], expected);
        assert_eq!(out[1000..], [0.0; 200]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        assert_eq!(rig.clock.device_frames(), 1210);
    }

    #[test]
    fn mixes_stems_of_different_lengths_and_centers_mono() {
        let mut rig = Rig::new(Some(song(vec![
            vec![vec![1.0; 2]],
            vec![vec![10.0; 3], vec![20.0; 3]],
        ])));
        rig.send(Command::Play);
        let mut out = [9.0; 16];

        rig.renderer.take_commands();
        rig.renderer.process(&mut out, 4);

        assert_eq!(out[..4], [11.0, 21.0, 0.0, 0.0]);
        assert_eq!(out[4..8], [11.0, 21.0, 0.0, 0.0]);
        assert_eq!(out[8..12], [10.0, 20.0, 0.0, 0.0]);
        assert_eq!(out[12..], [0.0; 4]);
    }

    #[test]
    fn a_single_output_receives_both_sides() {
        let mut rig = Rig::new(Some(song(vec![vec![vec![1.0; 2], vec![0.0; 2]]])));
        rig.send(Command::Play);
        let mut out = [0.0; 2];

        rig.renderer.take_commands();
        rig.renderer.process(&mut out, 1);

        assert_eq!(out, [0.5, 0.5]);
    }

    /// The same sequence of commands, at the same frames, with blocks of different sizes.
    #[test]
    fn the_result_does_not_depend_on_the_block_size() {
        let render = |block: usize| {
            let mut rig = Rig::new(Some(ramp(20_000)));
            let mut out = Vec::new();
            for (command, frames) in [
                (Command::Play, 5000),
                (seek(12_000), 100),
                (seek(3000), 3000),
                (Command::Pause, 700),
                (Command::Play, 50),
                (Command::Stop, 400),
                (seek(19_000), 10),
                (Command::Play, 1500),
            ] {
                rig.send(command);
                rig.renderer.take_commands();
                let mut segment = vec![0.0; frames * 2];
                for chunk in segment.chunks_mut(block * 2) {
                    rig.renderer.process(chunk, 2);
                }
                out.extend(segment);
            }
            (out, rig.clock.transport(), rig.clock.device_frames())
        };

        let reference = render(1);
        for block in [64, 441, 4096] {
            assert!(render(block) == reference, "block of {block} frames");
        }
    }

    #[test]
    fn pause_keeps_the_position_and_play_resumes_from_it() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Pause);
        let out = rig.run(1000);

        assert!(out[0] > 990.0, "the fade must start from the current sound");
        assert_eq!(out[FADE - 1..], [0.0; 1000 - FADE + 1]);
        let position = (1000 + FADE) as u64;
        assert_eq!(rig.clock.transport(), (Paused, position));

        rig.send(Command::Play);
        let out = rig.run(1000);
        assert_eq!(out[FADE], (position as usize + FADE) as f32);
        assert_eq!(rig.clock.transport(), (Playing, position + 1000));
    }

    #[test]
    fn stop_returns_to_the_start() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Stop);
        // The fade has not finished yet, but the position is already the destination.
        rig.run(10);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        rig.run(1000);

        rig.send(Command::Play);
        assert_eq!(rig.run(3), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn seek_works_in_every_state_and_the_last_one_wins() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(seek(500));
        rig.run(1);
        assert_eq!(rig.clock.transport(), (Stopped, 500));

        rig.send(Command::Play);
        rig.run(1000);
        rig.send(seek(8000));
        rig.run(10);
        rig.send(seek(4000));
        let out = rig.run(1000);
        assert_eq!(rig.clock.transport().0, Playing);
        // FADE - 10 frames of the fade-out were left.
        assert_eq!(out[999], (4000 + 999 - (FADE - 10)) as f32);

        rig.send(Command::Pause);
        rig.run(1000);
        rig.send(seek(7000));
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Paused, 7000));
    }

    #[test]
    fn seeking_past_the_end_while_playing_stops() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(seek(u64::MAX));
        rig.run(1000);

        assert_eq!(rig.clock.transport(), (Stopped, 0));
    }

    #[test]
    fn transport_commands_never_click() {
        let mut rig = Rig::new(Some(constant(1.0, 100_000)));
        rig.send(Command::Play);
        let mut out = rig.run(1000);
        for (command, frames) in [
            (seek(5000), 100),
            (Command::Pause, 50),
            (Command::Play, 30),
            (seek(9000), 2000),
            (Command::Pause, 100),
            (Command::Play, 1000),
            (Command::Pause, 1000),
            (Command::Play, 1000),
            (Command::Stop, 1000),
        ] {
            rig.send(command);
            out.extend(rig.run(frames));
        }

        let step = largest_step(&out);
        assert!(step <= 1.01 / FADE as f32, "step of {step}");
    }

    #[test]
    fn cueing_while_playing_fades_out_and_hands_back_the_old_song() {
        let old = constant(1.0, 10_000);
        let mut rig = Rig::new(Some(Arc::clone(&old)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Cue(deck(constant(0.5, 10_000))));
        let out = rig.run(1000);

        assert!(largest_step(&out) <= 1.01 / FADE as f32);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        let Ok(Retired::Deck(retired)) = rig.retired.pop() else {
            panic!("song not returned");
        };
        assert!(Arc::ptr_eq(&retired.song, &old));

        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn unloading_fades_out_and_hands_back_everything() {
        let songs: Vec<_> = (0..3).map(|_| constant(1.0, 10_000)).collect();
        let mut rig = Rig::new(Some(Arc::clone(&songs[0])));
        rig.send(queue(vec![deck(Arc::clone(&songs[1]))], false));
        rig.send(Command::Play);
        rig.run(1000);
        // One that was still waiting for the fade goes back too.
        rig.send(Command::Cue(deck(Arc::clone(&songs[2]))));
        rig.send(Command::Unload);
        // There is nothing left to play, even before the fade ends.
        rig.send(Command::Play);
        let out = rig.run(1000);

        assert!(largest_step(&out) <= 1.01 / FADE as f32);
        assert_eq!(out[999], 0.0);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        assert_eq!(rig.clock.now().song, None);
        while rig.retired.pop().is_ok() {}
        assert!(songs.iter().all(|song| Arc::strong_count(song) == 1));

        rig.send(Command::Cue(deck(constant(0.5, 10_000))));
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn a_song_cued_right_after_unloading_takes_its_place() {
        let mut rig = Rig::new(Some(constant(1.0, 10_000)));
        rig.send(Command::Play);
        rig.run(1000);
        rig.send(Command::Unload);
        rig.send(Command::Cue(deck(constant(0.5, 10_000))));
        rig.run(1000);
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn replaced_songs_are_never_dropped_by_the_renderer() {
        let songs: Vec<_> = (0..4).map(|_| constant(1.0, 10_000)).collect();
        let mut rig = Rig::with_retired_capacity(Some(Arc::clone(&songs[0])), 2);
        rig.send(Command::Play);
        rig.run(1000);
        for song in &songs[1..] {
            rig.send(Command::Cue(deck(Arc::clone(song))));
        }
        rig.run(10);
        rig.run(1000);

        // Queue full: the last change waits, and no song is lost.
        assert!(songs.iter().all(|song| Arc::strong_count(song) == 2));

        while rig.retired.pop().is_ok() {}
        rig.run(1000);
        while rig.retired.pop().is_ok() {}
        let owners: Vec<_> = songs.iter().map(Arc::strong_count).collect();
        assert_eq!(owners, [1, 1, 1, 2]);
    }

    #[test]
    fn mixer_changes_do_not_depend_on_the_block_size() {
        let render = |block: usize| {
            let song = song(vec![vec![vec![0.7; 9000]], vec![vec![0.2; 9000]]]);
            let controls = Arc::new(MixControls::new(&[DEFAULT; 2]));
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(Box::new(Deck::new(
                SongId::FIRST,
                song,
                Arc::clone(&controls),
                Arc::default(),
                None,
            ))));
            rig.send(Command::Play);
            let mut out = Vec::new();
            for (track, settings, frames) in [
                (0, DEFAULT, 300),
                (
                    0,
                    TrackSettings {
                        gain: 0.3,
                        ..DEFAULT
                    },
                    200,
                ),
                (
                    1,
                    TrackSettings {
                        solo: true,
                        ..DEFAULT
                    },
                    900,
                ),
                (
                    1,
                    TrackSettings {
                        output: OutputRoute::Mono(1),
                        ..DEFAULT
                    },
                    1500,
                ),
            ] {
                controls.set(track, settings);
                rig.renderer.take_commands();
                let mut segment = vec![0.0; frames * 2];
                for chunk in segment.chunks_mut(block * 2) {
                    rig.renderer.process(chunk, 2);
                }
                out.extend(segment);
            }
            out
        };

        let reference = render(1);
        for block in [64, 441, 4096] {
            assert!(render(block) == reference, "block of {block} frames");
        }
    }

    #[test]
    fn a_mute_made_in_silence_leaks_nothing_on_play() {
        let song = constant(1.0, 10_000);
        let controls = Arc::new(MixControls::new(&[DEFAULT]));
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(Box::new(Deck::new(
            SongId::FIRST,
            song,
            Arc::clone(&controls),
            Arc::default(),
            None,
        ))));
        rig.run(10);
        controls.set(
            0,
            TrackSettings {
                muted: true,
                ..DEFAULT
            },
        );
        rig.send(Command::Play);
        assert_eq!(rig.run(1000), [0.0; 1000]);

        rig.send(Command::Pause);
        rig.run(1000);
        controls.set(0, DEFAULT);
        rig.send(Command::Play);
        // Only the transport fade is left.
        assert_eq!(rig.run(FADE)[FADE - 1], 1.0);
    }

    #[test]
    fn play_without_a_song_does_nothing() {
        let mut rig = Rig::new(None);
        rig.send(Command::Play);

        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        assert_eq!(rig.clock.device_frames(), 100);
    }

    fn deck_with(song: Arc<Song>, actions: &[Action], at_end: AtEnd) -> Box<Deck> {
        let controls = MixControls::new(&vec![DEFAULT; song.stems.len()]);
        let timeline = Timeline::new(actions, at_end, song.frames() as u64, RATE);
        Box::new(Deck::new(
            SongId::FIRST,
            song,
            Arc::new(controls),
            Arc::new(timeline.expect("timeline")),
            None,
        ))
    }

    /// Plays from `start` up to `end`.
    fn trimmed(song: Arc<Song>, actions: &[Action], at_end: AtEnd, kept: Kept) -> Box<Deck> {
        let controls = MixControls::new(&vec![DEFAULT; song.stems.len()]);
        let frames = song.frames() as u64;
        let timeline = Timeline::trimmed(actions, at_end, frames, kept, RATE);
        Box::new(Deck::new(
            SongId::FIRST,
            song,
            Arc::new(controls),
            Arc::new(timeline.expect("timeline")),
            None,
        ))
    }

    /// Of the cuts.
    const EDGE: usize = 96;

    #[test]
    fn a_song_plays_only_what_was_kept_and_fades_at_the_cuts() {
        let kept = Kept {
            start: 1000,
            end: 4000,
        };
        let deck = || trimmed(ramp(6000), &[], AtEnd::Stop, kept);
        for block in [64, 977, 8192] {
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(deck()));
            rig.run(10);
            assert_eq!(rig.clock.transport(), (Stopped, 1000));
            rig.send(Command::Play);
            let played = play_in_blocks(&mut rig, block, 3500, vec![]);
            let inside = EDGE..3000 - EDGE;
            assert_eq!(
                played[inside.clone()],
                frames(1000 + inside.start..1000 + inside.end)
            );
            assert!(played[0] > 0.0 && played[0] < 20.0);
            assert!(played[2999] > 0.0 && played[2999] < 50.0);
            assert!(played[3000..].iter().all(|sample| *sample == 0.0));
            // Ready to play again, from the cut.
            assert_eq!(rig.clock.transport(), (Stopped, 1000));
        }

        // Nothing leaves it: neither Stop nor the position bar.
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck()));
        rig.run(10);
        for (sent, landed) in [(0, 1000), (2500, 2500), (5999, 4000)] {
            rig.send(seek(sent));
            rig.run(10);
            assert_eq!(rig.clock.transport(), (Stopped, landed));
        }
        rig.send(Command::Stop);
        rig.run(10);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));
    }

    #[test]
    fn trimmed_songs_join_and_overlap_at_their_cuts() {
        let kept = Kept {
            start: 1000,
            end: 4000,
        };
        for (at_end, before) in [(AtEnd::Continue, 3000), (AtEnd::Overlap(500), 2500)] {
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(trimmed(ramp(6000), &[], at_end, kept)));
            rig.send(queue([trimmed(ramp(6000), &[], AtEnd::Stop, kept)], false));
            rig.send(Command::Play);
            rig.run(before);
            rig.run(1);
            assert_eq!(rig.clock.transport(), (Playing, 1001));
        }
    }

    #[test]
    fn a_jump_back_to_the_cut_never_sounds_what_is_before_it() {
        let kept = Kept {
            start: 1000,
            end: 12_000,
        };
        // Loud only before the cut.
        let samples = (0..12_000).map(|i| if i < 1000 { 1.0 } else { 0.0 });
        let song = song(vec![vec![samples.collect()]]);
        let actions = [repeat(1000, 7000, Some(2))];
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(trimmed(song, &actions, AtEnd::Stop, kept)));
        rig.send(Command::Play);
        assert_eq!(rig.run(16_000), [0.0; 16_000]);
    }

    fn queue(decks: impl IntoIterator<Item = Box<Deck>>, more_pending: bool) -> Command {
        Command::Queue(Box::new(Upcoming::new(
            0,
            SongId::FIRST,
            decks.into_iter().map(|deck| *deck).collect(),
            more_pending,
        )))
    }

    fn repeat(start: u64, end: u64, passes: Option<u32>) -> Action {
        Action::Repeat(Repeat { start, end, passes })
    }

    /// Samples of `ramp` in this range.
    fn frames(range: std::ops::Range<usize>) -> Vec<f32> {
        range.map(|i| i as f32).collect()
    }

    /// Plays `total` frames in callbacks of `block`, sending each command before the given frame.
    fn play_in_blocks(
        rig: &mut Rig,
        block: usize,
        total: usize,
        commands: Vec<(usize, Command)>,
    ) -> Vec<f32> {
        let mut out = Vec::new();
        let mut commands = commands.into_iter().peekable();
        while out.len() < total {
            while let Some((_, command)) = commands.next_if(|(at, _)| *at == out.len()) {
                rig.send(command);
            }
            let next = commands.peek().map_or(total, |(at, _)| *at);
            out.extend(rig.run(block.min(next - out.len())));
        }
        out
    }

    /// The last one is longer than any song in the tests.
    const BLOCKS: [usize; 5] = [1, 64, 441, 4096, 50_000];

    #[test]
    fn songs_are_joined_on_the_exact_frame_even_if_shorter_than_a_block() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let next = |frames| deck_with(ramp(frames), &[], AtEnd::Continue);
            let out = play_in_blocks(
                &mut rig,
                block,
                6000,
                vec![
                    (0, Command::Cue(next(1000))),
                    (
                        0,
                        queue(vec![next(10), next(1), next(700), deck(ramp(2000))], false),
                    ),
                    (0, Command::Play),
                ],
            );

            let expected = [1000, 10, 1, 700, 2000].map(|end| frames(0..end)).concat();
            assert!(out[..3711] == expected, "block of {block} frames");
            assert!(out[3711..].iter().all(|&sample| sample == 0.0));
            // There is no other: the last one goes back to the beginning.
            assert_eq!(rig.clock.transport(), (Stopped, 0));
            rig.send(Command::Play);
            assert_eq!(rig.run(3), [0.0, 1.0, 2.0]);
            assert_eq!(rig.clock.device_frames(), 6003);
        }
    }

    #[test]
    fn stopping_at_the_end_prepares_the_next_song() {
        let mut rig = Rig::new(Some(ramp(1000)));
        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        rig.send(Command::Play);
        assert_eq!(rig.run(1500)[1000..], [0.0; 500]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));

        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn the_wait_between_songs_is_exact() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let out = play_in_blocks(
                &mut rig,
                block,
                4000,
                vec![
                    (
                        0,
                        Command::Cue(deck_with(ramp(1000), &[], AtEnd::ContinueAfter(777))),
                    ),
                    (0, queue(vec![deck(constant(0.5, 9000))], false)),
                    (0, Command::Play),
                ],
            );
            assert_eq!(out[999], 999.0);
            assert_eq!(out[1000..1777], [0.0; 777], "block of {block} frames");
            assert_eq!(out[1777..], [0.5; 4000 - 1777]);
        }
    }

    #[test]
    fn the_operator_can_change_the_wait() {
        let waiting = || {
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(deck_with(
                ramp(1000),
                &[],
                AtEnd::ContinueAfter(5000),
            )));
            rig.send(queue(vec![deck(constant(0.5, 9000))], false));
            rig.send(Command::Play);
            rig.run(1100);
            assert_eq!(rig.clock.transport(), (Waiting, 1000));
            rig
        };

        let mut rig = waiting();
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);

        let mut rig = waiting();
        rig.send(Command::Pause);
        assert_eq!(rig.run(9000), [0.0; 9000]);
        assert_eq!(rig.clock.transport(), (Paused, 1000));
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);

        let mut rig = waiting();
        rig.send(Command::Stop);
        rig.run(9000);
        assert_eq!(rig.clock.transport(), (Stopped, 0));

        let mut rig = waiting();
        rig.send(seek(500));
        assert_eq!(rig.run(400)[399], 899.0);
        assert_eq!(rig.clock.transport(), (Playing, 900));
    }

    #[test]
    fn a_song_that_is_not_ready_stops_in_silence_and_never_starts_alone() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(ramp(1000), &[], AtEnd::Continue)));
        rig.send(queue(Vec::new(), true));
        rig.send(Command::Play);
        assert_eq!(rig.run(1500)[1000..], [0.0; 500]);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));
        rig.send(Command::Play);
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));

        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        assert_eq!(rig.run(100), [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
        rig.send(Command::Play);
        assert_eq!(rig.run(2), [0.5, 0.5]);
    }

    #[test]
    fn replacing_the_queue_does_not_touch_the_current_song() {
        let mut rig = Rig::new(None);
        let removed = constant(1.0, 100);
        rig.send(Command::Cue(deck_with(ramp(2000), &[], AtEnd::Continue)));
        rig.send(queue(vec![deck(Arc::clone(&removed))], false));
        rig.send(Command::Play);
        let mut out = rig.run(1000);
        rig.send(queue(vec![deck(constant(0.5, 1000))], false));
        out.extend(rig.run(1500));

        assert_eq!(out[..2000], frames(0..2000));
        assert_eq!(out[2000..], [0.5; 500]);
        assert_eq!(Arc::strong_count(&removed), 2);
        while rig.retired.pop().is_ok() {}
        assert_eq!(Arc::strong_count(&removed), 1);
    }

    #[test]
    fn cueing_another_song_empties_the_queue() {
        let mut rig = Rig::new(Some(ramp(1000)));
        rig.send(queue(vec![deck(ramp(1000))], true));
        rig.send(Command::Cue(deck_with(
            constant(0.5, 100),
            &[],
            AtEnd::Continue,
        )));
        rig.send(Command::Play);
        assert_eq!(rig.run(300)[100..], [0.0; 200]);
        assert_eq!(rig.clock.transport(), (Stopped, 0));
    }

    #[test]
    fn a_stop_action_is_silent_from_its_frame_and_play_continues_from_it() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let song = deck_with(
                constant(1.0, 20_000),
                &[Action::Stop { at: 5000 }],
                AtEnd::Stop,
            );
            let out = play_in_blocks(
                &mut rig,
                block,
                9000,
                vec![
                    (0, Command::Cue(song)),
                    (0, Command::Play),
                    (8000, Command::Play),
                ],
            );
            assert_eq!(out[5000 - FADE - 1], 1.0);
            assert!(out[4998] > 0.0);
            assert_eq!(out[4999..8000], [0.0; 3001], "block of {block} frames");
            assert!(largest_step(&out) <= 1.01 / FADE as f32);
            assert_eq!(rig.clock.transport(), (Playing, 6000));
        }
    }

    #[test]
    fn a_stop_action_reached_while_pausing_does_not_click() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(
            constant(1.0, 20_000),
            &[Action::Stop { at: 5000 }],
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        let mut out = rig.run(4900);
        rig.send(Command::Pause);
        out.extend(rig.run(1000));

        assert!(largest_step(&out) <= 2.01 / FADE as f32);
        assert_eq!(out[4999..], [0.0; 901]);
        assert_eq!(rig.clock.transport(), (Paused, 5000));
    }

    #[test]
    fn a_section_repeats_the_exact_number_of_times() {
        // The section goes up to the end of the song, which only ends after the last pass.
        for (start, end) in [(1000, 7000), (0, 6000), (4000, 10_000)] {
            for block in BLOCKS {
                let mut rig = Rig::new(None);
                let actions = [repeat(start as u64, end as u64, Some(3))];
                let song = deck_with(ramp(10_000), &actions, AtEnd::Stop);
                let out = play_in_blocks(
                    &mut rig,
                    block,
                    24_000,
                    vec![(0, Command::Cue(song)), (0, Command::Play)],
                );

                let first = end - FADE;
                assert_eq!(out[..first], frames(0..first));
                assert_eq!(out[end..end + 6000 - FADE], frames(start..end - FADE));
                let rest = 10_000 - start;
                assert_eq!(
                    out[end + 6000..end + 6000 + rest],
                    frames(start..10_000),
                    "block of {block} frames"
                );
                assert_eq!(rig.clock.transport(), (Stopped, 0));
            }
        }
    }

    #[test]
    fn repeating_does_not_click() {
        // A period does not fit in the section a whole number of times.
        let wave = (0..20_000).map(|i| (i as f32 * 0.01).sin()).collect();
        let mut rig = Rig::new(None);
        let actions = [repeat(3000, 8123, Some(2))];
        rig.send(Command::Cue(deck_with(
            song(vec![vec![wave]]),
            &actions,
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        let step = largest_step(&rig.run(20_000));
        assert!(step <= 0.01 + 2.0 / FADE as f32, "step of {step}");

        // Same content on both sides: no volume change at all.
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(deck_with(
            constant(1.0, 20_000),
            &actions,
            AtEnd::Stop,
        )));
        rig.send(Command::Play);
        assert!(largest_step(&rig.run(20_000)) < 1e-6);
    }

    #[test]
    fn an_open_repeat_ends_at_the_end_of_the_pass_in_which_it_is_released() {
        for (release_at, passes) in [
            (500, None),
            (2000, Some(1)),
            (13_000, Some(3)),
            // The crossfade back has already started: plays once more.
            (6900, Some(2)),
        ] {
            let render = |block| {
                let mut rig = Rig::new(None);
                let actions = [repeat(1000, 7000, None)];
                let song = deck_with(ramp(10_000), &actions, AtEnd::Stop);
                let commands = vec![
                    (0, Command::Cue(song)),
                    (0, Command::Play),
                    (release_at, Command::ReleaseRepeat),
                ];
                play_in_blocks(&mut rig, block, 40_000, commands)
            };
            let out = render(64);
            let last = out.iter().position(|&sample| sample == 9999.0);
            let expected = passes.map(|passes: usize| 9999 + (passes - 1) * 6000);
            assert_eq!(last, expected, "released at {release_at}");
            for block in BLOCKS {
                assert!(render(block) == out, "block of {block} frames");
            }
        }
    }

    #[test]
    fn seeking_restarts_the_count_and_pausing_keeps_it() {
        let play = |command: Command| {
            let mut rig = Rig::new(None);
            let actions = [repeat(1000, 7000, Some(2))];
            rig.send(Command::Cue(deck_with(ramp(10_000), &actions, AtEnd::Stop)));
            rig.send(Command::Play);
            // On the second and last pass.
            rig.run(8000);
            rig.send(command);
            rig.run(1000);
            rig.send(Command::Play);
            rig.run(6000);
            rig.clock.transport().1
        };
        assert_eq!(play(Command::Pause), 8240);
        assert!(play(seek(3000)) < 7000);
    }

    #[test]
    fn a_stop_inside_a_repeat_happens_in_every_pass() {
        let mut rig = Rig::new(None);
        let actions = [repeat(1000, 7000, Some(2)), Action::Stop { at: 4000 }];
        rig.send(Command::Cue(deck_with(ramp(10_000), &actions, AtEnd::Stop)));
        for expected in [(Paused, 4000), (Paused, 4000), (Stopped, 0)] {
            rig.send(Command::Play);
            rig.run(12_000);
            assert_eq!(rig.clock.transport(), expected);
        }
    }

    #[test]
    fn transport_commands_do_not_click_inside_a_repeat() {
        for at in (6700..7010).step_by(7) {
            for command in [Command::Pause, Command::Stop, seek(2000)] {
                let mut rig = Rig::new(None);
                let actions = [repeat(1000, 7000, None)];
                let song = deck_with(constant(1.0, 10_000), &actions, AtEnd::Stop);
                let out = play_in_blocks(
                    &mut rig,
                    64,
                    9000,
                    vec![(0, Command::Cue(song)), (0, Command::Play), (at, command)],
                );
                let step = largest_step(&out);
                assert!(step <= 1.01 / FADE as f32, "step of {step} at {at}");
            }
        }
    }

    fn hold(start: u64, end: u64) -> Command {
        let song = SongId::FIRST;
        let hold = section(start, end, None);
        Command::Hold { song, hold }
    }

    fn section(start: u64, end: u64, silence: Option<Silence>) -> Hold {
        Hold {
            start,
            end,
            silence,
        }
    }

    fn schedule(at: u64, to: u64) -> Command {
        let song = SongId::FIRST;
        let hold = None;
        let jump = Jump { at, to, hold };
        Command::ScheduleJump { song, jump }
    }

    /// Position after `total` frames, the same with any block size, without volume jumps.
    fn position_after(
        actions: &[Action],
        total: usize,
        commands: impl Fn() -> Vec<(usize, Command)>,
    ) -> u64 {
        let render = |block, song| {
            let mut rig = Rig::new(None);
            let mut all = vec![
                (0, Command::Cue(deck_with(song, actions, AtEnd::Stop))),
                (0, Command::Play),
            ];
            all.extend(commands());
            let out = play_in_blocks(&mut rig, block, total, all);
            (out, rig.clock.transport().1)
        };
        let reference = render(1, ramp(20_000));
        for block in BLOCKS {
            assert!(render(block, ramp(20_000)) == reference, "block of {block}");
        }
        // Starts in silence: an attack on the first frame would not be a click caused by the
        // engine.
        let level = |i: usize| (i as f32 / FADE as f32).min(1.0);
        let level = song(vec![vec![(0..20_000).map(level).collect()]]);
        let step = largest_step(&render(64, level).0);
        assert!(step <= 2.01 / FADE as f32, "step of {step}");
        reference.1
    }

    #[test]
    fn a_scheduled_jump_happens_on_the_exact_frame_in_both_directions() {
        for to in [0, 100, 2000, 15_000] {
            let end = position_after(&[], 6500, || vec![(1000, schedule(6000, to))]);
            assert_eq!(end, to + 500);
        }
        // Only once, and the last order wins.
        let once = position_after(&[], 12_000, || {
            vec![(100, schedule(5000, 9000)), (200, schedule(6000, 1000))]
        });
        assert_eq!(once, 7000);
        let cancelled = position_after(&[], 7000, || {
            vec![(100, schedule(5000, 9000)), (200, Command::CancelJump)]
        });
        assert_eq!(cancelled, 7000);
        // Late: it is discarded, without jumping at the wrong time.
        let late = position_after(&[], 7000, || vec![(6000, schedule(5000, 9000))]);
        assert_eq!(late, 7000);
    }

    #[test]
    fn holding_repeats_a_section_until_released() {
        let held = || vec![(3000, hold(2000, 8000))];
        assert_eq!(position_after(&[], 8500, held), 2500);
        assert_eq!(position_after(&[], 8000 + 6000 * 3 + 500, held), 2500);

        let released = || vec![(3000, hold(2000, 8000)), (9000, Command::ReleaseRepeat)];
        assert_eq!(position_after(&[], 14_500, released), 8500);
        let left = || vec![(3000, hold(2000, 8000)), (9000, schedule(5000, 12_000))];
        assert_eq!(position_after(&[], 8000 + 3000 + 500, left), 12_500);
    }

    #[test]
    fn a_jump_can_land_in_a_section_that_is_then_held() {
        let jump = |at, to| Command::ScheduleJump {
            song: SongId::FIRST,
            jump: Jump {
                at,
                to,
                hold: Some(section(2000, 8000, None)),
            },
        };
        // 5000 frames to the jump, 5000 to the end of the section and then full passes.
        let held = position_after(&[], 10_000 + 6000 * 2 + 500, || {
            vec![(100, jump(5000, 3000))]
        });
        assert_eq!(held, 2500);
        // It takes the place of a section already on hold.
        let replaced = position_after(&[], 5000 + 5000 + 500, || {
            vec![(100, hold(0, 6000)), (200, jump(5000, 3000))]
        });
        assert_eq!(replaced, 2500);
        // Released before it lands, even during the crossfade: it jumps and moves on.
        for at in [1000, 4900] {
            let released = position_after(&[], 5000 + 5000 + 500, || {
                vec![(100, jump(5000, 3000)), (at, Command::ReleaseRepeat)]
            });
            assert_eq!(released, 8500, "released at {at}");
        }
    }

    #[test]
    fn a_jump_behind_the_position_waits_for_the_next_pass_of_a_loop() {
        // The section ends at 8000; the jump is 1000 frames into the next pass.
        let looping = position_after(&[], 8000 + 1000 + 500, || {
            vec![(100, hold(2000, 8000)), (7000, schedule(3000, 12_000))]
        });
        assert_eq!(looping, 12_500);
        // Without a next pass, it is discarded.
        let released = position_after(&[], 9000, || {
            vec![
                (100, hold(2000, 8000)),
                (7000, schedule(3000, 12_000)),
                (7100, Command::ReleaseRepeat),
            ]
        });
        assert_eq!(released, 9000);
    }

    #[test]
    fn the_moment_of_a_correction_is_exact_and_ignores_the_timeline() {
        for block in BLOCKS {
            let mut rig = Rig::new(None);
            let actions = [repeat(1000, 6000, Some(2))];
            let deck = deck_with(ramp(20_000), &actions, AtEnd::Stop);
            let start = vec![(0, Command::Cue(deck)), (0, Command::Play)];
            play_in_blocks(&mut rig, block, 8000, start);
            assert_eq!(rig.clock.corrected(), None, "block of {block}");

            // The repeat took 5000 frames: 6500 of the song is 11,500 of the clock.
            play_in_blocks(&mut rig, block, 4000, vec![(0, schedule(6500, 9000))]);
            assert_eq!(rig.clock.corrected(), Some(11_500), "block of {block}");

            // 12,000 of the clock is 9500 of the song.
            play_in_blocks(&mut rig, block, 1000, vec![(0, hold(9000, 10_000))]);
            assert_eq!(rig.clock.corrected(), Some(12_500), "block of {block}");
        }
    }

    #[test]
    fn the_operator_wins_over_a_repeat_of_the_timeline() {
        let actions = [repeat(1000, 7000, None)];
        // The bar ends together with the section, slightly before it or slightly after it.
        for at in [6990, 7000, 7010] {
            let end = position_after(&actions, at as usize + 500, || {
                vec![(100, schedule(at, 12_000))]
            });
            assert_eq!(end, 12_500, "jump at {at}");
        }
        for end in [6990, 7000, 7010] {
            let position = position_after(&actions, end as usize + 500, || {
                vec![(3000, hold(2000, end))]
            });
            assert_eq!(position, 2500, "section up to {end}");
        }
    }

    #[test]
    fn holding_inside_a_repeat_keeps_its_count() {
        let actions = [repeat(1000, 11_000, Some(2))];
        // Second pass: holds once, releases and leaves the section without a third.
        let end = position_after(&actions, 10_000 + 1000 + 10_000 + 5000 + 500, || {
            vec![(12_000, hold(2000, 7000)), (18_000, Command::ReleaseRepeat)]
        });
        assert_eq!(end, 11_500);
    }

    #[test]
    fn a_jump_before_a_stop_avoids_it() {
        let actions = [Action::Stop { at: 6000 }];
        for at in [5900, 6000] {
            let end = position_after(&actions, at as usize + 500, || {
                vec![(100, schedule(at, 9000))]
            });
            assert_eq!(end, 9500, "jump at {at}");
        }
        let stopped = position_after(&actions, 7000, || vec![(100, schedule(6100, 9000))]);
        assert_eq!(stopped, 6000);
    }

    #[test]
    fn seeking_cancels_what_the_operator_had_scheduled() {
        let end = position_after(&[], 12_240, || {
            vec![
                (100, schedule(9000, 100)),
                (100, hold(2000, 8000)),
                (1000, seek(3000)),
            ]
        });
        assert_eq!(end, 14_000);
    }

    #[test]
    fn commands_for_another_song_are_ignored() {
        let mut rig = Rig::new(Some(ramp(10_000)));
        rig.send(Command::Play);
        let song = SongId::FIRST.next();
        rig.send(Command::Seek { song, frame: 5000 });
        rig.send(Command::Hold {
            song,
            hold: section(0, 5000, None),
        });
        rig.send(Command::ScheduleJump {
            song,
            jump: Jump {
                at: 500,
                to: 0,
                hold: None,
            },
        });
        let outdated = Upcoming::new(7, song, Vec::new(), true);
        rig.send(Command::Queue(Box::new(outdated)));

        assert_eq!(rig.run(6000)[5999], 5999.0);
        assert_eq!(rig.clock.activity(), Activity::default());
        let Ok(Retired::Upcoming(returned)) = rig.retired.pop() else {
            panic!("list not returned");
        };
        assert_eq!(returned.serial, 7);
    }

    #[test]
    fn reports_what_is_about_to_happen() {
        let mut rig = Rig::new(Some(ramp(20_000)));
        rig.send(Command::Play);
        rig.send(hold(1000, 7000));
        rig.send(schedule(15_000, 0));
        rig.run(2000);
        let expected = Activity {
            wait: 0,
            repeating: true,
            jump_scheduled: true,
            silenced: false,
        };
        assert_eq!(rig.clock.activity(), expected);
        rig.send(Command::ReleaseRepeat);
        rig.send(Command::CancelJump);
        rig.run(10);
        assert_eq!(rig.clock.activity(), Activity::default());
    }

    #[test]
    fn an_order_given_right_after_a_seek_is_not_lost() {
        for playing in [false, true] {
            let mut rig = Rig::new(Some(ramp(100_000)));
            if playing {
                rig.send(Command::Play);
            }
            rig.run(100);
            rig.send(seek(10_000));
            let song = SongId::FIRST;
            rig.send(Command::Hold {
                song,
                hold: section(10_000, 20_000, None),
            });
            rig.send(Command::Play);
            rig.run(FADE + 15_000);
            let (_, position) = rig.clock.transport();
            assert!((10_000..20_000).contains(&position), "{position}");
            assert!(rig.clock.activity().repeating);
            // Another jump discards the order.
            rig.send(seek(0));
            rig.run(FADE + 25_000);
            assert!(rig.clock.transport().1 > 20_000);
        }
    }

    #[test]
    fn a_hold_ahead_does_not_trap_the_timeline_repeat() {
        let mut rig = Rig::new(None);
        let actions = [repeat(0, 20_000, None)];
        rig.send(Command::Cue(deck_with(
            constant(0.5, 100_000),
            &actions,
            AtEnd::Stop,
        )));
        rig.send(Command::Hold {
            song: SongId::FIRST,
            hold: section(30_000, 40_000, None),
        });
        rig.send(Command::Play);
        rig.run(50_000);
        rig.send(Command::ReleaseRepeat);
        rig.run(25_000);
        // It left the first section and is held in the second, which has not been released yet.
        assert_eq!(rig.clock.transport().1, 35_000);
        rig.run(20_000);
        assert_eq!(rig.clock.transport().1, 35_000);
        rig.send(Command::ReleaseRepeat);
        rig.run(10_000);
        assert_eq!(rig.clock.transport().1, 45_000);
    }

    /// A silent song, with only the click.
    fn clicking(frames: usize, actions: &[Action], at_end: AtEnd) -> Box<Deck> {
        let timeline = Timeline::new(actions, at_end, frames as u64, RATE);
        let click = test_click(frames as u64, 100, OutputRoute::Pair(0));
        Box::new(Deck::new(
            SongId::FIRST,
            song(vec![vec![vec![0.0; frames]]]),
            Arc::new(MixControls::new(&[DEFAULT])),
            Arc::new(timeline.expect("timeline")),
            Some(Arc::new(click)),
        ))
    }

    /// Where each click starts and whether it is strong.
    fn onsets(out: &[f32]) -> Vec<(usize, bool)> {
        let previous = std::iter::once(&0.0).chain(out);
        let starts = out.iter().zip(previous).enumerate();
        starts
            .filter(|(_, (sample, previous))| **previous == 0.0 && **sample != 0.0)
            .map(|(at, (sample, _))| (at, *sample == 1.0))
            .collect()
    }

    #[test]
    fn the_click_stays_on_the_beat_through_repeats_jumps_and_the_next_song() {
        let play = |block| {
            let mut rig = Rig::new(None);
            // The first bar plays twice and the song joins the next one after 2 bars.
            let first = clicking(96_000, &[repeat(0, 48_000, Some(2))], AtEnd::Continue);
            rig.send(Command::Cue(first));
            rig.run(1);
            let next = clicking(96_000, &[], AtEnd::Stop);
            rig.send(queue([next], false));
            rig.send(Command::Play);
            let song = SongId::FIRST;
            // In the second song, jumps from the end of the first bar back to its start.
            let jump = Command::ScheduleJump {
                song,
                jump: Jump {
                    at: 48_000,
                    to: 0,
                    hold: None,
                },
            };
            play_in_blocks(&mut rig, block, 240_000, vec![(150_000, jump)])
        };
        let reference = play(441);
        let expected: Vec<_> = (0..20).map(|beat| (beat * 12_000, beat % 4 == 0)).collect();
        assert_eq!(onsets(&reference), expected);
        for block in [64, 4096] {
            assert!(play(block) == reference, "block of {block} frames");
        }
    }

    #[test]
    fn the_click_follows_a_seek_and_stops_with_the_transport() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(clicking(96_000, &[], AtEnd::Stop)));
        rig.send(seek(47_000));
        rig.run(10);
        rig.send(Command::Play);
        assert_eq!(onsets(&rig.run(14_000)), [(1000, true), (13_000, false)]);
        rig.send(Command::Pause);
        rig.run(FADE);
        assert_eq!(rig.run(20_000), [0.0; 20_000]);
    }

    /// `ramp(1000)`, with the next song from frame 700 on.
    fn overlapping(next: impl IntoIterator<Item = Box<Deck>>, more_pending: bool) -> Rig {
        let mut rig = Rig::new(None);
        let first = deck_with(ramp(1000), &[], AtEnd::Overlap(300));
        rig.send(Command::Cue(first));
        rig.send(queue(next, more_pending));
        rig.send(Command::Play);
        rig
    }

    fn sum(first: &[f32], second: &[f32]) -> Vec<f32> {
        first.iter().zip(second).map(|(a, b)| a + b).collect()
    }

    #[test]
    fn an_overlap_starts_the_next_song_on_the_exact_frame_and_both_sound() {
        for block in BLOCKS {
            let mut rig = overlapping(vec![deck(ramp(5000))], false);
            let out = play_in_blocks(&mut rig, block, 3000, Vec::new());
            assert!(out[..700] == frames(0..700), "block of {block} frames");
            let both = sum(&frames(700..1000), &frames(0..300));
            assert!(out[700..1000] == both, "block of {block} frames");
            assert!(out[1000..] == frames(300..2300), "block of {block} frames");
            assert_eq!(rig.clock.transport(), (Playing, 2300));
            assert_eq!(rig.clock.ending(), None);
        }
    }

    #[test]
    fn during_an_overlap_the_next_song_is_the_current_one() {
        let next = constant(0.5, 5000);
        let mut rig = overlapping(vec![deck(next)], false);
        rig.run(800);
        assert_eq!(rig.clock.transport(), (Playing, 100));
        assert_eq!(rig.clock.ending(), Some((SongId::FIRST, 200)));
        // The previous one is not affected by a jump in this one.
        rig.send(seek(2000));
        rig.run(150);
        assert_eq!(rig.clock.ending(), Some((SongId::FIRST, 50)));
        rig.run(FADE);
        assert_eq!(rig.clock.ending(), None);
        assert_eq!(rig.clock.transport(), (Playing, 2000 + 150));
    }

    #[test]
    fn pausing_an_overlap_pauses_both_and_keeps_them_together() {
        let play = |block| {
            let mut rig = Rig::new(None);
            let first = deck_with(constant(0.5, 20_000), &[], AtEnd::Overlap(10_000));
            rig.send(Command::Cue(first));
            rig.send(queue(vec![deck(constant(0.25, 50_000))], false));
            rig.send(Command::Play);
            let commands = vec![(12_000, Command::Pause), (15_000, Command::Play)];
            let out = play_in_blocks(&mut rig, block, 30_000, commands);
            assert_eq!(rig.clock.transport().1, 20_000 - 3000 + FADE as u64);
            out
        };
        let out = play(441);
        assert_eq!(out[10_000..12_000], [0.75; 2000]);
        assert_eq!(out[12_000 + FADE..15_000], [0.0; 3000 - FADE]);
        assert!(largest_step(&out[10_000..20_000]) <= 1.01 / FADE as f32);
        // The 3000 frames of the pause, less the ones heard while fading out.
        let end = 20_000 + 3000 - FADE;
        assert_eq!(out[15_000 + FADE..end], vec![0.75; end - 15_000 - FADE]);
        assert_eq!(out[end..], vec![0.25; 30_000 - end]);
        for block in BLOCKS {
            assert!(play(block) == out, "block of {block} frames");
        }
    }

    #[test]
    fn stopping_cueing_or_unloading_an_overlap_silences_both_and_hands_back_the_first() {
        for command in ["stop", "cue", "unload"] {
            let (first, next) = (constant(0.5, 20_000), constant(0.25, 50_000));
            let mut rig = Rig::new(None);
            let deck_of_first = deck_with(Arc::clone(&first), &[], AtEnd::Overlap(10_000));
            rig.send(Command::Cue(deck_of_first));
            rig.send(queue(vec![deck(next)], false));
            rig.send(Command::Play);
            rig.run(12_000);
            rig.send(match command {
                "stop" => Command::Stop,
                "cue" => Command::Cue(deck(constant(0.25, 50_000))),
                _ => Command::Unload,
            });
            let out = rig.run(1000);
            assert!(largest_step(&out) <= 1.01 / FADE as f32, "{command}");
            assert_eq!(out[FADE..], [0.0; 1000 - FADE], "{command}");
            assert_eq!(rig.clock.transport(), (Stopped, 0));
            assert_eq!(rig.clock.ending(), None);
            rig.send(Command::Play);
            let expected = if command == "unload" { 0.0 } else { 0.25 };
            assert_eq!(rig.run(10), [expected; 10], "{command}");
            while rig.retired.pop().is_ok() {}
            assert_eq!(Arc::strong_count(&first), 1, "{command}");
        }
    }

    #[test]
    fn play_right_after_stop_does_not_bring_back_the_previous_song() {
        let mut rig = overlapping(vec![deck(constant(0.5, 5000))], false);
        rig.run(800);
        rig.send(Command::Stop);
        rig.send(Command::Play);
        rig.run(FADE);
        assert_eq!(rig.run(10), [0.5; 10]);
    }

    /// What was ending stays with the callback until there is room to return it.
    #[test]
    fn a_song_that_ended_waits_for_room_to_be_returned() {
        let first = constant(0.5, 1000);
        let mut rig = Rig::with_retired_capacity(None, 2);
        let deck_of_first = deck_with(Arc::clone(&first), &[], AtEnd::Overlap(300));
        rig.send(Command::Cue(deck_of_first));
        rig.send(queue(vec![deck(constant(0.25, 5000))], false));
        rig.send(Command::Play);
        rig.run(800);
        for _ in 0..2 {
            rig.send(queue(Vec::new(), false));
            rig.run(1);
        }
        rig.run(1000);
        rig.run(1);
        assert_eq!(Arc::strong_count(&first), 2);
        while rig.retired.pop().is_ok() {}
        assert_eq!(rig.run(1), [0.25]);
        while rig.retired.pop().is_ok() {}
        assert_eq!(Arc::strong_count(&first), 1);
    }

    #[test]
    fn a_song_that_is_not_ready_at_the_point_of_the_overlap_waits_for_the_end() {
        let mut rig = overlapping(Vec::new(), true);
        assert_eq!(rig.run(800), frames(0..800));
        rig.send(queue(vec![deck(constant(0.5, 5000))], false));
        let out = rig.run(300);
        assert_eq!(out[..200], frames(800..1000));
        assert_eq!(out[200..], [0.5; 100]);
        assert_eq!(rig.clock.transport(), (Playing, 100));

        let mut rig = overlapping(Vec::new(), true);
        assert_eq!(rig.run(1100)[1000..], [0.0; 100]);
        assert_eq!(rig.clock.transport(), (Stopped, 1000));
        // The last song of the show has nothing to overlap.
        let mut rig = overlapping(Vec::new(), false);
        assert_eq!(rig.run(1000), frames(0..1000));
        assert_eq!(rig.clock.transport(), (Stopped, 0));
    }

    #[test]
    fn landing_past_the_point_of_the_overlap_keeps_the_songs_together() {
        let long = || deck_with(constant(0.0, 20_000), &[], AtEnd::Overlap(10_000));
        let rig = || {
            let mut rig = Rig::new(None);
            rig.send(Command::Cue(long()));
            rig.send(queue(vec![deck(constant(0.0, 50_000))], false));
            rig.run(1);
            rig
        };
        // Position of the current song and what is left of the previous one.
        let place = |rig: &Rig| (rig.clock.transport().1, rig.clock.ending().map(|e| e.1));

        let mut stopped = rig();
        stopped.send(seek(13_000));
        stopped.run(10);
        assert_eq!(place(&stopped), (13_000, None));
        stopped.send(Command::Play);
        stopped.run(100);
        assert_eq!(place(&stopped), (3100, Some(6900)));

        // Skipping ahead, over the point.
        let mut ahead = rig();
        ahead.send(Command::Play);
        ahead.send(schedule(5000, 12_000));
        ahead.run(5100);
        assert_eq!(place(&ahead), (2100, Some(7900)));

        // Going back just after the point: the first song goes back before the other one starts.
        let mut back = rig();
        back.send(Command::Play);
        back.send(schedule(10_500, 8000));
        back.run(11_000);
        assert_eq!(place(&back), (8500, None));
        back.run(2000);
        assert_eq!(place(&back), (500, Some(9500)));
    }

    #[test]
    fn holding_over_the_point_of_the_overlap_delays_it_until_released() {
        let holding = || {
            let mut rig = Rig::new(None);
            let first = deck_with(constant(0.0, 20_000), &[], AtEnd::Overlap(10_000));
            rig.send(Command::Cue(first));
            rig.send(queue(vec![deck(constant(0.0, 50_000))], false));
            rig.send(Command::Play);
            rig.send(hold(9000, 11_000));
            rig.run(13_500);
            assert_eq!(rig.clock.transport(), (Playing, 9500));
            rig
        };
        // Before the point, it happens there; after it, the next song enters already ahead.
        for (more, expected) in [(0, 1500), (1000, 1500)] {
            let mut rig = holding();
            rig.run(more);
            rig.send(Command::ReleaseRepeat);
            rig.run(2000 - more);
            assert_eq!(rig.clock.transport(), (Playing, expected));
            assert_eq!(rig.clock.ending(), Some((SongId::FIRST, 8500)));
        }
    }

    #[test]
    fn the_show_only_stops_when_both_songs_have_ended() {
        for block in BLOCKS {
            let short = || deck(constant(0.0, 100));
            let mut rig = overlapping(vec![short(), short()], false);
            let commands = vec![(900, Command::Pause), (1400, Command::Play)];
            let out = play_in_blocks(&mut rig, block, 1500, commands);
            assert_eq!(out[..900], frames(0..900), "block of {block} frames");
            assert_eq!(rig.clock.transport(), (Stopped, 0));
            assert_eq!(rig.clock.ending(), None);
        }
        // While it waits, the state tells that there is sound.
        let mut rig = overlapping(vec![deck(constant(0.0, 100))], false);
        rig.run(900);
        assert_eq!(rig.clock.transport(), (Playing, 100));
    }

    #[test]
    fn only_two_songs_sound_at_once() {
        let mut rig = Rig::new(None);
        let song = |value, frames, overlap| {
            deck_with(constant(value, frames), &[], AtEnd::Overlap(overlap))
        };
        rig.send(Command::Cue(song(1.0, 1000, 500)));
        let others = vec![song(2.0, 300, 200), song(4.0, 1000, 0)];
        rig.send(queue(others, false));
        rig.send(Command::Play);
        let out = rig.run(1500);
        assert_eq!(out[..500], [1.0; 500]);
        // The third song waits for the end of the second one.
        assert_eq!(out[500..800], [3.0; 300]);
        assert_eq!(out[800..1000], [5.0; 200]);
        assert_eq!(out[1000..], [4.0; 500]);
    }

    #[test]
    fn only_the_current_song_has_the_click_during_an_overlap() {
        let mut rig = Rig::new(None);
        rig.send(Command::Cue(clicking(96_000, &[], AtEnd::Overlap(30_000))));
        rig.send(queue([clicking(96_000, &[], AtEnd::Stop)], false));
        rig.send(Command::Play);
        // The beats of the first song, every 12 000 frames, would fall at 72 000, 84 000...
        let expected: Vec<_> = (0..6)
            .map(|beat| (beat * 12_000, beat % 4 == 0))
            .chain((0..3).map(|beat| (66_000 + beat * 12_000, beat == 0)))
            .collect();
        assert_eq!(onsets(&rig.run(96_000)), expected);
    }

    /// One track that goes silent, on the left, and one that goes on, on the right.
    fn hushed(level: f32, silence: Silence, start: u64, end: u64) -> (Rig, Command) {
        let mut rig = Rig::new(None);
        let to = |channel| TrackSettings {
            output: OutputRoute::Mono(channel),
            ..DEFAULT
        };
        let stems = vec![vec![vec![level; 60_000]]; 2];
        rig.send(Command::Cue(Box::new(Deck::new(
            SongId::FIRST,
            song(stems),
            Arc::new(MixControls::new(&[to(0), to(1)])),
            Arc::default(),
            None,
        ))));
        rig.send(Command::Play);
        let hold = Command::Hold {
            song: SongId::FIRST,
            hold: section(start, end, Some(silence)),
        };
        (rig, hold)
    }

    /// Both channels, with each command applied on its exact frame.
    fn run_both(
        rig: &mut Rig,
        block: usize,
        total: usize,
        commands: Vec<(usize, Command)>,
    ) -> (Vec<f32>, Vec<f32>) {
        let mut commands = commands.into_iter().peekable();
        let (mut left, mut right) = (Vec::new(), Vec::new());
        while left.len() < total {
            let now = left.len();
            while let Some((_, command)) = commands.next_if(|(at, _)| *at <= now) {
                rig.send(command);
            }
            let next = commands.peek().map_or(total, |(at, _)| *at).min(total);
            let mut out = vec![0.0; block.min(next - now) * 2];
            assert_no_alloc(|| {
                rig.renderer.take_commands();
                rig.renderer.process(&mut out, 2);
            });
            left.extend(out.iter().step_by(2));
            right.extend(out.iter().skip(1).step_by(2));
        }
        (left, right)
    }

    #[test]
    fn a_hold_in_silence_starts_when_it_goes_back_and_ends_on_the_exact_frame() {
        for (rise, block) in [(0, 64), (0, 441), (4000, 64), (4000, 441)] {
            let silence = Silence { keep: 0b10, rise };
            let (mut rig, hold) = hushed(1.0, silence, 2000, 8000);
            // Goes back at 8000 and 14000; released in the third pass, which ends at 20000.
            let commands = vec![(3000, hold), (15_000, Command::ReleaseRepeat)];
            let (silenced, kept) = run_both(&mut rig, block, 30_000, commands);

            assert!(kept.iter().all(|sample| (sample - 1.0).abs() < 1e-6));
            assert_eq!(silenced[..8000 - FADE], [1.0; 8000 - FADE]);
            assert!(silenced[8000..20_000 - FADE].iter().all(|s| *s == 0.0));
            if rise == 0 {
                // In full on the downbeat.
                assert_eq!(silenced[20_000..], [1.0; 10_000]);
            } else {
                assert!(silenced[20_000 - 1] < 0.001);
                assert!((silenced[22_000] - 0.5).abs() < 0.001);
                assert_eq!(silenced[24_000..], [1.0; 6000]);
            }
            let step = largest_step(&silenced);
            assert!(step <= 1.01 / FADE as f32, "step of {step}");
        }
    }

    #[test]
    fn a_hold_released_before_it_goes_back_is_never_silent() {
        let silence = Silence { keep: 0, rise: 0 };
        let (mut rig, hold) = hushed(1.0, silence, 2000, 8000);
        let commands = vec![(3000, hold), (7000, Command::ReleaseRepeat)];
        let (out, _) = run_both(&mut rig, 64, 12_000, commands);
        assert_eq!(out, [1.0; 12_000]);
    }

    #[test]
    fn whatever_ends_a_hold_in_silence_brings_the_sound_back_without_a_pop() {
        let silence = Silence { keep: 0, rise: 0 };
        let jump = |at, to| schedule(at, to);
        let cases: [(&str, Vec<(usize, Command)>); 5] = [
            ("jump", vec![(10_000, jump(5000, 20_000))]),
            ("seek", vec![(10_000, seek(20_000))]),
            (
                "stop",
                vec![(10_000, Command::Stop), (11_000, Command::Play)],
            ),
            // 1 and 100 frames before the end of the pass.
            ("late release", vec![(13_999, Command::ReleaseRepeat)]),
            ("release", vec![(13_900, Command::ReleaseRepeat)]),
        ];
        for (name, commands) in cases {
            let (mut rig, hold) = hushed(1.0, silence, 2000, 8000);
            let mut all = vec![(3000, hold)];
            all.extend(commands);
            let (out, _) = run_both(&mut rig, 64, 24_000, all);
            assert_eq!(out[9000], 0.0, "{name}");
            assert!(out.ends_with(&[1.0; 3000]), "{name}");
            assert!(!rig.clock.activity().silenced, "{name}");
            if !name.starts_with("stop") && !name.contains("release") {
                let step = largest_step(&out);
                assert!(step <= 1.01 / FADE as f32, "{name}: step of {step}");
            }
        }
    }

    #[test]
    fn pausing_a_hold_in_silence_keeps_it_silent() {
        let (mut rig, hold) = hushed(1.0, Silence { keep: 0, rise: 0 }, 2000, 8000);
        let commands = vec![
            (3000, hold),
            (9000, Command::Pause),
            (12_000, Command::Play),
        ];
        let (out, _) = run_both(&mut rig, 64, 30_000, commands);
        assert!(out[8000..].iter().all(|sample| *sample == 0.0));
        assert!(rig.clock.activity().silenced);
    }
}
