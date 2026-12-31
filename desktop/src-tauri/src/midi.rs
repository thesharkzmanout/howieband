//! Desktop hardware MIDI input bridge (`midir` -> CoreMIDI on macOS, WinMM on Windows, ALSA on Linux).
//! Implements the `Midi` connector contract in `contracts/CONNECTOR.md`.

use midir::{Ignore, MidiInput, MidiInputConnection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Serialize)]
pub struct MidiDevice {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct MidiPacket {
    pub id: String,
    pub at: u64,
    pub bytes: Vec<u8>,
}

pub trait MidiEvents: Send + Sync + 'static {
    fn on_bytes(&self, packet: MidiPacket);
    fn on_keyboards(&self, list: Vec<MidiDevice>);
}

struct ActiveMidi {
    started: bool,
    list: Vec<MidiDevice>,
}

pub struct MidiBridge {
    state: Arc<Mutex<ActiveMidi>>,
    events: Arc<dyn MidiEvents>,
}

impl MidiBridge {
    pub fn new(events: Arc<dyn MidiEvents>) -> Self {
        Self {
            state: Arc::new(Mutex::new(ActiveMidi {
                started: false,
                list: vec![],
            })),
            events,
        }
    }

    pub fn open(&self) -> Vec<MidiDevice> {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.started {
            return guard.list.clone();
        }
        guard.started = true;
        drop(guard);

        let initial = scan_devices();
        {
            let mut g = self.state.lock().unwrap_or_else(|p| p.into_inner());
            g.list = initial.clone();
        }

        let state = self.state.clone();
        let events = self.events.clone();
        let _ = std::thread::Builder::new()
            .name("howie-midi".into())
            .spawn(move || midi_watch_loop(state, events));

        initial
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn scan_devices() -> Vec<MidiDevice> {
    let Ok(midi) = MidiInput::new("HowieBand-Scan") else {
        return vec![];
    };
    let mut out = Vec::new();
    for port in midi.ports() {
        if let Ok(name) = midi.port_name(&port) {
            if !name.trim().is_empty() {
                out.push(MidiDevice {
                    id: name.clone(),
                    name,
                });
            }
        }
    }
    out
}

fn midi_watch_loop(state: Arc<Mutex<ActiveMidi>>, events: Arc<dyn MidiEvents>) {
    let mut conns: HashMap<String, MidiInputConnection<()>> = HashMap::new();
    let mut last_names: Vec<String> = Vec::new();

    loop {
        let Ok(scanner) = MidiInput::new("HowieBand-Watch") else {
            std::thread::sleep(Duration::from_secs(2));
            continue;
        };

        let mut seen = HashSet::new();
        let mut current: Vec<MidiDevice> = Vec::new();

        for port in scanner.ports() {
            let Ok(name) = scanner.port_name(&port) else {
                continue;
            };
            if name.trim().is_empty() || !seen.insert(name.clone()) {
                continue;
            }
            current.push(MidiDevice {
                id: name.clone(),
                name: name.clone(),
            });

            if !conns.contains_key(&name) {
                if let Ok(mut input) = MidiInput::new("HowieBand") {
                    input.ignore(Ignore::None);
                    // Re-locate matching port on the fresh MidiInput instance.
                    let target = input
                        .ports()
                        .into_iter()
                        .find(|p| input.port_name(p).ok().as_deref() == Some(name.as_str()));
                    if let Some(p) = target {
                        let ev = events.clone();
                        let dev_id = name.clone();
                        if let Ok(conn) = input.connect(
                            &p,
                            "howieband-in",
                            move |_stamp, msg, _| {
                                if !msg.is_empty() {
                                    ev.on_bytes(MidiPacket {
                                        id: dev_id.clone(),
                                        at: now_ms(),
                                        bytes: msg.to_vec(),
                                    });
                                }
                            },
                            (),
                        ) {
                            conns.insert(name.clone(), conn);
                        }
                    }
                }
            }
        }

        // Drop connections for unplugged MIDI controllers.
        conns.retain(|k, _| seen.contains(k));

        let names: Vec<String> = current.iter().map(|d| d.name.clone()).collect();
        if names != last_names {
            last_names = names;
            {
                let mut g = state.lock().unwrap_or_else(|p| p.into_inner());
                g.list = current.clone();
            }
            events.on_keyboards(current);
        }

        std::thread::sleep(Duration::from_millis(1500));
    }
}
