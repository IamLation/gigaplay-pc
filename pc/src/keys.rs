use moonlight_common::stream::{
    control::{KeyAction, KeyCode, KeyFlags, KeyModifiers},
    proto::control::{
        input_batcher::ClientInputEvent,
        packet::{ControlPacket, UTF8_TEXT_MAX_COUNT},
    },
    tokio::MoonlightStream,
};
use tracing::debug;

const VK_BACK: u16 = 0x08;
const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_LSHIFT: u16 = 0xA0;
const VK_LCONTROL: u16 = 0xA2;
const VK_LMENU: u16 = 0xA4;
const VK_LWIN: u16 = 0x5B;
const VK_KEY_O: u16 = 0x4F;
const VK_F1: u16 = 0x70;

pub const ON_SCREEN_KEYBOARD: [u16; 3] = [VK_LCONTROL, VK_LWIN, VK_KEY_O];
const MAX_BACK: u32 = 500;
const MAX_TEXT: usize = 2000;

/// Never the Windows key. The media server checks the same list.
pub fn phone_key(vk: u16) -> bool {
    matches!(vk, 0x08 | 0x09 | 0x0D | 0x1B | 0x20..=0x28 | 0x2E | 0x30..=0x39 | 0x41..=0x5A | 0x70..=0x7B | VK_LSHIFT | VK_LCONTROL | VK_LMENU)
}

/// Sunshine's shortcut for its display with that number.
pub fn screen(number: u16) -> [u16; 4] {
    [VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_F1 + number.min(12)]
}

fn modifier(vk: u16) -> KeyModifiers {
    match vk {
        0x10 | 0xA0 | 0xA1 => KeyModifiers::SHIFT,
        0x11 | 0xA2 | 0xA3 => KeyModifiers::CTRL,
        0x12 | 0xA4 | 0xA5 => KeyModifiers::ALT,
        0x5B | 0x5C => KeyModifiers::META,
        _ => KeyModifiers::empty(),
    }
}

fn key(stream: &mut MoonlightStream, vk: u16, action: KeyAction, modifiers: KeyModifiers) {
    let event = ClientInputEvent::Keyboard { action, flags: KeyFlags::empty(), key_code: KeyCode(vk as i16), modifiers };
    if let Err(err) = stream.send_input(event) {
        debug!("key: {err}");
    }
}

pub fn press(stream: &mut MoonlightStream, keys: &[u16]) {
    let mut held = KeyModifiers::empty();
    for &vk in keys {
        held |= modifier(vk);
        key(stream, vk, KeyAction::Down, held);
    }
    for &vk in keys.iter().rev() {
        key(stream, vk, KeyAction::Up, held);
        held.remove(modifier(vk));
    }
}

pub fn type_text(stream: &mut MoonlightStream, back: u32, text: &str) {
    for _ in 0..back.min(MAX_BACK) {
        press(stream, &[VK_BACK]);
    }
    for part in parts(capped(text)) {
        match part {
            Part::Text(run) => {
                for chunk in chunks(run, UTF8_TEXT_MAX_COUNT) {
                    let mut buf = [0u8; UTF8_TEXT_MAX_COUNT];
                    buf[..chunk.len()].copy_from_slice(chunk.as_bytes());
                    if let Err(err) = stream.send_raw(ControlPacket::Text { text: buf, text_len: chunk.len() }) {
                        debug!("text: {err}");
                    }
                }
            }
            Part::Key(vk) => press(stream, &[vk]),
        }
    }
}

fn capped(text: &str) -> &str {
    &text[..text.char_indices().nth(MAX_TEXT).map_or(text.len(), |(at, _)| at)]
}

#[derive(Debug, PartialEq)]
enum Part<'a> {
    Text(&'a str),
    Key(u16),
}

fn parts(text: &str) -> Vec<Part<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    for (i, c) in text.char_indices() {
        if !c.is_control() {
            continue;
        }
        if start < i {
            out.push(Part::Text(&text[start..i]));
        }
        match c {
            '\n' => out.push(Part::Key(VK_RETURN)),
            '\t' => out.push(Part::Key(VK_TAB)),
            _ => {}
        }
        start = i + c.len_utf8();
    }
    if start < text.len() {
        out.push(Part::Text(&text[start..]));
    }
    out
}

fn chunks(text: &str, max: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut end = 0;
    for (i, c) in text.char_indices() {
        if i + c.len_utf8() - start > max {
            out.push(&text[start..end]);
            start = i;
        }
        end = i + c.len_utf8();
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

pub fn on_screen_keyboard_open() -> bool {
    crate::win::processes().iter().any(|(_, name)| name.eq_ignore_ascii_case("osk.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_never_split_a_character() {
        assert_eq!(chunks("", 32), Vec::<&str>::new());
        assert_eq!(chunks("hello", 32), vec!["hello"]);
        let long = "a".repeat(70);
        assert_eq!(chunks(&long, 32).iter().map(|c| c.len()).collect::<Vec<_>>(), vec![32, 32, 6]);
        let s = format!("{}👋b", "a".repeat(31));
        let c = chunks(&s, 32);
        assert_eq!(c, vec![&s[..31], "👋b"]);
        assert!(c.iter().all(|p| p.len() <= 32));
        let accents = "é".repeat(40);
        assert!(chunks(&accents, 32).iter().all(|p| p.len() == 32 || p.len() == 16));
        assert_eq!(chunks(&accents, 32).concat(), accents);
    }

    #[test]
    fn new_lines_are_enter_and_tabs_are_tab() {
        assert_eq!(
            parts("hi there\nok\tno\r\x07!"),
            vec![Part::Text("hi there"), Part::Key(VK_RETURN), Part::Text("ok"), Part::Key(VK_TAB), Part::Text("no"), Part::Text("!"),]
        );
        assert_eq!(parts("\n"), vec![Part::Key(VK_RETURN)]);
        assert_eq!(parts(""), vec![]);
    }

    #[test]
    fn a_screens_number_is_sunshines_shortcut() {
        assert_eq!(screen(0), [0xA2, 0xA4, 0xA0, 0x70]);
        assert_eq!(screen(1), [0xA2, 0xA4, 0xA0, 0x71]);
        assert_eq!(screen(40)[3], 0x7C, "F13 is its last");
        assert_eq!(
            screen(0).map(modifier).into_iter().fold(KeyModifiers::empty(), |all, each| all | each),
            KeyModifiers::CTRL | KeyModifiers::ALT | KeyModifiers::SHIFT
        );
    }

    #[test]
    fn long_text_is_cut_at_a_character() {
        let long = "é".repeat(MAX_TEXT + 10);
        assert_eq!(capped(&long).chars().count(), MAX_TEXT);
        assert_eq!(capped("short"), "short");
    }

    #[test]
    fn phones_never_press_the_windows_key() {
        assert!(phone_key(0x41) && phone_key(VK_RETURN) && phone_key(VK_LCONTROL) && phone_key(0x7B));
        assert!(!phone_key(VK_LWIN) && !phone_key(0x5C) && !phone_key(0x2C) && !phone_key(0));
    }
}
