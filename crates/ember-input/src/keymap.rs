//! Linux input event codes -> remote [`Key`]s.
//!
//! One table for every evdev source: the 2.4 GHz air-mouse (keyboard, mouse and consumer-control
//! nodes), the TV remote through the kernel's rc-cec keymap (`dw_hdmi` node), and any USB keyboard.
//! Codes are from `linux/input-event-codes.h`; only the ones we map are listed.

use ember_core::input::Key;

pub const KEY_ESC: u16 = 1;
pub const KEY_BACKSPACE: u16 = 14;
pub const KEY_ENTER: u16 = 28;
pub const KEY_KPENTER: u16 = 96;
pub const KEY_HOME: u16 = 102;
pub const KEY_MUTE: u16 = 113;
pub const KEY_VOLUMEDOWN: u16 = 114;
pub const KEY_VOLUMEUP: u16 = 115;
pub const KEY_POWER: u16 = 116;
pub const KEY_UP: u16 = 103;
pub const KEY_LEFT: u16 = 105;
pub const KEY_RIGHT: u16 = 106;
pub const KEY_DOWN: u16 = 108;
pub const KEY_PAUSE: u16 = 119;
pub const KEY_COMPOSE: u16 = 127;
pub const KEY_STOP: u16 = 128;
pub const KEY_MENU: u16 = 139;
pub const KEY_SETUP: u16 = 141;
pub const KEY_SLEEP: u16 = 142;
pub const KEY_WAKEUP: u16 = 143;
pub const KEY_BACK: u16 = 158;
pub const KEY_PLAYPAUSE: u16 = 164;
pub const KEY_STOPCD: u16 = 166;
pub const KEY_HOMEPAGE: u16 = 172;
pub const KEY_EXIT: u16 = 174;
pub const KEY_PLAYCD: u16 = 200;
pub const KEY_PAUSECD: u16 = 201;
pub const KEY_PLAY: u16 = 207;
pub const BTN_LEFT: u16 = 0x110;
pub const BTN_RIGHT: u16 = 0x111;
pub const KEY_OK: u16 = 0x160;
pub const KEY_SELECT: u16 = 0x161;
pub const KEY_INFO: u16 = 0x166;
pub const KEY_CONTEXT_MENU: u16 = 0x1b6;
pub const KEY_ROOT_MENU: u16 = 0x26a;

/// Highest code we map; sizes the EVIOCGBIT capability query.
pub const MAX_MAPPED: u16 = KEY_ROOT_MENU;

/// Every code [`map`] understands, used to decide whether a device is worth opening.
pub const MAPPED: &[u16] = &[
    KEY_ESC,
    KEY_BACKSPACE,
    KEY_ENTER,
    KEY_KPENTER,
    KEY_HOME,
    KEY_MUTE,
    KEY_VOLUMEDOWN,
    KEY_VOLUMEUP,
    KEY_POWER,
    KEY_SLEEP,
    KEY_WAKEUP,
    KEY_UP,
    KEY_LEFT,
    KEY_RIGHT,
    KEY_DOWN,
    KEY_PAUSE,
    KEY_COMPOSE,
    KEY_STOP,
    KEY_MENU,
    KEY_SETUP,
    KEY_BACK,
    KEY_PLAYPAUSE,
    KEY_STOPCD,
    KEY_HOMEPAGE,
    KEY_EXIT,
    KEY_PLAYCD,
    KEY_PAUSECD,
    KEY_PLAY,
    BTN_LEFT,
    BTN_RIGHT,
    KEY_OK,
    KEY_SELECT,
    KEY_INFO,
    KEY_CONTEXT_MENU,
    KEY_ROOT_MENU,
];

/// Map an `EV_KEY` code. The air-mouse sends OK/Back as mouse buttons; the rc-cec keymap sends
/// Exit for the TV remote's Back and the `*CD` codes for transport keys.
pub fn map(code: u16) -> Option<Key> {
    Some(match code {
        KEY_UP => Key::Up,
        KEY_DOWN => Key::Down,
        KEY_LEFT => Key::Left,
        KEY_RIGHT => Key::Right,
        BTN_LEFT | KEY_ENTER | KEY_KPENTER | KEY_SELECT | KEY_OK => Key::Ok,
        BTN_RIGHT | KEY_BACK | KEY_ESC | KEY_BACKSPACE | KEY_EXIT => Key::Back,
        KEY_COMPOSE | KEY_MENU | KEY_SETUP | KEY_CONTEXT_MENU => Key::Menu,
        KEY_INFO => Key::Info,
        KEY_PLAYPAUSE | KEY_PLAY | KEY_PAUSE | KEY_PLAYCD | KEY_PAUSECD => Key::PlayPause,
        KEY_STOP | KEY_STOPCD => Key::Stop,
        KEY_HOME | KEY_HOMEPAGE | KEY_ROOT_MENU => Key::Home,
        KEY_VOLUMEUP => Key::VolumeUp,
        KEY_VOLUMEDOWN => Key::VolumeDown,
        KEY_MUTE => Key::Mute,
        // The air-mouse's power button (its System Control node). Ours, not logind's: it
        // toggles the display, never the Pi.
        KEY_POWER | KEY_SLEEP | KEY_WAKEUP => Key::Power,
        _ => return None,
    })
}

/// Translate one `EV_KEY` event (value 1 = press, 2 = autorepeat, 0 = release) into a key press.
/// Only arrows and volume repeat: a held OK or Back must not fire twice.
pub fn translate(code: u16, value: i32) -> Option<Key> {
    let key = map(code)?;
    match value {
        1 => Some(key),
        2 if matches!(
            key,
            Key::Up | Key::Down | Key::Left | Key::Right | Key::VolumeUp | Key::VolumeDown
        ) =>
        {
            Some(key)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_buttons() {
        assert_eq!(map(KEY_UP), Some(Key::Up));
        assert_eq!(map(BTN_LEFT), Some(Key::Ok));
        assert_eq!(map(BTN_RIGHT), Some(Key::Back));
        assert_eq!(map(KEY_COMPOSE), Some(Key::Menu));
        assert_eq!(map(KEY_PLAYPAUSE), Some(Key::PlayPause));
        assert_eq!(map(KEY_POWER), Some(Key::Power));
        assert_eq!(translate(KEY_POWER, 2), None, "a held power key fires once");
        assert_eq!(map(KEY_HOMEPAGE), Some(Key::Home));
        // TV remote via rc-cec.
        assert_eq!(map(KEY_OK), Some(Key::Ok));
        assert_eq!(map(KEY_EXIT), Some(Key::Back));
        assert_eq!(map(KEY_STOPCD), Some(Key::Stop));
        assert_eq!(map(KEY_PAUSECD), Some(Key::PlayPause));
        // Volume (TV remote via rc-cec, air-mouse mute).
        assert_eq!(map(KEY_MUTE), Some(Key::Mute));
        assert_eq!(map(KEY_VOLUMEUP), Some(Key::VolumeUp));
        assert_eq!(map(KEY_VOLUMEDOWN), Some(Key::VolumeDown));
        // Unmapped codes stay unmapped.
        assert_eq!(map(30 /* KEY_A */), None);
    }

    #[test]
    fn mapped_table_matches_map() {
        for &c in MAPPED {
            assert!(map(c).is_some(), "code {c} listed but unmapped");
            assert!(c <= MAX_MAPPED);
        }
        let n = (0..=MAX_MAPPED).filter(|&c| map(c).is_some()).count();
        assert_eq!(n, MAPPED.len(), "map() knows a code MAPPED lacks");
    }

    #[test]
    fn only_arrows_repeat() {
        assert_eq!(translate(KEY_DOWN, 1), Some(Key::Down));
        assert_eq!(translate(KEY_DOWN, 2), Some(Key::Down));
        assert_eq!(translate(KEY_DOWN, 0), None);
        assert_eq!(translate(KEY_ENTER, 1), Some(Key::Ok));
        assert_eq!(translate(KEY_ENTER, 2), None);
        assert_eq!(translate(BTN_RIGHT, 2), None);
    }
}
