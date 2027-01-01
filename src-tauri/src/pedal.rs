//! MIDI pedals: tells the screen what was pressed. What each press does is chosen there.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::Duration;
use std::{io, thread};

use midir::{Ignore, MidiInput, MidiInputConnection, MidiInputPort};
use serde::Serialize;
use tauri::ipc::Channel;

/// How long a pedal takes to work again after being reconnected, at most.
const SEARCH_INTERVAL: Duration = Duration::from_secs(2);
/// From this value on, a controller is pressed, as the MIDI standard defines for switches.
const PRESSED: u8 = 64;
const CONTROLS: usize = 16 * 128;
const CLIENT: &str = "StageLock";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Note,
    Control,
    Program,
}

/// Something pressed on a pedal. Releasing it is not reported.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Press {
    /// Name of the MIDI port.
    pub port: String,
    pub kind: Kind,
    /// From 0 to 15.
    pub channel: u8,
    pub number: u8,
}

enum Event {
    Listen {
        /// `None`: all of them.
        ports: Option<Vec<String>>,
        screen: Channel<Press>,
    },
    Press(Press),
}

/// The thread that owns the MIDI ports.
pub struct Pedals(Sender<Event>);

impl Pedals {
    pub fn spawn() -> io::Result<Self> {
        let (events, received) = channel();
        let presses = events.clone();
        let run = move || Listener::new(presses).run(&received);
        thread::Builder::new().name("pedals".into()).spawn(run)?;
        Ok(Self(events))
    }

    /// Sends what is pressed on these ports to the screen, and closes the others: a port may not be
    /// shared with other programs. `None` listens to all of them, to find out which one is the pedal.
    pub fn listen(&self, ports: Option<Vec<String>>, screen: Channel<Press>) {
        // Only fails if the thread died, and then there is nothing to listen with.
        if self.0.send(Event::Listen { ports, screen }).is_err() {
            tracing::error!("pedals not available");
        }
    }
}

struct Listener {
    presses: Sender<Event>,
    wanted: Option<Vec<String>>,
    screen: Option<Channel<Press>>,
    open: Vec<(MidiInputPort, MidiInputConnection<()>)>,
    /// To tell about each problem only once.
    last_error: Option<String>,
}

impl Listener {
    fn new(presses: Sender<Event>) -> Self {
        Self {
            presses,
            wanted: Some(Vec::new()),
            screen: None,
            open: Vec::new(),
            last_error: None,
        }
    }

    fn run(mut self, events: &Receiver<Event>) {
        loop {
            let idle = self.wanted.as_ref().is_some_and(Vec::is_empty);
            let event = if idle {
                events.recv().map_err(|_| RecvTimeoutError::Disconnected)
            } else {
                events.recv_timeout(SEARCH_INTERVAL)
            };
            match event {
                Ok(Event::Press(press)) => {
                    if let Some(screen) = &self.screen
                        && let Err(error) = screen.send(press)
                    {
                        tracing::warn!(%error, "pedal press not delivered");
                    }
                    continue;
                }
                Ok(Event::Listen { ports, screen }) => {
                    self.wanted = ports;
                    self.screen = Some(screen);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            let error = self.search().err();
            if error != self.last_error {
                if let Some(error) = &error {
                    tracing::warn!(%error, "MIDI port not opened");
                }
                self.last_error = error;
            }
        }
    }

    /// Opens the wanted ports that have appeared and closes the ones that are gone.
    fn search(&mut self) -> Result<(), String> {
        let found = input()?;
        let wanted = self.wanted.as_ref();
        let ports = found.ports().into_iter().filter_map(|port| {
            let name = found.port_name(&port).ok()?;
            let chosen = wanted.is_none_or(|wanted| wanted.contains(&name));
            chosen.then_some((port, name))
        });
        let ports: Vec<_> = ports.collect();
        self.open
            .retain(|(open, _)| ports.iter().any(|(port, _)| port == open));
        let mut result = Ok(());
        for (port, name) in ports {
            if self.open.iter().any(|(open, _)| *open == port) {
                continue;
            }
            match self.connect(&port, &name) {
                Ok(connection) => self.open.push((port, connection)),
                // Another program may be using it. The others must still work.
                Err(error) => result = Err(format!("{name}: {error}")),
            }
        }
        result
    }

    fn connect(&self, port: &MidiInputPort, name: &str) -> Result<MidiInputConnection<()>, String> {
        let presses = self.presses.clone();
        let port_name = name.to_owned();
        let mut controls = Controls::default();
        let receive = move |_: u64, message: &[u8], (): &mut ()| {
            if let Some((kind, channel, number)) = controls.read(message) {
                let port = port_name.clone();
                // Only fails while the app closes.
                let _ = presses.send(Event::Press(Press {
                    port,
                    kind,
                    channel,
                    number,
                }));
            }
        };
        let connection = input()?.connect(port, CLIENT, receive, ());
        connection.map_err(|error| error.to_string())
    }
}

fn input() -> Result<MidiInput, String> {
    let mut input = MidiInput::new(CLIENT).map_err(|error| error.to_string())?;
    // Clocks and the like arrive all the time.
    input.ignore(Ignore::All);
    Ok(input)
}

/// Which controllers are pressed: they repeat the value, and expression pedals send every step.
struct Controls(Vec<bool>);

impl Default for Controls {
    fn default() -> Self {
        Self(vec![false; CONTROLS])
    }
}

impl Controls {
    /// What was pressed, if this message is a press.
    fn read(&mut self, message: &[u8]) -> Option<(Kind, u8, u8)> {
        let (&status, data) = message.split_first()?;
        let channel = status & 0x0F;
        match (status & 0xF0, data) {
            (0x90, &[note, velocity]) if velocity > 0 => Some((Kind::Note, channel, note)),
            (0xB0, &[number @ 0..128, value]) => {
                let index = usize::from(channel) * 128 + usize::from(number);
                let pressed = value >= PRESSED;
                let before = std::mem::replace(self.0.get_mut(index)?, pressed);
                (pressed && !before).then_some((Kind::Control, channel, number))
            }
            (0xC0, &[program]) => Some((Kind::Program, channel, program)),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_press_counts_once_and_releases_do_not() {
        let mut controls = Controls::default();
        let mut read = |message: &[u8]| controls.read(message);
        assert_eq!(read(&[0x93, 60, 100]), Some((Kind::Note, 3, 60)));
        assert_eq!(read(&[0x93, 60, 0]), None);
        assert_eq!(read(&[0x83, 60, 64]), None);

        let switch = Some((Kind::Control, 0, 64));
        assert_eq!(read(&[0xB0, 64, 127]), switch);
        assert_eq!(read(&[0xB0, 64, 127]), None);
        // The same number on another channel is another switch.
        assert_eq!(read(&[0xB1, 64, 127]), Some((Kind::Control, 1, 64)));
        assert_eq!(read(&[0xB0, 64, 0]), None);
        assert_eq!(read(&[0xB0, 64, 127]), switch);

        // An expression pedal, from heel to toe.
        let sweep = (0..=127).filter_map(|value| read(&[0xBF, 11, value]));
        assert_eq!(sweep.count(), 1);

        // Some pedals send the same program every time.
        for _ in 0..2 {
            assert_eq!(read(&[0xC2, 5]), Some((Kind::Program, 2, 5)));
        }
    }

    #[test]
    fn other_messages_are_ignored() {
        let mut controls = Controls::default();
        for message in [
            &[][..],
            &[0xF8],
            &[0xE0, 0, 64],
            &[0xB0, 200, 127],
            &[0x90, 60],
        ] {
            assert_eq!(controls.read(message), None, "{message:?}");
        }
    }

    #[test]
    fn uses_the_json_format_expected_from_the_ui() {
        let press = Press {
            port: "Pedal".into(),
            kind: Kind::Control,
            channel: 0,
            number: 64,
        };
        let json = serde_json::json!({
            "port": "Pedal", "kind": "control", "channel": 0, "number": 64
        });
        assert_eq!(serde_json::to_value(press).expect("JSON"), json);
    }
}
