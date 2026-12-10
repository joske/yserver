//! The `-config` subset xorg-integration-tests writes
//! (`tests/common/xorg-conf.cpp`): its `InputDevice` sections with
//! `Driver "inputtest"`. Every other section is ignored.

use std::path::PathBuf;

/// The device kinds with a tested mapping (spec Part 4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceKind {
    /// `DeviceType "Pointer"`: relative motion and buttons.
    Pointer,
    /// `DeviceType "Keyboard"`.
    Keyboard,
}

/// One inputtest device to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSpec {
    /// The `Identifier`, which is the XI device name.
    pub identifier: String,
    pub kind: DeviceKind,
    pub socket_path: PathBuf,
    /// `Option "Floating"`: created detached from the masters.
    pub floating: bool,
}

/// A device the config asks for that is not created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsupported {
    pub identifier: String,
    pub reason: String,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Config {
    pub devices: Vec<DeviceSpec>,
    pub unsupported: Vec<Unsupported>,
}

/// Read `text`. Never fails: what it cannot map is [`Unsupported`].
#[must_use]
pub fn parse(text: &str) -> Config {
    let mut config = Config::default();
    let mut section: Option<(String, Vec<Vec<String>>)> = None;
    for line in text.lines() {
        let tokens = tokenize(line);
        let Some(keyword) = tokens.first() else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("Section") {
            let name = tokens.get(1).cloned().unwrap_or_default();
            section = Some((name, Vec::new()));
        } else if keyword.eq_ignore_ascii_case("EndSection") {
            if let Some((name, entries)) = section.take()
                && name.eq_ignore_ascii_case("InputDevice")
            {
                input_device(&entries, &mut config);
            }
        } else if let Some((_, entries)) = section.as_mut() {
            entries.push(tokens);
        }
    }
    config
}

/// One `InputDevice` section's entries.
fn input_device(entries: &[Vec<String>], config: &mut Config) {
    let mut identifier = None;
    let mut driver = None;
    let mut device_type = None;
    let mut socket_path = None;
    let mut floating = false;
    let mut problems = Vec::new();
    for entry in entries {
        let value = entry.get(1).cloned();
        match entry[0].to_ascii_lowercase().as_str() {
            "identifier" => identifier = value,
            "driver" => driver = value,
            "option" => {
                let Some(name) = value else {
                    problems.push("Option without a name".to_owned());
                    continue;
                };
                let option_value = entry.get(2);
                match option_key(&name).as_str() {
                    "devicetype" => device_type = option_value.cloned(),
                    "socketpath" => socket_path = option_value.map(PathBuf::from),
                    "corepointer" | "corekeyboard" => {}
                    "floating" => floating = option_value.is_none_or(|v| is_true(v)),
                    _ => problems.push(format!("option \"{name}\"")),
                }
            }
            _ => problems.push(format!("entry \"{}\"", entry[0])),
        }
    }
    let identifier = identifier.unwrap_or_default();
    let mut refuse = |reason: String| {
        config.unsupported.push(Unsupported {
            identifier: identifier.clone(),
            reason,
        });
    };
    match driver.as_deref() {
        Some("inputtest") => {}
        Some(other) => return refuse(format!("driver \"{other}\"")),
        None => return refuse("no Driver".to_owned()),
    }
    let kind = match device_type.as_deref() {
        Some("Pointer") => DeviceKind::Pointer,
        Some("Keyboard") => DeviceKind::Keyboard,
        Some(other) => return refuse(format!("DeviceType \"{other}\"")),
        None => return refuse("no DeviceType".to_owned()),
    };
    if !problems.is_empty() {
        return refuse(problems.join(", "));
    }
    let Some(socket_path) = socket_path else {
        return refuse("no SocketPath".to_owned());
    };
    config.devices.push(DeviceSpec {
        identifier,
        kind,
        socket_path,
        floating,
    });
}

/// An option name as Xorg compares it (`xf86NameCmp`): case, `_` and
/// spaces do not count.
fn option_key(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '_' && *c != ' ')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Xorg's boolean option words (`xf86getBoolValue`).
fn is_true(value: &str) -> bool {
    matches!(
        value.to_ascii_lowercase().as_str(),
        "1" | "on" | "true" | "yes"
    )
}

/// The words of one line: bare or double-quoted, up to a `#` outside
/// quotes.
fn tokenize(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '#' {
            break;
        } else if c == '"' {
            chars.next();
            tokens.push(chars.by_ref().take_while(|&c| c != '"').collect());
        } else {
            let mut word = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_whitespace() || c == '"' || c == '#' {
                    break;
                }
                word.push(c);
                chars.next();
            }
            tokens.push(word);
        }
    }
    tokens
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{DeviceKind, DeviceSpec, Unsupported, parse};

    /// The head `xorg-conf.cpp` writes for every test, as XIT generated it
    /// for `PointerGrabTest.ImplicitGrabRawEvents` against Xorg.
    const HEAD: &str = r#"Section "ServerLayout"
    Identifier "Dummy layout"
    Option "AutoAddDevices" "off"
    Screen 0 "dummy screen" 0 0
    InputDevice "--device--"
    InputDevice "--device-kbd--"
EndSection

Section "ServerFlags"
     Option "Log" "flush"
EndSection

Section "Device"
    Identifier "dummy"
    Driver "dummy"

EndSection

Section "Screen"
    Identifier "dummy screen"
    Device "dummy"
EndSection
"#;

    fn device(identifier: &str, lines: &str) -> String {
        format!(
            "\nSection \"InputDevice\"\n    Identifier \"{identifier}\"\n    Driver \"inputtest\"\n{lines}\nEndSection\n"
        )
    }

    #[test]
    fn implicit_grab_raw_events_config() {
        let text = format!(
            "{HEAD}{}{}",
            device(
                "--device--",
                "Option \"CorePointer\" \"on\"\n\nOption \"DeviceType\" \"Pointer\"\nOption \"SocketPath\" \"/tmp/xit.5GmaYS/xit_events_socket_1_0\"\n"
            ),
            device(
                "--device-kbd--",
                "Option \"CoreKeyboard\" \"on\"\n\nOption \"DeviceType\" \"Keyboard\"\nOption \"SocketPath\" \"/tmp/xit.5GmaYS/xit_events_socket_2_1\"\n"
            ),
        );
        let config = parse(&text);
        assert_eq!(config.unsupported, []);
        assert_eq!(
            config.devices,
            [
                DeviceSpec {
                    identifier: "--device--".into(),
                    kind: DeviceKind::Pointer,
                    socket_path: PathBuf::from("/tmp/xit.5GmaYS/xit_events_socket_1_0"),
                    floating: false,
                },
                DeviceSpec {
                    identifier: "--device-kbd--".into(),
                    kind: DeviceKind::Keyboard,
                    socket_path: PathBuf::from("/tmp/xit.5GmaYS/xit_events_socket_2_1"),
                    floating: false,
                },
            ]
        );
    }

    #[test]
    fn floating_slave_config() {
        let text = format!(
            "{HEAD}{}",
            device(
                "--device--",
                "Option \"Floating\" \"on\"\n\nOption \"DeviceType\" \"Pointer\"\nOption \"SocketPath\" \"/tmp/x/s4\"\n"
            ),
        );
        let config = parse(&text);
        assert!(config.devices[0].floating);
    }

    #[test]
    fn unmapped_types_and_options_are_unsupported() {
        let text = format!(
            "{HEAD}{}{}{}",
            device(
                "abs",
                "Option \"DeviceType\" \"PointerAbsolute\"\nOption \"SocketPath\" \"/tmp/x/a\"\n"
            ),
            device(
                "btn",
                "Option \"PointerButtonCount\" \"12\"\nOption \"DeviceType\" \"Pointer\"\nOption \"SocketPath\" \"/tmp/x/b\"\n"
            ),
            device(
                "kbd",
                "Option \"xkb_layout\" \"de\"\nOption \"DeviceType\" \"Keyboard\"\nOption \"SocketPath\" \"/tmp/x/k\"\n"
            ),
        );
        let config = parse(&text);
        assert_eq!(config.devices, []);
        assert_eq!(
            config.unsupported,
            [
                Unsupported {
                    identifier: "abs".into(),
                    reason: "DeviceType \"PointerAbsolute\"".into()
                },
                Unsupported {
                    identifier: "btn".into(),
                    reason: "option \"PointerButtonCount\"".into()
                },
                Unsupported {
                    identifier: "kbd".into(),
                    reason: "option \"xkb_layout\"".into()
                },
            ]
        );
    }

    #[test]
    fn option_names_compare_like_xorg() {
        let text = device(
            "p",
            "Option \"device_type\" \"Pointer\"\nOption \"Socket Path\" \"/tmp/x/p\"\nOption \"COREPOINTER\"\n",
        );
        let config = parse(&text);
        assert_eq!(config.unsupported, []);
        assert_eq!(config.devices[0].kind, DeviceKind::Pointer);
    }

    #[test]
    fn another_driver_is_unsupported() {
        let text =
            "Section \"InputDevice\"\n Identifier \"e\" # evdev\n Driver \"evdev\"\nEndSection\n";
        assert_eq!(
            parse(text).unsupported,
            [Unsupported {
                identifier: "e".into(),
                reason: "driver \"evdev\"".into()
            }]
        );
    }
}
