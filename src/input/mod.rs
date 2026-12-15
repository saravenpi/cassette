//! Input adapters. This is the only layer that talks to hardware.
//!
//! The MIDI and OSC adapters translate their protocols into [`Event`]s, the same
//! vocabulary the webview speaks, so new devices need no changes in `core`.

mod midi;

pub use midi::{MidiInputManager, list_midi_inputs};

use crate::events::Event;

/// MIDI input adapter that translates messages into DAW events.
pub struct MidiInputAdapter {
    channel_filter: Option<u8>,
    sustain_held: bool,
    sustained_notes: Vec<u8>,
}

/// A single MIDI message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MidiMessage {
    pub channel: u8,
    /// Status nibble: `0x9` note on, `0x8` note off.
    pub status: u8,
    pub note: u8,
    pub velocity: u8,
}

impl MidiInputAdapter {
    /// Create an adapter that listens to every channel.
    pub fn new() -> Self {
        Self {
            channel_filter: None,
            sustain_held: false,
            sustained_notes: Vec::new(),
        }
    }

    /// Create an adapter restricted to one MIDI channel.
    pub fn with_channel_filter(channel: u8) -> Self {
        Self {
            channel_filter: Some(channel),
            sustain_held: false,
            sustained_notes: Vec::new(),
        }
    }

    /// Translate a MIDI message, or `None` if it is filtered or unsupported.
    pub fn translate(&self, message: &MidiMessage) -> Option<Event> {
        if let Some(filter) = self.channel_filter
            && message.channel != filter
        {
            return None;
        }
        let pitch = message.note & 0x7f;
        let velocity = message.velocity & 0x7f;
        match message.status {
            0x9 if velocity == 0 => Some(Event::NoteOff { pitch }),
            0x9 => Some(Event::NoteOn { pitch, velocity }),
            0x8 => Some(Event::NoteOff { pitch }),
            _ => None,
        }
    }

    /// Parse a raw MIDI packet into zero or more DAW events, tracking sustain pedal state.
    pub fn translate_bytes(&mut self, bytes: &[u8]) -> Vec<Event> {
        let Some(&status_byte) = bytes.first() else {
            return Vec::new();
        };
        if !(0x80..0xf0).contains(&status_byte) || bytes.len() < 3 {
            return Vec::new();
        }
        if let Some(filter) = self.channel_filter
            && (status_byte & 0x0f) != filter
        {
            return Vec::new();
        }
        self.dispatch_voice_message(status_byte >> 4, bytes[1] & 0x7f, bytes[2] & 0x7f)
    }

    fn dispatch_voice_message(&mut self, status: u8, data1: u8, data2: u8) -> Vec<Event> {
        match status {
            0x9 if data2 == 0 => self.release_pitch(data1),
            0x9 => {
                self.sustained_notes.retain(|&p| p != data1);
                vec![Event::NoteOn {
                    pitch: data1,
                    velocity: data2,
                }]
            }
            0x8 => self.release_pitch(data1),
            0xb => self.handle_cc(data1, data2),
            0xe => {
                let raw = (u16::from(data2) << 7) | u16::from(data1);
                vec![Event::OscControl {
                    address: "/midi/pitch_bend".into(),
                    value: (f32::from(raw) / 16_383.0).clamp(0.0, 1.0),
                }]
            }
            _ => Vec::new(),
        }
    }

    /// Release all currently sustained notes (for example on disconnect or All Notes Off).
    pub fn release_sustained(&mut self) -> Vec<Event> {
        self.sustain_held = false;
        self.sustained_notes
            .drain(..)
            .map(|pitch| Event::NoteOff { pitch })
            .collect()
    }

    fn release_pitch(&mut self, pitch: u8) -> Vec<Event> {
        if self.sustain_held {
            if !self.sustained_notes.contains(&pitch) {
                self.sustained_notes.push(pitch);
            }
            return Vec::new();
        }
        vec![Event::NoteOff { pitch }]
    }

    fn handle_cc(&mut self, controller: u8, value: u8) -> Vec<Event> {
        match controller {
            64 if value >= 64 => {
                self.sustain_held = true;
                Vec::new()
            }
            64 | 120 | 123 => self.release_sustained(),
            _ => vec![Event::OscControl {
                address: format!("/midi/cc/{controller}"),
                value: (f32::from(value) / 127.0).clamp(0.0, 1.0),
            }],
        }
    }
}

impl Default for MidiInputAdapter {
    fn default() -> Self {
        Self::new()
    }
}

/// OSC input adapter that translates control messages into DAW events.
pub struct OscInputAdapter {
    registered: Vec<String>,
}

/// A single OSC message.
#[derive(Debug, Clone, PartialEq)]
pub enum OscMessage {
    /// A continuous controller value.
    Control(String, f32),
    /// A trigger carrying one or more arguments.
    Trigger { path: String, args: Vec<f32> },
}

impl OscInputAdapter {
    /// Create an adapter with no registered paths.
    pub fn new() -> Self {
        Self {
            registered: Vec::new(),
        }
    }

    /// Register interest in an OSC path.
    pub fn register_callback(&mut self, path: String) {
        self.registered.push(path);
    }

    /// Whether a path has been registered.
    pub fn is_registered(&self, path: &str) -> bool {
        self.registered.iter().any(|p| p == path)
    }

    /// Route an OSC message into an [`Event::OscControl`].
    pub fn route(&self, message: &OscMessage) -> Option<Event> {
        let (address, value) = match message {
            OscMessage::Control(address, value) => (address.clone(), *value),
            OscMessage::Trigger { path, args } => (path.clone(), *args.first()?),
        };
        Some(Event::OscControl {
            address,
            value: value.clamp(0.0, 1.0),
        })
    }
}

impl Default for OscInputAdapter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_translate_handles_note_off_and_unsupported() {
        let adapter = MidiInputAdapter::new();
        let off = MidiMessage { channel: 1, status: 0x9, note: 60, velocity: 0 };
        let cc = MidiMessage { channel: 1, status: 0xb, note: 60, velocity: 10 };
        assert_eq!(adapter.translate(&off), Some(Event::NoteOff { pitch: 60 }));
        assert!(adapter.translate(&cc).is_none());
    }

    #[test]
    fn raw_midi_parses_notes_cc_and_pitch_bend() {
        let mut adapter = MidiInputAdapter::new();
        assert_eq!(
            adapter.translate_bytes(&[0x90, 60, 100]),
            vec![Event::NoteOn { pitch: 60, velocity: 100 }]
        );
        assert_eq!(adapter.translate_bytes(&[0x80, 60, 0]), vec![Event::NoteOff { pitch: 60 }]);
        assert_eq!(
            adapter.translate_bytes(&[0xb0, 1, 127]),
            vec![Event::OscControl { address: "/midi/cc/1".into(), value: 1.0 }]
        );
        let bend = adapter.translate_bytes(&[0xe0, 0x00, 0x40]);
        assert!(matches!(&bend[0], Event::OscControl { address, value } if address == "/midi/pitch_bend" && (*value - 0.5).abs() < 0.001));
    }

    #[test]
    fn sustain_pedal_and_filters_work() {
        let mut adapter = MidiInputAdapter::with_channel_filter(2);
        assert!(adapter.translate_bytes(&[0x90, 60, 100]).is_empty());
        assert!(adapter.translate_bytes(&[0xb2, 64, 127]).is_empty());
        assert!(adapter.translate_bytes(&[0x82, 60, 0]).is_empty());
        assert_eq!(adapter.translate_bytes(&[0xb2, 64, 0]), vec![Event::NoteOff { pitch: 60 }]);
        assert!(adapter.translate_bytes(&[0xf8]).is_empty());
    }

    #[test]
    fn osc_values_are_clamped() {
        let adapter = OscInputAdapter::new();
        let event = adapter.route(&OscMessage::Control("/x".into(), 9.0)).expect("routed");
        assert_eq!(event, Event::OscControl { address: "/x".into(), value: 1.0 });
        assert!(adapter.route(&OscMessage::Trigger { path: "/x".into(), args: vec![] }).is_none());
    }
}
