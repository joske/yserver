use crate::access::{AccessMode, RequestOpcodes, ResourceKind, SelectionKind};

pub(super) fn filter_selection(is_root: bool, kind: SelectionKind, mask: u64) -> Option<u64> {
    use crate::xinput::{
        XI1_DEVICE_PRESENCE_CLASS, XI2_DEVICE_CHANGED_MASK, XI2_HIERARCHY_CHANGED_MASK,
    };
    const CORE_REDIRECT: u64 = 0x0010_0000 | 0x0004_0000;
    const CORE_ROOT: u64 = 0x0040_0000 | 0x0002_0000;
    const XI2_ROOT: u64 =
        XI2_DEVICE_CHANGED_MASK as u64 | XI2_HIERARCHY_CHANGED_MASK as u64 | (1 << 17);
    match kind {
        SelectionKind::Core if mask & CORE_REDIRECT != 0 => None,
        SelectionKind::Core if is_root => Some(mask & CORE_ROOT),
        SelectionKind::Xi2 if is_root => Some(mask & XI2_ROOT),
        SelectionKind::Xi1Class(class) if is_root && class == XI1_DEVICE_PRESENCE_CLASS => {
            Some(mask)
        }
        SelectionKind::Randr if is_root => Some(mask),
        SelectionKind::Core
        | SelectionKind::Xi2
        | SelectionKind::Xi1Class(_)
        | SelectionKind::Randr
        | SelectionKind::Shape => Some(0),
    }
}

pub(super) fn root_mode(request: RequestOpcodes) -> Option<AccessMode> {
    use crate::nested::{
        RANDR_MAJOR_OPCODE as RANDR, SHAPE_MAJOR_OPCODE as SHAPE, SYNC_MAJOR_OPCODE as SYNC,
        XFIXES_MAJOR_OPCODE as XFIXES, XI2_MAJOR_OPCODE as XI, XINERAMA_MAJOR_OPCODE as XINERAMA,
    };
    use yserver_protocol::x11::{randr as rr, shape, sync, xfixes, xinerama};
    match (request.major, request.minor) {
        // CreateWindow, ReparentWindow
        (1 | 7, 0) => Some(AccessMode::ADD),
        // DestroyWindow
        (4, 0) => Some(AccessMode::REMOVE),
        // ChangeWindowAttributes; XI SelectExtensionEvent, XISelectEvents
        (2, 0)
        | (RANDR, rr::RR_SELECT_INPUT)
        | (XI, 6 | 46)
        | (SHAPE, shape::SELECT_INPUT) => Some(AccessMode::RECEIVE),
        // GetWindowAttributes, GetGeometry, QueryPointer, TranslateCoordinates,
        // CreatePixmap, CreateGC, CreateColormap, ListInstalledColormaps, QueryBestSize
        (3 | 14 | 38 | 40 | 53 | 55 | 78 | 83 | 97, 0)
        | (
            RANDR,
            rr::RR_GET_SCREEN_INFO
            | rr::RR_GET_SCREEN_SIZE_RANGE
            | rr::RR_GET_SCREEN_RESOURCES
            | rr::RR_GET_SCREEN_RESOURCES_CURRENT
            | rr::RR_GET_OUTPUT_PRIMARY
            | rr::RR_GET_PROVIDERS
            | rr::RR_GET_MONITORS,
        )
        // RENDER QueryFilters
        | (133, 29)
        // XIQueryPointer, XIGetSelectedEvents
        | (XI, 40 | 60)
        | (XFIXES, xfixes::SELECT_SELECTION_INPUT)
        | (SYNC, sync::CREATE_FENCE)
        | (
            XINERAMA,
            xinerama::GET_STATE | xinerama::GET_SCREEN_COUNT | xinerama::GET_SCREEN_SIZE,
        ) => Some(AccessMode::GET_ATTR),
        // QueryTree
        (15, 0) => Some(AccessMode::LIST),
        // ChangeProperty, DeleteProperty
        (18 | 19, 0) => Some(AccessMode::SET_PROP),
        // GetProperty
        (20, 0) => Some(AccessMode::GET_PROP),
        // ListProperties
        (21, 0) => Some(AccessMode::LIST_PROP),
        _ => None,
    }
}

pub(super) fn server_mode(kind: ResourceKind) -> Option<AccessMode> {
    match kind {
        ResourceKind::Colormap => {
            Some(AccessMode::USE | AccessMode::READ | AccessMode::ADD | AccessMode::REMOVE)
        }
        ResourceKind::RandrOutput
        | ResourceKind::RandrCrtc
        | ResourceKind::RandrMode
        | ResourceKind::RandrProvider => Some(AccessMode::READ | AccessMode::GET_ATTR),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        access::{
            AccessContext, AccessPolicy, Admission, CredentialId, CredentialSource, Decision,
            DenyError, ResourceTarget, Trust,
        },
        core_loop::auth::AuthTransport,
        nested::EXTENSIONS,
        peer::PeerIdentity,
        security::{SecurityPolicy, VISIBLE_EXTENSIONS},
        server::ServerState,
    };
    use yserver_protocol::x11::{self, ClientId, ResourceId};

    #[test]
    fn root_modes_match_the_table() {
        let expected: &[(u8, u8, AccessMode)] = &[
            (1, 0, AccessMode::ADD),
            (2, 0, AccessMode::RECEIVE),
            (3, 0, AccessMode::GET_ATTR),
            (4, 0, AccessMode::REMOVE),
            (7, 0, AccessMode::ADD),
            (14, 0, AccessMode::GET_ATTR),
            (15, 0, AccessMode::LIST),
            (18, 0, AccessMode::SET_PROP),
            (19, 0, AccessMode::SET_PROP),
            (20, 0, AccessMode::GET_PROP),
            (21, 0, AccessMode::LIST_PROP),
            (38, 0, AccessMode::GET_ATTR),
            (40, 0, AccessMode::GET_ATTR),
            (53, 0, AccessMode::GET_ATTR),
            (55, 0, AccessMode::GET_ATTR),
            (78, 0, AccessMode::GET_ATTR),
            (83, 0, AccessMode::GET_ATTR),
            (97, 0, AccessMode::GET_ATTR),
            // RANDR
            (128, 4, AccessMode::RECEIVE),
            (128, 5, AccessMode::GET_ATTR),
            (128, 6, AccessMode::GET_ATTR),
            (128, 8, AccessMode::GET_ATTR),
            (128, 25, AccessMode::GET_ATTR),
            (128, 31, AccessMode::GET_ATTR),
            (128, 32, AccessMode::GET_ATTR),
            (128, 42, AccessMode::GET_ATTR),
            // RENDER
            (133, 29, AccessMode::GET_ATTR),
            // XInputExtension
            (137, 6, AccessMode::RECEIVE),
            (137, 40, AccessMode::GET_ATTR),
            (137, 46, AccessMode::RECEIVE),
            (137, 60, AccessMode::GET_ATTR),
            // XFIXES
            (140, 2, AccessMode::GET_ATTR),
            // SHAPE
            (141, 6, AccessMode::RECEIVE),
            // SYNC
            (142, 14, AccessMode::GET_ATTR),
            // XINERAMA
            (151, 1, AccessMode::GET_ATTR),
            (151, 2, AccessMode::GET_ATTR),
            (151, 3, AccessMode::GET_ATTR),
        ];
        let mut actual = Vec::new();
        for major in (1u8..=119).chain(std::iter::once(127)) {
            if let Some(mode) = root_mode(RequestOpcodes { major, minor: 0 }) {
                actual.push((major, 0, mode));
            }
        }
        let mut visible_majors: Vec<u8> = EXTENSIONS
            .iter()
            .filter(|e| VISIBLE_EXTENSIONS.contains(&e.name))
            .map(|e| e.major_opcode)
            .collect();
        visible_majors.sort_unstable();
        for major in visible_majors {
            for minor in 0u8..=61 {
                if let Some(mode) = root_mode(RequestOpcodes { major, minor }) {
                    actual.push((major, minor, mode));
                }
            }
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn server_objects_match_the_table() {
        use ResourceKind as K;
        let cmap = Some(AccessMode::USE | AccessMode::READ | AccessMode::ADD | AccessMode::REMOVE);
        let rr = Some(AccessMode::READ | AccessMode::GET_ATTR);
        for (kind, want) in [
            (K::Window, None),
            (K::Pixmap, None),
            (K::Gc, None),
            (K::Font, None),
            (K::Cursor, None),
            (K::Colormap, cmap),
            (K::Picture, None),
            (K::GlyphSet, None),
            (K::Region, None),
            (K::PointerBarrier, None),
            (K::SyncCounter, None),
            (K::SyncAlarm, None),
            (K::SyncFence, None),
            (K::Damage, None),
            (K::PresentEventSelection, None),
            (K::ShmSegment, None),
            (K::GlxContext, None),
            (K::GlxDrawable, None),
            (K::Dri3Syncobj, None),
            (K::RecordContext, None),
            (K::RandrOutput, rr),
            (K::RandrCrtc, rr),
            (K::RandrMode, rr),
            (K::RandrProvider, rr),
        ] {
            assert_eq!(server_mode(kind), want, "{kind:?}");
        }

        let mut state = ServerState::new();
        let (u_win, t_win) = (ResourceId(0x20_0001), ResourceId(0x10_0001));
        for (owner, window) in [(ClientId(2), u_win), (ClientId(1), t_win)] {
            let request = x11::CreateWindowRequest {
                depth: 24,
                window,
                parent: crate::resources::ROOT_WINDOW,
                width: 1,
                height: 1,
                class: 1,
                visual: crate::resources::ROOT_VISUAL,
                ..Default::default()
            };
            state.resources.create_window(owner, request);
        }
        let ctx = AccessContext::new(&state, None);
        let policy = SecurityPolicy::new();
        let u = ClientId(2);
        let peer = PeerIdentity {
            transport: AuthTransport::Unix,
            addr: None,
            cred: None,
        };
        let adm = Admission::Cookie {
            credential: CredentialId::from_counter(1),
            source: CredentialSource::Generated {
                trust: Trust::Untrusted,
            },
        };
        policy.client_connected(&ctx, u, &peer, &adm);
        let unowned = ResourceTarget {
            id: ResourceId(0x500_0001),
            kind: K::Pixmap,
            creation: None,
            owner: None,
        };
        assert!(matches!(
            policy.resource(&ctx, u, &unowned, AccessMode::READ),
            Decision::Deny(_)
        ));
        // The recorded owner decides, not whoever has the XID now; RECEIVE needs a
        // selection request.
        let root_cmap = crate::resources::ROOT_COLORMAP;
        for (id, kind, owner, mode, ok) in [
            (u_win, K::Window, Some(ClientId(1)), AccessMode::READ, false),
            (t_win, K::Window, Some(u), AccessMode::READ, true),
            (t_win, K::Window, None, AccessMode::RECEIVE, false),
            (root_cmap, K::Colormap, None, AccessMode::USE, true),
            (root_cmap, K::Colormap, None, AccessMode::WRITE, false),
        ] {
            let target = ResourceTarget {
                id,
                kind,
                creation: None,
                owner,
            };
            let got = policy.resource(&ctx, u, &target, mode);
            assert_eq!(got == Decision::Allow, ok, "{id:?} {owner:?} {mode:?}");
        }
        // Today's requests check an object of the client first, so no handler shows this.
        for (target, ok) in [(u, true), (ClientId(1), false)] {
            let got = policy.client(&ctx, u, target, AccessMode::GET_ATTR);
            assert_eq!(got == Decision::Allow, ok, "{target:?}");
        }
        for (id, ok) in [
            (x11::sync::SERVERTIME_COUNTER, true),
            (x11::sync::IDLETIME_COUNTER, false),
            (x11::sync::IDLETIME_DEVICE_VCP, false),
            (x11::sync::IDLETIME_DEVICE_VCK, false),
        ] {
            let t = ResourceTarget {
                id: ResourceId(id),
                kind: K::SyncCounter,
                creation: None,
                owner: None,
            };
            let deny = Decision::Deny(DenyError {
                code: x11::error::BAD_ACCESS,
                value: id,
            });
            let want = if ok { Decision::Allow } else { deny };
            assert_eq!(
                policy.resource(&ctx, u, &t, AccessMode::READ),
                want,
                "0x{id:x} R"
            );
            assert_eq!(
                policy.resource(&ctx, u, &t, AccessMode::WRITE),
                deny,
                "0x{id:x} W"
            );
        }
    }
}
