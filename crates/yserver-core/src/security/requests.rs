/// Request classification for an untrusted client.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Class {
    Own,
    Static,
    Denied,
    DeniedWithStatus,
}

/// Extensions visible to an untrusted client; all others are hidden.
pub(crate) const VISIBLE_EXTENSIONS: [&str; 14] = [
    "Generic Event Extension",
    "BIG-REQUESTS",
    "XC-MISC",
    "RENDER",
    "SHAPE",
    "XFIXES",
    "SYNC",
    "XKEYBOARD",
    "XInputExtension",
    "RANDR",
    "XINERAMA",
    "GLX",
    "Present",
    "Composite",
];

/// Classify a core (`minor` ignored) or extension request. Default-deny.
#[must_use]
pub(crate) const fn classify(major: u8, minor: u8) -> Class {
    match major {
        1..=119 | 127 => match major {
            16 | 17 | 49 | 50 | 52 | 97 | 98 | 99 | 101 | 106 | 108 | 117 | 119 | 127 => {
                Class::Static
            }
            36 => Class::DeniedWithStatus,
            51 | 81 | 82 | 100 | 102 | 105 | 107 | 109 | 110 | 111 | 113 | 115 | 116 | 118 => {
                Class::Denied
            }
            _ => Class::Own,
        },
        // Generic Event Extension
        138 => match minor {
            0 => Class::Static,
            _ => Class::Denied,
        },
        // BIG-REQUESTS
        135 => match minor {
            0 => Class::Own,
            _ => Class::Denied,
        },
        // XC-MISC
        152 => match minor {
            0 => Class::Static,
            1 | 2 => Class::Own,
            _ => Class::Denied,
        },
        // RENDER
        133 => match minor {
            0..=2 | 29 => Class::Static,
            4..=8 | 10..=13 | 17..=20 | 22..=28 | 30..=36 => Class::Own,
            _ => Class::Denied,
        },
        // SHAPE
        141 => match minor {
            0 => Class::Static,
            1..=8 => Class::Own,
            _ => Class::Denied,
        },
        // XFIXES
        140 => match minor {
            0 => Class::Static,
            1 | 2 | 5..=24 | 28 | 33 | 34 => Class::Own,
            _ => Class::Denied,
        },
        // SYNC
        142 => match minor {
            0 | 1 => Class::Static,
            2..=19 => Class::Own,
            _ => Class::Denied,
        },
        // XKEYBOARD
        136 => match minor {
            0 | 6 | 8 | 10 | 13 | 17 | 19 | 22 => Class::Static,
            1 | 3 | 4 | 12 | 15 | 21 | 24 => Class::Own,
            _ => Class::Denied,
        },
        // XInputExtension
        137 => match minor {
            1 | 2 | 24 | 26 | 28 | 34 | 36 | 47 | 56 => Class::Static,
            3
            | 4
            | 6..=10
            | 14
            | 16
            | 18..=22
            | 30..=32
            | 39..=42
            | 44..=46
            | 48..=55
            | 59
            | 60 => Class::Own,
            5 | 11 | 12 | 13 | 27 | 29 | 33 | 35 => Class::DeniedWithStatus,
            _ => Class::Denied,
        },
        // RANDR
        128 => match minor {
            0 | 5 | 6 | 9 | 20 | 22 | 23 | 25 | 27 | 28 | 31..=33 | 42 => Class::Static,
            4 | 8 | 10 | 11 | 15 | 36 | 37 | 41 => Class::Own,
            2 | 21 | 29 => Class::DeniedWithStatus,
            _ => Class::Denied,
        },
        // XINERAMA
        151 => match minor {
            0 | 4 | 5 => Class::Static,
            1..=3 => Class::Own,
            _ => Class::Denied,
        },
        // GLX
        148 => match minor {
            7 | 14 | 18 | 19 | 21 => Class::Static,
            1..=6 | 8..=13 | 15..=17 | 20 | 22..=35 => Class::Own,
            _ => Class::Denied,
        },
        // Present
        145 => match minor {
            0 => Class::Static,
            1..=4 => Class::Own,
            _ => Class::Denied,
        },
        // Composite
        144 => match minor {
            0 => Class::Static,
            1..=6 => Class::Own,
            _ => Class::Denied,
        },
        _ => Class::Denied,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nested::EXTENSIONS;

    #[test]
    fn classification_covers_every_request() {
        assert_eq!(VISIBLE_EXTENSIONS.len(), 14);
        for (i, name) in VISIBLE_EXTENSIONS.iter().enumerate() {
            assert!(
                EXTENSIONS.iter().any(|e| e.name == *name),
                "visible extension {name:?} is not registered"
            );
            assert!(
                !VISIBLE_EXTENSIONS[..i].contains(name),
                "duplicate visible extension {name:?}"
            );
        }
        let hidden: Vec<&str> = EXTENSIONS
            .iter()
            .filter(|e| !VISIBLE_EXTENSIONS.contains(&e.name))
            .map(|e| e.name)
            .collect();
        let expected_hidden = if EXTENSIONS.iter().any(|e| e.name == "SECURITY") {
            10
        } else {
            9
        };
        assert_eq!(hidden.len(), expected_hidden, "hidden={hidden:?}");

        let visible_majors: Vec<u8> = EXTENSIONS
            .iter()
            .filter(|e| VISIBLE_EXTENSIONS.contains(&e.name))
            .map(|e| e.major_opcode)
            .collect();
        for major in 0u8..=255 {
            if matches!(major, 1..=119 | 127) || visible_majors.contains(&major) {
                continue;
            }
            for minor in [0, 1, 255] {
                assert_eq!(
                    classify(major, minor),
                    Class::Denied,
                    "major {major} minor {minor}"
                );
            }
        }
        for &major in &visible_majors {
            assert_eq!(
                classify(major, 255),
                Class::Denied,
                "major {major} minor 255"
            );
        }
        assert_eq!(classify(136, 2), Class::Denied, "XKB minor 2");
    }

    #[test]
    fn denied_list_matches_the_spec() {
        // Every member of the spec's "Denied" list, plus "Denied with a status".
        let spec_denied: &[(&str, u8, u8, Class)] = &[
            // Core
            ("GrabServer", 36, 0, Class::DeniedWithStatus),
            ("SetFontPath", 51, 0, Class::Denied),
            ("InstallColormap", 81, 0, Class::Denied),
            ("UninstallColormap", 82, 0, Class::Denied),
            ("ChangeKeyboardMapping", 100, 0, Class::Denied),
            ("ChangeKeyboardControl", 102, 0, Class::Denied),
            ("ChangePointerControl", 105, 0, Class::Denied),
            ("SetScreenSaver", 107, 0, Class::Denied),
            ("ChangeHosts", 109, 0, Class::Denied),
            ("ListHosts", 110, 0, Class::Denied),
            ("SetAccessControl", 111, 0, Class::Denied),
            ("KillClient", 113, 0, Class::Denied),
            ("ForceScreenSaver", 115, 0, Class::Denied),
            ("SetPointerMapping", 116, 0, Class::Denied),
            ("SetModifierMapping", 118, 0, Class::Denied),
            // RANDR (128)
            ("SetScreenConfig", 128, 2, Class::DeniedWithStatus),
            ("SetScreenSize", 128, 7, Class::Denied),
            ("ConfigureOutputProperty", 128, 12, Class::Denied),
            ("ChangeOutputProperty", 128, 13, Class::Denied),
            ("DeleteOutputProperty", 128, 14, Class::Denied),
            ("CreateMode", 128, 16, Class::Denied),
            ("DestroyMode", 128, 17, Class::Denied),
            ("AddOutputMode", 128, 18, Class::Denied),
            ("DeleteOutputMode", 128, 19, Class::Denied),
            ("SetCrtcConfig", 128, 21, Class::DeniedWithStatus),
            ("SetCrtcGamma", 128, 24, Class::Denied),
            ("SetCrtcTransform", 128, 26, Class::Denied),
            ("SetPanning", 128, 29, Class::DeniedWithStatus),
            ("SetOutputPrimary", 128, 30, Class::Denied),
            ("SetProviderOffloadSink", 128, 34, Class::Denied),
            ("SetProviderOutputSource", 128, 35, Class::Denied),
            ("ConfigureProviderProperty", 128, 38, Class::Denied),
            ("ChangeProviderProperty", 128, 39, Class::Denied),
            ("DeleteProviderProperty", 128, 40, Class::Denied),
            ("SetMonitor", 128, 43, Class::Denied),
            ("DeleteMonitor", 128, 44, Class::Denied),
            ("CreateLease", 128, 45, Class::Denied),
            ("FreeLease", 128, 46, Class::Denied),
            // XKEYBOARD (136)
            ("LatchLockState", 136, 5, Class::Denied),
            ("SetControls", 136, 7, Class::Denied),
            ("SetMap", 136, 9, Class::Denied),
            ("SetCompatMap", 136, 11, Class::Denied),
            ("SetIndicatorMap", 136, 14, Class::Denied),
            ("SetNamedIndicator", 136, 16, Class::Denied),
            ("SetNames", 136, 18, Class::Denied),
            ("SetGeometry", 136, 20, Class::Denied),
            ("GetKbdByName", 136, 23, Class::Denied),
            ("SetDeviceInfo", 136, 25, Class::Denied),
            ("SetDebuggingFlags", 136, 101, Class::Denied),
            // XInputExtension (137)
            ("SetDeviceMode", 137, 5, Class::DeniedWithStatus),
            ("ChangeKeyboardDevice", 137, 11, Class::DeniedWithStatus),
            ("ChangePointerDevice", 137, 12, Class::DeniedWithStatus),
            ("GrabDevice", 137, 13, Class::DeniedWithStatus),
            ("GrabDeviceKey", 137, 15, Class::Denied),
            ("GrabDeviceButton", 137, 17, Class::Denied),
            ("ChangeFeedbackControl", 137, 23, Class::Denied),
            ("ChangeDeviceKeyMapping", 137, 25, Class::Denied),
            ("SetDeviceModifierMapping", 137, 27, Class::DeniedWithStatus),
            ("SetDeviceButtonMapping", 137, 29, Class::DeniedWithStatus),
            ("SetDeviceValuators", 137, 33, Class::DeniedWithStatus),
            ("ChangeDeviceControl", 137, 35, Class::DeniedWithStatus),
            ("ChangeDeviceProperty", 137, 37, Class::Denied),
            ("DeleteDeviceProperty", 137, 38, Class::Denied),
            ("XIChangeHierarchy", 137, 43, Class::Denied),
            ("XIChangeProperty", 137, 57, Class::Denied),
            ("XIDeleteProperty", 137, 58, Class::Denied),
            ("XIBarrierReleasePointer", 137, 61, Class::Denied),
            // XFIXES (140)
            ("SelectCursorInput", 140, 3, Class::Denied),
            ("GetCursorImage", 140, 4, Class::Denied),
            ("GetCursorImageAndName", 140, 25, Class::Denied),
            ("ChangeCursor", 140, 26, Class::Denied),
            ("ChangeCursorByName", 140, 27, Class::Denied),
            ("HideCursor", 140, 29, Class::Denied),
            ("ShowCursor", 140, 30, Class::Denied),
            ("CreatePointerBarrier", 140, 31, Class::Denied),
            ("DeletePointerBarrier", 140, 32, Class::Denied),
            // Composite (144)
            ("GetOverlayWindow", 144, 7, Class::Denied),
            ("ReleaseOverlayWindow", 144, 8, Class::Denied),
            // Present (145)
            ("PixmapSynced", 145, 5, Class::Denied),
        ];
        for &(name, major, minor, want) in spec_denied {
            assert_eq!(classify(major, minor), want, "{name} ({major}, {minor})");
        }

        let core_denied: Vec<u8> = (1..=119)
            .chain(std::iter::once(127))
            .filter(|&op| matches!(classify(op, 0), Class::Denied | Class::DeniedWithStatus))
            .collect();
        let mut expected_core: Vec<u8> = spec_denied
            .iter()
            .filter(|(_, major, minor, _)| *minor == 0 && *major < 128)
            .map(|(_, major, _, _)| *major)
            .collect();
        expected_core.sort_unstable();
        assert_eq!(core_denied, expected_core, "core denied set");

        // (name, major, last_assigned_minor, unassigned_or_legacy_minors)
        let extensions: &[(&str, u8, u8, &[u8])] = &[
            ("Generic Event Extension", 138, 0, &[]),
            ("BIG-REQUESTS", 135, 0, &[]),
            ("XC-MISC", 152, 2, &[]),
            ("RENDER", 133, 36, &[3, 9, 14, 15, 16, 21]),
            ("SHAPE", 141, 8, &[]),
            ("XFIXES", 140, 34, &[]),
            ("SYNC", 142, 19, &[]),
            ("XKEYBOARD", 136, 25, &[2]),
            ("XInputExtension", 137, 61, &[0]),
            ("RANDR", 128, 46, &[1, 3]),
            ("XINERAMA", 151, 5, &[]),
            ("GLX", 148, 35, &[0]),
            ("Present", 145, 5, &[]),
            ("Composite", 144, 8, &[]),
        ];
        for &(name, major, last, extra) in extensions {
            let actual: Vec<u8> = (0..=last)
                .filter(|&m| matches!(classify(major, m), Class::Denied | Class::DeniedWithStatus))
                .collect();
            let mut expected: Vec<u8> = spec_denied
                .iter()
                .filter(|(_, maj, min, _)| *maj == major && *min <= last)
                .map(|(_, _, min, _)| *min)
                .chain(extra.iter().copied())
                .collect();
            expected.sort_unstable();
            assert_eq!(actual, expected, "{name} ({major}) denied minors");
        }
    }
}
