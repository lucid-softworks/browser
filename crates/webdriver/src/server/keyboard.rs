//! WebDriver key values and input-source state for Perform and Release Actions.
use engine::{KeyAction, KeyInput};

#[derive(Default)]
pub(super) struct Keyboard {
    // Keep press order across sources for the reverse-order cancel list.
    held: Vec<(String, String)>,
}

impl Keyboard {
    pub(super) fn dispatch(
        &mut self,
        engine: &mut engine::Engine,
        source: &str,
        value: &str,
        action: KeyAction,
    ) {
        let index = self
            .held
            .iter()
            .position(|(id, key)| id == source && key == value);
        match (action, index) {
            (KeyAction::Down, None) => self.held.push((source.to_owned(), value.to_owned())),
            (KeyAction::Up, Some(i)) => {
                self.held.remove(i);
            }
            (KeyAction::Up, None) => return,
            _ => {}
        }
        self.send(
            engine,
            value,
            action,
            index.is_some() && action == KeyAction::Down,
        );
    }

    pub(super) fn release(&mut self, engine: &mut engine::Engine) {
        while let Some((_, value)) = self.held.pop() {
            self.send(engine, &value, KeyAction::Up, false);
        }
    }

    pub(super) fn modifiers(&self) -> KeyInput {
        let held =
            |left: &str, right: &str| self.held.iter().any(|(_, key)| key == left || key == right);
        let shift = held("\u{e008}", "\u{e050}");
        KeyInput {
            shift,
            ctrl: held("\u{e009}", "\u{e051}"),
            alt: held("\u{e00a}", "\u{e052}"),
            meta: held("\u{e03d}", "\u{e053}"),
            ..Default::default()
        }
    }
    fn send(&self, engine: &mut engine::Engine, value: &str, action: KeyAction, repeat: bool) {
        let mut input = self.modifiers();
        let (key, code, location) = key_description(value, input.shift);
        input.action = action;
        input.location = location;
        input.repeat = repeat;
        engine.dispatch_key_input(&key, &code, input);
    }
}

// The WebDriver private-use values distinguish keys that produce the same
// text on the main keyboard and the number pad.
fn key_description(value: &str, shift: bool) -> (String, String, u8) {
    let (key, code, location) = match value {
        "\u{e000}" => ("Unidentified", "", 0),
        "\u{e001}" => ("Cancel", "", 0),
        "\u{e002}" => ("Help", "Help", 0),
        "\u{e003}" => ("Backspace", "Backspace", 0),
        "\u{e004}" => ("Tab", "Tab", 0),
        "\u{e005}" => ("Clear", "", 0),
        "\u{e006}" => ("Enter", "Enter", 0),
        "\u{e007}" => ("Enter", "NumpadEnter", 1),
        "\u{e008}" => ("Shift", "ShiftLeft", 1),
        "\u{e009}" => ("Control", "ControlLeft", 1),
        "\u{e00a}" => ("Alt", "AltLeft", 1),
        "\u{e00b}" => ("Pause", "Pause", 0),
        "\u{e00c}" => ("Escape", "Escape", 0),
        "\u{e00d}" | " " => (" ", "Space", 0),
        "\u{e00e}" => ("PageUp", "PageUp", 0),
        "\u{e00f}" => ("PageDown", "PageDown", 0),
        "\u{e010}" => ("End", "End", 0),
        "\u{e011}" => ("Home", "Home", 0),
        "\u{e012}" => ("ArrowLeft", "ArrowLeft", 0),
        "\u{e013}" => ("ArrowUp", "ArrowUp", 0),
        "\u{e014}" => ("ArrowRight", "ArrowRight", 0),
        "\u{e015}" => ("ArrowDown", "ArrowDown", 0),
        "\u{e016}" => ("Insert", "Insert", 0),
        "\u{e017}" => ("Delete", "Delete", 0),
        "\u{e018}" => (";", "", 0),
        "\u{e019}" => ("=", "NumpadEqual", 3),
        "\u{e024}" => ("*", "NumpadMultiply", 3),
        "\u{e025}" => ("+", "NumpadAdd", 3),
        "\u{e026}" => (",", "NumpadComma", 3),
        "\u{e027}" => ("-", "NumpadSubtract", 3),
        "\u{e028}" => (".", "NumpadDecimal", 3),
        "\u{e029}" => ("/", "NumpadDivide", 3),
        "\u{e03d}" => ("Meta", "MetaLeft", 1),
        "\u{e040}" => ("ZenkakuHankaku", "", 0),
        "\u{e050}" => ("Shift", "ShiftRight", 2),
        "\u{e051}" => ("Control", "ControlRight", 2),
        "\u{e052}" => ("Alt", "AltRight", 2),
        "\u{e053}" => ("Meta", "MetaRight", 2),
        "\u{e054}" => ("PageUp", "Numpad9", 3),
        "\u{e055}" => ("PageDown", "Numpad3", 3),
        "\u{e056}" => ("End", "Numpad1", 3),
        "\u{e057}" => ("Home", "Numpad7", 3),
        "\u{e058}" => ("ArrowLeft", "Numpad4", 3),
        "\u{e059}" => ("ArrowUp", "Numpad8", 3),
        "\u{e05a}" => ("ArrowRight", "Numpad6", 3),
        "\u{e05b}" => ("ArrowDown", "Numpad2", 3),
        "\u{e05c}" => ("Insert", "Numpad0", 3),
        "\u{e05d}" => ("Delete", "NumpadDecimal", 3),
        _ => {
            let mut chars = value.chars();
            let Some(ch) = chars.next().filter(|_| chars.next().is_none()) else {
                return (value.to_owned(), String::new(), 0);
            };
            match ch {
                '\u{e01a}'..='\u{e023}' => {
                    let n = ch as u32 - 0xe01a;
                    return (n.to_string(), format!("Numpad{n}"), 3);
                }
                '\u{e031}'..='\u{e03c}' => {
                    let name = format!("F{}", ch as u32 - 0xe030);
                    return (name.clone(), name, 0);
                }
                'a'..='z' | 'A'..='Z' => {
                    let upper = ch.to_ascii_uppercase();
                    return (
                        (if shift { upper } else { ch }).to_string(),
                        format!("Key{upper}"),
                        0,
                    );
                }
                _ => {}
            }
            for (plain, shifted, code) in [
                ('1', '!', "Digit1"),
                ('2', '@', "Digit2"),
                ('3', '#', "Digit3"),
                ('4', '$', "Digit4"),
                ('5', '%', "Digit5"),
                ('6', '^', "Digit6"),
                ('7', '&', "Digit7"),
                ('8', '*', "Digit8"),
                ('9', '(', "Digit9"),
                ('0', ')', "Digit0"),
                ('-', '_', "Minus"),
                ('=', '+', "Equal"),
                ('`', '~', "Backquote"),
                ('[', '{', "BracketLeft"),
                (']', '}', "BracketRight"),
                ('\\', '|', "Backslash"),
                (';', ':', "Semicolon"),
                ('\'', '"', "Quote"),
                (',', '<', "Comma"),
                ('.', '>', "Period"),
                ('/', '?', "Slash"),
            ] {
                if ch == plain || ch == shifted {
                    return (
                        (if shift { shifted } else { ch }).to_string(),
                        code.to_owned(),
                        0,
                    );
                }
            }
            (value, "", 0)
        }
    };
    (key.to_owned(), code.to_owned(), location)
}

#[cfg(test)]
mod tests {
    use crate::server::{dispatch, new_session, with_session, Sessions};
    use std::sync::Mutex;

    #[test]
    fn keyboard_ticks_repeat_and_release_across_commands() {
        let sessions = Mutex::new(Sessions::default());
        let result = new_session(r#"{"capabilities":{}}"#, &sessions)
            .ok()
            .unwrap();
        let id = result.get("sessionId").unwrap().as_str().unwrap();
        let path = format!("/session/{id}/actions");
        let eval = |script| {
            with_session(id, &sessions, |s| Ok(s.engine.console_eval(script)))
                .ok()
                .unwrap()
        };
        eval(
            r#"
            var input = document.createElement("input");
            document.body.appendChild(input);
            input.focus();
            var log = [];
            for (var type of ["keydown", "keypress", "keyup"]) {
                input.addEventListener(type, function(e) {
                    log.push([e.type, e.key, e.code, e.location, +e.shiftKey, +e.repeat].join('/'));
                });
            }
        "#,
        );
        let post = |data| dispatch("POST", &path, data, &sessions);
        let invalid = post(
            r#"{"actions":[{"type":"key","id":"a","actions":[
            {"type":"keyDown","value":"z"},{"type":"keyUp","value":"xy"}]}]}"#,
        )
        .err()
        .unwrap();
        assert_eq!(invalid.code, "invalid argument");
        assert_eq!(eval("log.length"), "0");
        assert!(post(r#"{"actions":[
            {"type":"key","id":"letters","actions":[{"type":"pause"},{"type":"keyDown","value":"a"}]},
            {"type":"key","id":"mods","actions":[{"type":"keyDown","value":"\ue050"}]}
        ]}"#).is_ok());
        assert!(post(
            r#"{"actions":[
            {"type":"key","id":"other","actions":[{"type":"keyUp","value":"a"}]},
            {"type":"key","id":"letters","actions":[{"type":"keyDown","value":"a"}]}
        ]}"#
        )
        .is_ok());
        for _ in 0..2 {
            assert!(dispatch("DELETE", &path, "", &sessions).is_ok());
        }
        assert_eq!(
            eval("log.join(',')"),
            concat!(
                "keydown/Shift/ShiftRight/2/1/0,",
                "keydown/A/KeyA/0/1/0,keypress/A/KeyA/0/1/0,",
                "keydown/A/KeyA/0/1/1,keypress/A/KeyA/0/1/1,",
                "keyup/A/KeyA/0/1/0,keyup/Shift/ShiftRight/2/0/0"
            )
        );
        assert!(post(
            r#"{"actions":[{"type":"key","id":"letters","actions":[
            {"type":"keyDown","value":"😄"},{"type":"keyUp","value":"😄"},
            {"type":"keyDown","value":"a"},{"type":"keyUp","value":"a"}
        ]}]}"#
        )
        .is_ok());
        assert_eq!(eval("input.value"), "AA😄a");
    }
}
