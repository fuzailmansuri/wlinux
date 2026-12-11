//! `KeyboardEvent.code` → Linux evdev `KEY_*` codes: the same codes
//! crates/jni/src/keymap.rs produces for the same keys on Android.

/// The evdev code for a `KeyboardEvent.code`, or `None` for keys guests never
/// see (media keys, unidentified keys).
pub fn evdev(code: &str) -> Option<u32> {
    Some(match code {
        "Escape" => 1,
        "Digit1" => 2,
        "Digit2" => 3,
        "Digit3" => 4,
        "Digit4" => 5,
        "Digit5" => 6,
        "Digit6" => 7,
        "Digit7" => 8,
        "Digit8" => 9,
        "Digit9" => 10,
        "Digit0" => 11,
        "Minus" => 12,
        "Equal" => 13,
        "Backspace" => 14,
        "Tab" => 15,
        "KeyQ" => 16,
        "KeyW" => 17,
        "KeyE" => 18,
        "KeyR" => 19,
        "KeyT" => 20,
        "KeyY" => 21,
        "KeyU" => 22,
        "KeyI" => 23,
        "KeyO" => 24,
        "KeyP" => 25,
        "BracketLeft" => 26,
        "BracketRight" => 27,
        "Enter" => 28,
        "ControlLeft" => 29,
        "KeyA" => 30,
        "KeyS" => 31,
        "KeyD" => 32,
        "KeyF" => 33,
        "KeyG" => 34,
        "KeyH" => 35,
        "KeyJ" => 36,
        "KeyK" => 37,
        "KeyL" => 38,
        "Semicolon" => 39,
        "Quote" => 40,
        "Backquote" => 41,
        "ShiftLeft" => 42,
        "Backslash" => 43,
        "KeyZ" => 44,
        "KeyX" => 45,
        "KeyC" => 46,
        "KeyV" => 47,
        "KeyB" => 48,
        "KeyN" => 49,
        "KeyM" => 50,
        "Comma" => 51,
        "Period" => 52,
        "Slash" => 53,
        "ShiftRight" => 54,
        "NumpadMultiply" => 55,
        "AltLeft" => 56,
        "Space" => 57,
        "CapsLock" => 58,
        "F1" => 59,
        "F2" => 60,
        "F3" => 61,
        "F4" => 62,
        "F5" => 63,
        "F6" => 64,
        "F7" => 65,
        "F8" => 66,
        "F9" => 67,
        "F10" => 68,
        "NumLock" => 69,
        "ScrollLock" => 70,
        "Numpad7" => 71,
        "Numpad8" => 72,
        "Numpad9" => 73,
        "NumpadSubtract" => 74,
        "Numpad4" => 75,
        "Numpad5" => 76,
        "Numpad6" => 77,
        "NumpadAdd" => 78,
        "Numpad1" => 79,
        "Numpad2" => 80,
        "Numpad3" => 81,
        "Numpad0" => 82,
        "NumpadDecimal" => 83,
        "IntlBackslash" => 86,
        "F11" => 87,
        "F12" => 88,
        "NumpadEnter" => 96,
        "ControlRight" => 97,
        "NumpadDivide" => 98,
        "PrintScreen" => 99,
        "AltRight" => 100,
        "Home" => 102,
        "ArrowUp" => 103,
        "PageUp" => 104,
        "ArrowLeft" => 105,
        "ArrowRight" => 106,
        "End" => 107,
        "ArrowDown" => 108,
        "PageDown" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "NumpadEqual" => 117,
        "Pause" => 119,
        "NumpadComma" => 121,
        "MetaLeft" => 125,
        "MetaRight" => 126,
        // Android sends KEYCODE_MENU for this key, which crates/jni maps to KEY_MENU.
        "ContextMenu" => 139,
        "NumpadParenLeft" => 179,
        "NumpadParenRight" => 180,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::evdev;

    #[test]
    fn letters_digits_and_editing_keys() {
        assert_eq!(evdev("KeyA"), Some(30));
        assert_eq!(evdev("KeyZ"), Some(44));
        assert_eq!(evdev("Digit0"), Some(11));
        assert_eq!(evdev("Digit1"), Some(2));
        assert_eq!(evdev("Enter"), Some(28));
        assert_eq!(evdev("Backspace"), Some(14));
        assert_eq!(evdev("Escape"), Some(1));
        assert_eq!(evdev("ArrowUp"), Some(103));
        assert_eq!(evdev("F11"), Some(87));
        assert_eq!(evdev("NumpadEnter"), Some(96));
        assert_eq!(evdev("ControlLeft"), Some(29));
        assert_eq!(evdev("Unidentified"), None);
        assert_eq!(evdev("keya"), None);
        assert_eq!(evdev(""), None);
    }

    /// Letters follow the US QWERTY rows of evdev, like Android's table.
    #[test]
    fn letters_follow_the_qwerty_rows() {
        for (first, row) in [(16, "QWERTYUIOP"), (30, "ASDFGHJKL"), (44, "ZXCVBNM")] {
            for (i, c) in row.chars().enumerate() {
                assert_eq!(evdev(&format!("Key{c}")), Some(first + i as u32), "Key{c}");
            }
        }
    }
}
