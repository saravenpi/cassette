//! Hardware MIDI input enumeration and live port connection via `midir`.

use anyhow::Result;

use crate::events::Event;

/// Enumerate available hardware MIDI input port names.
pub fn list_midi_inputs() -> Vec<String> {
    #[cfg(feature = "midir")]
    {
        let Ok(midi_in) = midir::MidiInput::new("cassette-midi-list") else {
            return Vec::new();
        };
        let mut names = Vec::new();
        for port in midi_in.ports() {
            if let Ok(name) = midi_in.port_name(&port)
                && !name.is_empty()
                && !names.contains(&name)
            {
                names.push(name);
            }
        }
        names
    }
    #[cfg(not(feature = "midir"))]
    {
        Vec::new()
    }
}

#[cfg(feature = "midir")]
fn find_port(midi_in: &midir::MidiInput, wanted: &str) -> Option<(midir::MidiInputPort, String)> {
    let ports = midi_in.ports();
    if wanted == "auto" || wanted == "default" {
        return ports
            .into_iter()
            .find_map(|port| midi_in.port_name(&port).ok().map(|name| (port, name)));
    }
    ports.into_iter().find_map(|port| {
        midi_in
            .port_name(&port)
            .ok()
            .filter(|name| name == wanted)
            .map(|name| (port, name))
    })
}

/// Manages an optional live hardware MIDI input connection.
pub struct MidiInputManager {
    #[cfg(feature = "midir")]
    connection: Option<midir::MidiInputConnection<()>>,
}

impl MidiInputManager {
    /// Create a disconnected MIDI input manager.
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "midir")]
            connection: None,
        }
    }

    /// Close any active MIDI input connection.
    pub fn disconnect(&mut self) {
        #[cfg(feature = "midir")]
        {
            self.connection.take();
        }
    }

    /// Connect to a named MIDI input port (or disconnect when `None`, empty, or `"none"`).
    pub fn connect<F>(&mut self, port_name: Option<&str>, on_event: F) -> Result<Option<String>>
    where
        F: Fn(Event) + Send + 'static,
    {
        self.disconnect();
        let wanted = match port_name.map(str::trim) {
            None | Some("") | Some("none") => return Ok(None),
            Some(name) => name,
        };
        self.open_port(wanted, on_event)
    }

    fn open_port<F>(&mut self, wanted: &str, on_event: F) -> Result<Option<String>>
    where
        F: Fn(Event) + Send + 'static,
    {
        #[cfg(feature = "midir")]
        {
            let midi_in = midir::MidiInput::new("cassette-midi-in")
                .map_err(|e| anyhow::anyhow!("failed to initialize MIDI input: {e}"))?;
            let Some((port, resolved)) = find_port(&midi_in, wanted) else {
                return Err(anyhow::anyhow!("MIDI input port {wanted:?} not found"));
            };
            let mut adapter = crate::input::MidiInputAdapter::new();
            let connection = midi_in
                .connect(
                    &port,
                    "cassette-midi",
                    move |_stamp, message, _| {
                        for event in adapter.translate_bytes(message) {
                            on_event(event);
                        }
                    },
                    (),
                )
                .map_err(|e| anyhow::anyhow!("failed to connect to MIDI port {resolved:?}: {e}"))?;
            self.connection = Some(connection);
            Ok(Some(resolved))
        }
        #[cfg(not(feature = "midir"))]
        {
            let _ = (wanted, on_event);
            Err(anyhow::anyhow!("midir feature is not enabled"))
        }
    }
}

impl Default for MidiInputManager {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_manager_disconnects_cleanly_on_none() {
        let mut manager = MidiInputManager::new();
        assert_eq!(manager.connect(None, |_| {}).expect("none"), None);
        assert_eq!(manager.connect(Some("none"), |_| {}).expect("none"), None);
    }
}
