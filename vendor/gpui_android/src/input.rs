//! Translation of Android `MotionEvent`/`KeyEvent`/`TextEvent` into GPUI
//! platform input.
//!
//! Coordinates arrive in physical pixels and are divided by the display scale
//! factor, so GPUI only ever sees logical pixels. Touch pointer ids are Android
//! pointer ids, which are stable for the duration of a gesture and therefore
//! usable as GPUI `TouchId`s.
//!
//! Hardware keyboards go through `KeyCharacterMap`, which is the only way to
//! honour AZERTY/QWERTZ/Dvorak and non-ASCII layouts.

use android_activity::input::{
    Axis, Button, ButtonState, InputEvent, KeyAction, KeyEvent as AndroidKeyEvent, KeyMapChar,
    Keycode, MetaState, MotionAction, MotionEvent, Source, TextInputState,
};
use gpui::{
    point, px, Capslock, KeyDownEvent, KeyUpEvent, Modifiers, ModifiersChangedEvent, MouseButton,
    MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, NavigationDirection, Pixels,
    PlatformInput, Point, ScrollDelta, ScrollEvent, ScrollSource, TouchEvent, TouchId, TouchPhase,
};

use crate::{keyboard, platform::AndroidPlatformInner, runtime::ImeEvent};

/// Input produced by one Android event, in order.
#[derive(Clone, Debug)]
pub(crate) enum WindowInput {
    Input(PlatformInput),
    Ime(ImeEvent),
    /// The system back gesture/button.
    Back,
}

/// Per-window input state that Android events do not carry themselves.
#[derive(Default, Debug)]
pub(crate) struct InputState {
    pub(crate) modifiers: Modifiers,
    pub(crate) capslock: Capslock,
    pub(crate) mouse_position: Point<Pixels>,
    pub(crate) pressed_button: Option<MouseButton>,
    /// The last dead key pressed, waiting to combine with the next character.
    pub(crate) dead_accent: Option<char>,
}

pub(crate) fn translate(
    event: &InputEvent<'_>,
    platform: &AndroidPlatformInner,
    state: &mut InputState,
) -> Vec<WindowInput> {
    match event {
        InputEvent::MotionEvent(motion) => translate_motion(motion, platform, state),
        InputEvent::KeyEvent(key) => translate_key(key, platform, state),
        InputEvent::TextEvent(text) => translate_text_event(text),
        // `InputEvent` is non_exhaustive; unknown variants are ignored.
        _ => Vec::new(),
    }
}

fn translate_motion(
    motion: &MotionEvent<'_>,
    platform: &AndroidPlatformInner,
    state: &mut InputState,
) -> Vec<WindowInput> {
    let scale = platform.scale_factor();
    let source = motion.source();

    let is_touch = matches!(
        source,
        Source::Touchscreen | Source::Stylus | Source::BluetoothStylus
    );
    let is_mouse = matches!(
        source,
        Source::Mouse
            | Source::MouseRelative
            | Source::Touchpad
            | Source::Trackball
            | Source::RotaryEncoder
    );

    if is_mouse {
        return translate_pointer(motion, scale, state);
    }
    if is_touch || source.is_pointer_class() {
        return translate_touch(motion, scale);
    }
    Vec::new()
}

fn translate_touch(motion: &MotionEvent<'_>, scale: f32) -> Vec<WindowInput> {
    let mut out = Vec::new();
    let touch = |pointer: &android_activity::input::Pointer<'_>, phase: TouchPhase| {
        let position = point(px(pointer.x() / scale), px(pointer.y() / scale));
        WindowInput::Input(PlatformInput::Touch(TouchEvent {
            // Android pointer ids are stable within a gesture; keep them so
            // multi-touch gestures keep their identity when other fingers lift.
            id: TouchId(pointer.pointer_id() as u64),
            phase,
            position,
            predicted_position: None,
            force: Some(pointer.pressure().clamp(0.0, 1.0)),
        }))
    };

    match motion.action() {
        MotionAction::Down | MotionAction::PointerDown => {
            let index = motion.pointer_index();
            if index < motion.pointer_count() {
                let pointer = motion.pointer_at_index(index);
                out.push(touch(&pointer, TouchPhase::Started));
            }
        }
        MotionAction::Move => {
            for pointer in motion.pointers() {
                out.push(touch(&pointer, TouchPhase::Moved));
            }
        }
        MotionAction::Up | MotionAction::PointerUp => {
            let index = motion.pointer_index();
            if index < motion.pointer_count() {
                let pointer = motion.pointer_at_index(index);
                out.push(touch(&pointer, TouchPhase::Ended));
            }
        }
        MotionAction::Cancel => {
            for pointer in motion.pointers() {
                out.push(touch(&pointer, TouchPhase::Cancelled));
            }
        }
        // A hover from a stylus is pointer movement over the screen, not a touch.
        MotionAction::HoverMove | MotionAction::HoverEnter => {
            if motion.pointer_count() > 0 {
                let pointer = motion.pointer_at_index(0);
                out.push(WindowInput::Input(PlatformInput::MouseMove(
                    MouseMoveEvent {
                        position: point(px(pointer.x() / scale), px(pointer.y() / scale)),
                        pressed_button: None,
                        modifiers: Modifiers::none(),
                    },
                )));
            }
        }
        MotionAction::Scroll => {
            if motion.pointer_count() > 0 {
                let pointer = motion.pointer_at_index(0);
                let h = pointer.axis_value(Axis::Hscroll);
                let v = pointer.axis_value(Axis::Vscroll);
                out.push(WindowInput::Input(PlatformInput::Scroll(ScrollEvent {
                    position: point(px(pointer.x() / scale), px(pointer.y() / scale)),
                    // TODO(device): confirm the sign convention on hardware. A
                    // positive Android Vscroll means content should move down,
                    // which GPUI expresses as a negative Y delta.
                    delta: ScrollDelta::Pixels(point(px(-h / scale), px(-v / scale))),
                    modifiers: Modifiers::none(),
                    touch_phase: TouchPhase::Moved,
                    source: ScrollSource::Pointer,
                })));
            }
        }
        _ => {}
    }
    out
}

fn translate_pointer(
    motion: &MotionEvent<'_>,
    scale: f32,
    state: &mut InputState,
) -> Vec<WindowInput> {
    let mut out = Vec::new();
    if motion.pointer_count() == 0 {
        return out;
    }
    let pointer = motion.pointer_at_index(0);
    let position = point(px(pointer.x() / scale), px(pointer.y() / scale));
    state.mouse_position = position;

    let mut events = Vec::new();
    sync_modifiers(motion.meta_state(), state, &mut events);

    match motion.action() {
        MotionAction::HoverMove | MotionAction::Move | MotionAction::HoverEnter => {
            events.push(WindowInput::Input(PlatformInput::MouseMove(
                MouseMoveEvent {
                    position,
                    pressed_button: state.pressed_button,
                    modifiers: state.modifiers,
                },
            )));
        }
        MotionAction::HoverExit | MotionAction::Outside => {
            events.push(WindowInput::Input(PlatformInput::MouseExited(
                MouseExitEvent {
                    position,
                    pressed_button: state.pressed_button,
                    modifiers: state.modifiers,
                },
            )));
        }
        // Some mice report Down/Up rather than ButtonPress/ButtonRelease.
        MotionAction::Down | MotionAction::ButtonPress => {
            // AMotionEvent_getActionButton is API 33; button_state is older
            // and works on our API 31 target device.
            let button = mouse_button_from_state(motion.button_state())
                .or(state.pressed_button)
                .unwrap_or(MouseButton::Left);
            state.pressed_button = Some(button);
            events.push(WindowInput::Input(PlatformInput::MouseDown(
                MouseDownEvent {
                    button,
                    position,
                    modifiers: state.modifiers,
                    // Android's click-count API is JVM-only; GPUI's touch
                    // recognizers handle double taps on their own.
                    click_count: 1,
                    first_mouse: false,
                },
            )));
        }
        MotionAction::Up | MotionAction::ButtonRelease => {
            let button = state.pressed_button
                .or_else(|| mouse_button_from_state(motion.button_state()))
                .unwrap_or(MouseButton::Left);
            state.pressed_button = None;
            events.push(WindowInput::Input(PlatformInput::MouseUp(MouseUpEvent {
                button,
                position,
                modifiers: state.modifiers,
                click_count: 1,
            })));
        }
        MotionAction::Scroll => {
            let h = pointer.axis_value(Axis::Hscroll);
            let v = pointer.axis_value(Axis::Vscroll);
            events.push(WindowInput::Input(PlatformInput::Scroll(ScrollEvent {
                position,
                delta: ScrollDelta::Pixels(point(px(-h / scale), px(-v / scale))),
                modifiers: state.modifiers,
                touch_phase: TouchPhase::Moved,
                source: ScrollSource::Pointer,
            })));
        }
        _ => {}
    }

    out.append(&mut events);
    out
}

fn translate_key(
    key: &AndroidKeyEvent<'_>,
    platform: &AndroidPlatformInner,
    state: &mut InputState,
) -> Vec<WindowInput> {
    // Temporary diagnostics for keystroke lag: warns when one key's
    // translation costs more than a frame. Remove once the slow stage is
    // identified (see STATUS).
    let start = std::time::Instant::now();
    let mut out = Vec::new();
    let meta = key.meta_state();
    sync_modifiers(meta, state, &mut out);

    if keyboard::is_modifier_keycode(key.key_code()) {
        return out;
    }

    let typed = resolve_character(platform, key, state);
    let resolve_us = start.elapsed().as_micros();
    let Some(keystroke) = keyboard::keystroke_for(key.key_code(), meta, typed) else {
        // Printable-looking keys that resolve to nothing are the symptom of a
        // broken character map; name the keycode so logcat shows why.
        if matches!(key.action(), KeyAction::Down)
            && fallback_char(key.key_code(), meta).is_some()
        {
            log::warn!(
                "gpui_android: no character for keycode {:?} (meta {:#x}, device {})",
                key.key_code(),
                meta.0,
                key.device_id()
            );
        }
        return out;
    };

    // Hardware/gesture back is a navigation action, not text input.
    if keystroke.key == "back" {
        out.push(WindowInput::Back);
        return out;
    }

    match key.action() {
        KeyAction::Down => out.push(WindowInput::Input(PlatformInput::KeyDown(KeyDownEvent {
            keystroke,
            is_held: key.repeat_count() > 0,
            prefer_character_input: false,
        }))),
        KeyAction::Up => out.push(WindowInput::Input(PlatformInput::KeyUp(KeyUpEvent {
            keystroke,
        }))),
        // `Multiple` repeats are reported as Down events with repeat_count > 0.
        _ => {}
    }
    let total_us = start.elapsed().as_micros();
    if total_us > 25_000 {
        log::warn!(
            "gpui_android: slow key {:?} {:?}: translate {}us total (resolve {}us)",
            key.action(),
            key.key_code(),
            total_us,
            resolve_us
        );
    }
    out
}

fn translate_text_event(text: &TextInputState) -> Vec<WindowInput> {
    // `TextEvent` is only produced by the GameActivity backend, where the whole
    // text state is forwarded after every IME update. The NativeActivity backend
    // uses the Java `InputConnection` bridge instead (see `jni_bridge`), so this
    // path is intentionally conservative: a composing region is applied as a
    // mark, anything else is left for the next real edit.
    match text.compose_region {
        Some(span) => vec![WindowInput::Ime(ImeEvent::SetComposing {
            text: text.text.clone(),
            start: span.start as i32,
            end: span.end as i32,
        })],
        None => {
            log::debug!("gpui_android: ignoring whole-state TextEvent without composition");
            Vec::new()
        }
    }
}

fn sync_modifiers(meta: MetaState, state: &mut InputState, out: &mut Vec<WindowInput>) {
    let modifiers = keyboard::modifiers_from_meta(meta);
    let capslock = keyboard::capslock_from_meta(meta);
    if modifiers != state.modifiers || capslock != state.capslock {
        state.modifiers = modifiers;
        state.capslock = capslock;
        out.push(WindowInput::Input(PlatformInput::ModifiersChanged(
            ModifiersChangedEvent {
                modifiers,
                capslock,
            },
        )));
    }
}

fn resolve_character(
    platform: &AndroidPlatformInner,
    key: &AndroidKeyEvent<'_>,
    state: &mut InputState,
) -> Option<char> {
    // JNI round trip; acceptable for hardware key events, which are low rate on
    // a phone. A per-device cache could be added if external keyboard latency
    // ever matters.
    let mapped = platform
        .app
        .device_key_character_map(key.device_id())
        .ok()
        .and_then(|map| map.get(key.key_code(), key.meta_state()).ok());
    match mapped {
        Some(KeyMapChar::Unicode(character)) => match state.dead_accent.take() {
            Some(accent) => platform
                .app
                .device_key_character_map(key.device_id())
                .ok()?
                .get_dead_char(accent, character)
                .ok()
                .flatten(),
            None => Some(character),
        },
        Some(KeyMapChar::CombiningAccent(accent)) => {
            state.dead_accent = Some(accent);
            None
        }
        // The JNI KeyCharacterMap lookup can fail (injected keys report
        // device id -1, and some devices refuse the call). Fall back to a
        // fixed US map so ordinary typing still reaches the editor instead
        // of producing no keystroke at all.
        Some(KeyMapChar::None) | None => fallback_char(key.key_code(), key.meta_state()),
    }
}

/// US-layout characters for the alphanumeric and punctuation keys, used when
/// `KeyCharacterMap` gives no answer.
fn fallback_char(keycode: Keycode, meta: MetaState) -> Option<char> {
    let modifiers = keyboard::modifiers_from_meta(meta);
    let caps = keyboard::capslock_from_meta(meta).on;
    let shifted = modifiers.shift ^ caps;
    let letter = match keycode {
        Keycode::A => Some('a'),
        Keycode::B => Some('b'),
        Keycode::C => Some('c'),
        Keycode::D => Some('d'),
        Keycode::E => Some('e'),
        Keycode::F => Some('f'),
        Keycode::G => Some('g'),
        Keycode::H => Some('h'),
        Keycode::I => Some('i'),
        Keycode::J => Some('j'),
        Keycode::K => Some('k'),
        Keycode::L => Some('l'),
        Keycode::M => Some('m'),
        Keycode::N => Some('n'),
        Keycode::O => Some('o'),
        Keycode::P => Some('p'),
        Keycode::Q => Some('q'),
        Keycode::R => Some('r'),
        Keycode::S => Some('s'),
        Keycode::T => Some('t'),
        Keycode::U => Some('u'),
        Keycode::V => Some('v'),
        Keycode::W => Some('w'),
        Keycode::X => Some('x'),
        Keycode::Y => Some('y'),
        Keycode::Z => Some('z'),
        _ => None,
    };
    if let Some(letter) = letter {
        return Some(if modifiers.shift ^ caps {
            letter.to_ascii_uppercase()
        } else {
            letter
        });
    }
    let digit = match keycode {
        Keycode::Keycode0 => Some('0'),
        Keycode::Keycode1 => Some('1'),
        Keycode::Keycode2 => Some('2'),
        Keycode::Keycode3 => Some('3'),
        Keycode::Keycode4 => Some('4'),
        Keycode::Keycode5 => Some('5'),
        Keycode::Keycode6 => Some('6'),
        Keycode::Keycode7 => Some('7'),
        Keycode::Keycode8 => Some('8'),
        Keycode::Keycode9 => Some('9'),
        _ => None,
    };
    if let Some(digit) = digit {
        if shifted {
            const SHIFTED: [char; 10] = [')', '!', '@', '#', '$', '%', '^', '&', '*', '('];
            return Some(SHIFTED[digit as usize - '0' as usize]);
        }
        return Some(digit);
    }
    let plain = match keycode {
        Keycode::Space => Some(' '),
        Keycode::Tab => Some('\t'),
        Keycode::Enter => Some('\n'),
        Keycode::Minus => Some('-'),
        Keycode::Equals => Some('='),
        Keycode::LeftBracket => Some('['),
        Keycode::RightBracket => Some(']'),
        Keycode::Backslash => Some('\\'),
        Keycode::Semicolon => Some(';'),
        Keycode::Apostrophe => Some('\''),
        Keycode::Grave => Some('`'),
        Keycode::Comma => Some(','),
        Keycode::Period => Some('.'),
        Keycode::Slash => Some('/'),
        _ => None,
    }?;
    if !shifted {
        return Some(plain);
    }
    Some(match plain {
        '-' => '_',
        '=' => '+',
        '[' => '{',
        ']' => '}',
        '\\' => '|',
        ';' => ':',
        '\'' => '"',
        '`' => '~',
        ',' => '<',
        '.' => '>',
        '/' => '?',
        other => other,
    })
}

/// `AMotionEvent_getButtonState` bits, available on every supported API level.
/// `AMotionEvent_getActionButton` would be exact for ButtonPress/Release but is
/// API 33 and causes dlopen failure on Android 12.
fn mouse_button_from_state(state: ButtonState) -> Option<MouseButton> {
    if state.primary() { Some(MouseButton::Left) }
    else if state.secondary() { Some(MouseButton::Right) }
    else if state.teriary() { Some(MouseButton::Middle) }
    else if state.back() { Some(MouseButton::Navigate(NavigationDirection::Back)) }
    else if state.forward() { Some(MouseButton::Navigate(NavigationDirection::Forward)) }
    else { None }
}

fn mouse_button(button: Button) -> MouseButton {
    match button {
        Button::Primary | Button::StylusPrimary => MouseButton::Left,
        Button::Secondary | Button::StylusSecondary => MouseButton::Right,
        Button::Tertiary => MouseButton::Middle,
        Button::Back => MouseButton::Navigate(NavigationDirection::Back),
        Button::Forward => MouseButton::Navigate(NavigationDirection::Forward),
        // `Button` is non-exhaustive; unknown hardware buttons act as primary.
        _ => MouseButton::Left,
    }
}

/// Keycodes that should never be forwarded as text.
#[allow(dead_code)]
pub(crate) fn is_system_key(keycode: Keycode) -> bool {
    matches!(
        keycode,
        Keycode::VolumeUp
            | Keycode::VolumeDown
            | Keycode::VolumeMute
            | Keycode::Power
            | Keycode::Camera
            | Keycode::Home
            | Keycode::AppSwitch
    )
}
