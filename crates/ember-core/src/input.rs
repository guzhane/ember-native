/// Remote-level actions. Every input backend (keyboard, evdev, CEC) maps onto this set,
/// so screens never see device-specific codes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Ok,
    Back,
    Info,
    Menu,
    PlayPause,
    Stop,
    Home,
    VolumeUp,
    VolumeDown,
    Mute,
    /// The remote's power button: toggles the display (projector + soundbar) between on and
    /// standby. The appliance itself keeps running.
    Power,
}

impl Key {
    /// Parse the names used by `--keys` scripted input.
    pub fn parse(s: &str) -> Option<Key> {
        Some(match s.trim().to_ascii_lowercase().as_str() {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "ok" | "select" | "enter" => Key::Ok,
            "back" => Key::Back,
            "info" => Key::Info,
            "menu" => Key::Menu,
            "playpause" => Key::PlayPause,
            "stop" => Key::Stop,
            "home" => Key::Home,
            "volumeup" | "volup" => Key::VolumeUp,
            "volumedown" | "voldown" => Key::VolumeDown,
            "mute" => Key::Mute,
            "power" => Key::Power,
            _ => return None,
        })
    }
}
