//! Android key events to GPUI keystrokes.
//!
//! Android reports hardware keys as an `AKEYCODE_*` plus a meta state. GPUI
//! wants a `Keystroke`: a layout key name (lowercase ASCII for printable keys,
//! a named key such as `enter` for the rest) together with the modifier state
//! and the character that would be typed.
//!
//! The printable character is resolved through `KeyCharacterMap`, which keeps
//! AZERTY/QWERTZ/Dvorak and non-ASCII layouts working; the key *name* is then
//! derived from the same character (lowercased) so that keybindings like
//! `ctrl-c` match. Named keys that produce no character are mapped explicitly.

use android_activity::input::{Keycode, MetaState};
use gpui::{
    Capslock, DummyKeyboardMapper, Keystroke, Modifiers, PlatformKeyboardLayout,
    PlatformKeyboardMapper,
};

pub(crate) struct AndroidKeyboardLayout;

impl PlatformKeyboardLayout for AndroidKeyboardLayout {
    fn id(&self) -> &str {
        "android"
    }

    fn name(&self) -> &str {
        // There is no API to read the physical layout's display name without a
        // JVM round trip per device. "Android keyboard" is accurate enough for
        // the keymap UI, which only shows this to explain missing bindings.
        "Android keyboard"
    }
}

/// The mapper is a no-op: Android has no "command key" equivalents to remap.
pub(crate) fn keyboard_mapper() -> std::rc::Rc<dyn PlatformKeyboardMapper> {
    std::rc::Rc::new(DummyKeyboardMapper)
}

pub(crate) fn modifiers_from_meta(meta: MetaState) -> Modifiers {
    Modifiers {
        control: meta.ctrl_on(),
        alt: meta.alt_on(),
        shift: meta.shift_on(),
        // The Windows/Super key on an external keyboard; GPUI's `platform`
        // modifier. Ctrl remains "secondary" on Android, as on Linux/Windows.
        platform: meta.meta_on(),
        function: false,
    }
}

pub(crate) fn capslock_from_meta(meta: MetaState) -> Capslock {
    Capslock {
        on: meta.caps_lock_on(),
    }
}

/// True for keys that are themselves modifiers, so no keystroke is emitted.
pub(crate) fn is_modifier_keycode(keycode: Keycode) -> bool {
    matches!(
        keycode,
        Keycode::ShiftLeft
            | Keycode::ShiftRight
            | Keycode::CtrlLeft
            | Keycode::CtrlRight
            | Keycode::AltLeft
            | Keycode::AltRight
            | Keycode::MetaLeft
            | Keycode::MetaRight
            | Keycode::CapsLock
            | Keycode::NumLock
            | Keycode::ScrollLock
            | Keycode::Function
    )
}

/// Named keys that produce no printable character (or whose name matters more
/// than the character). Value is GPUI's key name.
pub(crate) fn named_key_for_keycode(keycode: Keycode) -> Option<&'static str> {
    Some(match keycode {
        Keycode::Enter | Keycode::NumpadEnter => "enter",
        Keycode::Tab => "tab",
        Keycode::Space => "space",
        Keycode::Del => "backspace",
        Keycode::ForwardDel => "delete",
        Keycode::Escape => "escape",
        Keycode::MoveHome => "home",
        Keycode::MoveEnd => "end",
        Keycode::Insert => "insert",
        Keycode::PageUp => "pageup",
        Keycode::PageDown => "pagedown",
        Keycode::DpadUp => "up",
        Keycode::DpadDown => "down",
        Keycode::DpadLeft => "left",
        Keycode::DpadRight => "right",
        Keycode::Forward => "forward",
        Keycode::Back => "back",
        Keycode::Menu => "menu",
        Keycode::F1 => "f1",
        Keycode::F2 => "f2",
        Keycode::F3 => "f3",
        Keycode::F4 => "f4",
        Keycode::F5 => "f5",
        Keycode::F6 => "f6",
        Keycode::F7 => "f7",
        Keycode::F8 => "f8",
        Keycode::F9 => "f9",
        Keycode::F10 => "f10",
        Keycode::F11 => "f11",
        Keycode::F12 => "f12",
        _ => return None,
    })
}

/// Builds a keystroke for a hardware key event.
///
/// `typed_char` is what `KeyCharacterMap::get` resolved for the key, when the
/// backend could resolve it. `is_repeat` marks auto-repeat key downs.
pub(crate) fn keystroke_for(
    keycode: Keycode,
    meta: MetaState,
    typed_char: Option<char>,
) -> Option<Keystroke> {
    let modifiers = modifiers_from_meta(meta);

    // `meta` is not enough to know whether an AltGr character was produced; if
    // the character map gave us a printable char we trust it. `key_char` is
    // dropped when a "command-style" modifier is held, matching Zed's backends
    // (ctrl-c should trigger the binding, not insert "c").
    let suppress_char = modifiers.control || modifiers.alt || modifiers.platform;

    if let Some(key) = named_key_for_keycode(keycode) {
        let key_char = match (key, typed_char) {
            ("space", Some(' ')) => Some(" ".to_owned()),
            ("tab", Some('\t')) => Some("\t".to_owned()),
            ("enter", Some('\n')) => Some("\n".to_owned()),
            // Named navigation/function keys never type a character.
            _ => None,
        };
        return Some(Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char,
        });
    }

    let character = typed_char.filter(|c| is_printable(*c))?;
    let key = character.to_ascii_lowercase().to_string();

    Some(Keystroke {
        modifiers,
        key,
        key_char: if suppress_char {
            None
        } else {
            Some(character.to_string())
        },
    })
}

/// Whether a character is text input rather than a control character.
pub(crate) fn is_printable(c: char) -> bool {
    !c.is_control()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letters_map_to_lowercase_keys() {
        let keystroke = keystroke_for(Keycode::S, MetaState(0), Some('s'))
            .expect("letter produces a keystroke");
        assert_eq!(keystroke.key, "s");
        assert_eq!(keystroke.key_char.as_deref(), Some("s"));
        assert!(!keystroke.modifiers.modified());
    }

    #[test]
    fn ctrl_drops_key_char() {
        // AMETA_CTRL_ON
        let meta = MetaState(0x1000);
        let keystroke = keystroke_for(Keycode::C, meta, Some('c')).expect("keystroke");
        assert!(keystroke.modifiers.control);
        assert_eq!(keystroke.key, "c");
        assert_eq!(keystroke.key_char, None);
    }

    #[test]
    fn enter_is_named() {
        let keystroke = keystroke_for(Keycode::Enter, MetaState(0), Some('\n')).expect("keystroke");
        assert_eq!(keystroke.key, "enter");
    }

    #[test]
    fn modifier_keys_emit_nothing() {
        assert!(is_modifier_keycode(Keycode::ShiftLeft));
        assert!(keystroke_for(Keycode::ShiftLeft, MetaState(0), None).is_none());
    }
}
