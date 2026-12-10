//! The inputtest wire format: raw C structs in host byte order, from
//! `xf86-input-inputtest-protocol.h` (xorg-server 21.1, protocol 1.1).
//! Sizes and offsets were measured with a C program compiled against the
//! installed header on x86_64; the tests pin them.

pub const VERSION_MAJOR: u16 = 1;
pub const VERSION_MINOR: u16 = 1;

/// `XF86IT_MAX_VALUATORS`.
pub const MAX_VALUATORS: usize = 64;

/// `enum xf86ITEventType`.
pub mod event_type {
    pub const CLIENT_VERSION: u32 = 0;
    pub const WAIT_FOR_SYNC: u32 = 1;
    pub const MOTION: u32 = 2;
    pub const PROXIMITY: u32 = 3;
    pub const BUTTON: u32 = 4;
    pub const KEY: u32 = 5;
    pub const TOUCH: u32 = 6;
    pub const GESTURE_PINCH: u32 = 7;
    pub const GESTURE_SWIPE: u32 = 8;
}

/// `enum xf86ITResponseType`.
pub mod response_type {
    pub const SERVER_VERSION: u32 = 0;
    pub const SYNC_FINISHED: u32 = 1;
}

pub const HEADER_SIZE: usize = 8;
/// `sizeof(xf86ITValuatorData)`: `has_unaccelerated` 0, `mask` 4,
/// `valuators` 16, `unaccelerated` 528.
pub const VALUATOR_DATA_SIZE: usize = 1040;
const VALUATORS_AT: usize = 16;
const UNACCELERATED_AT: usize = 528;
/// `xf86ITEventMotion`: `is_absolute` 8, `valuators` 16.
pub const MOTION_SIZE: usize = 1056;
/// `xf86ITEventButton`: `is_absolute` 8, `button` 12, `is_press` 16,
/// `valuators` 24.
pub const BUTTON_SIZE: usize = 1064;
/// `xf86ITEventKey`: `key_code` 8, `is_press` 12.
pub const KEY_SIZE: usize = 16;
/// `xf86ITEventClientVersion`: `major` 8, `minor` 10.
pub const CLIENT_VERSION_SIZE: usize = 12;
pub const WAIT_FOR_SYNC_SIZE: usize = 8;
pub const PROXIMITY_SIZE: usize = 1056;
pub const TOUCH_SIZE: usize = 1056;
pub const GESTURE_PINCH_SIZE: usize = 64;
pub const GESTURE_SWIPE_SIZE: usize = 48;
/// `xf86ITResponseServerVersion`: `major` 8, `minor` 10.
pub const SERVER_VERSION_SIZE: usize = 12;
pub const SYNC_FINISHED_SIZE: usize = 8;

/// The driver's read buffer: a longer message is a protocol error
/// (`EVENT_BUFFER_SIZE`, `xf86-input-inputtest.c:56,869`).
pub const MAX_MESSAGE: usize = 4096;

/// `xf86ITValuatorData`: the axes whose mask bit is set.
#[derive(Debug, Clone, PartialEq)]
pub struct Valuators {
    pub has_unaccelerated: bool,
    pub mask: [u8; MAX_VALUATORS / 8],
    pub valuators: [f64; MAX_VALUATORS],
    pub unaccelerated: [f64; MAX_VALUATORS],
}

impl Valuators {
    #[must_use]
    pub fn is_set(&self, axis: usize) -> bool {
        axis < MAX_VALUATORS && self.mask[axis / 8] & (1 << (axis % 8)) != 0
    }

    /// The axes set at or above `from`.
    #[must_use]
    pub fn any_set_from(&self, from: usize) -> bool {
        (from..MAX_VALUATORS).any(|axis| self.is_set(axis))
    }

    fn decode(bytes: &[u8]) -> Self {
        let f64_at = |at: usize| f64::from_ne_bytes(bytes[at..at + 8].try_into().unwrap());
        Self {
            has_unaccelerated: u32_at(bytes, 0) != 0,
            mask: bytes[4..12].try_into().unwrap(),
            valuators: std::array::from_fn(|i| f64_at(VALUATORS_AT + 8 * i)),
            unaccelerated: std::array::from_fn(|i| f64_at(UNACCELERATED_AT + 8 * i)),
        }
    }
}

/// One client → server message.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    ClientVersion {
        major: u16,
        minor: u16,
    },
    WaitForSync,
    Motion {
        is_absolute: bool,
        valuators: Box<Valuators>,
    },
    Button {
        is_absolute: bool,
        button: i32,
        is_press: bool,
        valuators: Box<Valuators>,
    },
    Key {
        key_code: i32,
        is_press: bool,
    },
    /// Proximity, touch or a gesture: well-formed, not mapped.
    Unmapped(u32),
}

/// A message the driver tears the connection down for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    TooLong(u32),
    BadLength { kind: u32, length: u32 },
}

impl std::error::Error for WireError {}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooLong(length) => write!(f, "message too long: {length} bytes"),
            Self::BadLength { kind, length } => {
                write!(f, "message type {kind} with length {length}")
            }
        }
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn i32_at(bytes: &[u8], at: usize) -> i32 {
    i32::from_ne_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_ne_bytes(bytes[at..at + 2].try_into().unwrap())
}

fn expected_size(kind: u32) -> Option<usize> {
    use event_type::{
        BUTTON, CLIENT_VERSION, GESTURE_PINCH, GESTURE_SWIPE, KEY, MOTION, PROXIMITY, TOUCH,
        WAIT_FOR_SYNC,
    };
    Some(match kind {
        CLIENT_VERSION => CLIENT_VERSION_SIZE,
        WAIT_FOR_SYNC => WAIT_FOR_SYNC_SIZE,
        MOTION => MOTION_SIZE,
        PROXIMITY => PROXIMITY_SIZE,
        BUTTON => BUTTON_SIZE,
        KEY => KEY_SIZE,
        TOUCH => TOUCH_SIZE,
        GESTURE_PINCH => GESTURE_PINCH_SIZE,
        GESTURE_SWIPE => GESTURE_SWIPE_SIZE,
        _ => return None,
    })
}

/// The first message in `buf` and its length, or `None` until it is
/// complete. An unknown type is skipped as `None` event with its length,
/// as the driver does (`read_input_from_connection`).
///
/// # Errors
///
/// A message the driver refuses.
pub fn decode(buf: &[u8]) -> Result<Option<(Option<Event>, usize)>, WireError> {
    if buf.len() < HEADER_SIZE {
        return Ok(None);
    }
    let length = u32_at(buf, 0);
    let kind = u32_at(buf, 4);
    let len = length as usize;
    if len >= MAX_MESSAGE {
        return Err(WireError::TooLong(length));
    }
    if len < HEADER_SIZE {
        return Err(WireError::BadLength { kind, length });
    }
    if buf.len() < len {
        return Ok(None);
    }
    let Some(expected) = expected_size(kind) else {
        return Ok(Some((None, len)));
    };
    if len != expected {
        return Err(WireError::BadLength { kind, length });
    }
    let m = &buf[..len];
    let event = match kind {
        event_type::CLIENT_VERSION => Event::ClientVersion {
            major: u16_at(m, 8),
            minor: u16_at(m, 10),
        },
        event_type::WAIT_FOR_SYNC => Event::WaitForSync,
        event_type::MOTION => Event::Motion {
            is_absolute: u32_at(m, 8) != 0,
            valuators: Box::new(Valuators::decode(&m[16..16 + VALUATOR_DATA_SIZE])),
        },
        event_type::BUTTON => Event::Button {
            is_absolute: i32_at(m, 8) != 0,
            button: i32_at(m, 12),
            is_press: u32_at(m, 16) != 0,
            valuators: Box::new(Valuators::decode(&m[24..24 + VALUATOR_DATA_SIZE])),
        },
        event_type::KEY => Event::Key {
            key_code: i32_at(m, 8),
            is_press: u32_at(m, 12) != 0,
        },
        other => Event::Unmapped(other),
    };
    Ok(Some((Some(event), len)))
}

/// `xf86ITResponseServerVersion` for this protocol.
#[must_use]
pub fn server_version() -> [u8; SERVER_VERSION_SIZE] {
    let mut out = [0u8; SERVER_VERSION_SIZE];
    out[0..4].copy_from_slice(&(SERVER_VERSION_SIZE as u32).to_ne_bytes());
    out[4..8].copy_from_slice(&response_type::SERVER_VERSION.to_ne_bytes());
    out[8..10].copy_from_slice(&VERSION_MAJOR.to_ne_bytes());
    out[10..12].copy_from_slice(&VERSION_MINOR.to_ne_bytes());
    out
}

/// `xf86ITResponseSyncFinished`.
#[must_use]
pub fn sync_finished() -> [u8; SYNC_FINISHED_SIZE] {
    let mut out = [0u8; SYNC_FINISHED_SIZE];
    out[0..4].copy_from_slice(&(SYNC_FINISHED_SIZE as u32).to_ne_bytes());
    out[4..8].copy_from_slice(&response_type::SYNC_FINISHED.to_ne_bytes());
    out
}

/// Test and client side: encode a message as XIT's `DriverConnection` does.
#[cfg(test)]
pub mod encode {
    use super::{
        BUTTON_SIZE, CLIENT_VERSION_SIZE, KEY_SIZE, MOTION_SIZE, UNACCELERATED_AT, VALUATORS_AT,
        WAIT_FOR_SYNC_SIZE, event_type,
    };

    fn header(out: &mut [u8], kind: u32) {
        let len = out.len() as u32;
        out[0..4].copy_from_slice(&len.to_ne_bytes());
        out[4..8].copy_from_slice(&kind.to_ne_bytes());
    }

    fn valuators(out: &mut [u8], axes: &[(usize, f64, Option<f64>)]) {
        let unaccelerated = axes.iter().any(|(_, _, u)| u.is_some());
        out[0..4].copy_from_slice(&u32::from(unaccelerated).to_ne_bytes());
        for &(axis, value, unaccel) in axes {
            out[4 + axis / 8] |= 1 << (axis % 8);
            let at = VALUATORS_AT + 8 * axis;
            out[at..at + 8].copy_from_slice(&value.to_ne_bytes());
            let at = UNACCELERATED_AT + 8 * axis;
            out[at..at + 8].copy_from_slice(&unaccel.unwrap_or(0.0).to_ne_bytes());
        }
    }

    pub fn client_version(major: u16, minor: u16) -> Vec<u8> {
        let mut out = vec![0u8; CLIENT_VERSION_SIZE];
        header(&mut out, event_type::CLIENT_VERSION);
        out[8..10].copy_from_slice(&major.to_ne_bytes());
        out[10..12].copy_from_slice(&minor.to_ne_bytes());
        out
    }

    pub fn wait_for_sync() -> Vec<u8> {
        let mut out = vec![0u8; WAIT_FOR_SYNC_SIZE];
        header(&mut out, event_type::WAIT_FOR_SYNC);
        out
    }

    pub fn motion(is_absolute: bool, axes: &[(usize, f64, Option<f64>)]) -> Vec<u8> {
        let mut out = vec![0u8; MOTION_SIZE];
        header(&mut out, event_type::MOTION);
        out[8..12].copy_from_slice(&u32::from(is_absolute).to_ne_bytes());
        valuators(&mut out[16..], axes);
        out
    }

    pub fn button(button: i32, is_press: bool) -> Vec<u8> {
        let mut out = vec![0u8; BUTTON_SIZE];
        header(&mut out, event_type::BUTTON);
        out[12..16].copy_from_slice(&button.to_ne_bytes());
        out[16..20].copy_from_slice(&u32::from(is_press).to_ne_bytes());
        out
    }

    pub fn key(key_code: i32, is_press: bool) -> Vec<u8> {
        let mut out = vec![0u8; KEY_SIZE];
        header(&mut out, event_type::KEY);
        out[8..12].copy_from_slice(&key_code.to_ne_bytes());
        out[12..16].copy_from_slice(&u32::from(is_press).to_ne_bytes());
        out
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BUTTON_SIZE, CLIENT_VERSION_SIZE, Event, GESTURE_PINCH_SIZE, GESTURE_SWIPE_SIZE, KEY_SIZE,
        MOTION_SIZE, PROXIMITY_SIZE, SERVER_VERSION_SIZE, SYNC_FINISHED_SIZE, TOUCH_SIZE,
        UNACCELERATED_AT, VALUATOR_DATA_SIZE, VALUATORS_AT, WAIT_FOR_SYNC_SIZE, WireError, decode,
        encode, event_type, response_type, server_version, sync_finished, u16_at, u32_at,
    };

    /// Ground truth: `sizeof`/`offsetof` printed by a C program built
    /// against `/usr/include/xorg/xf86-input-inputtest-protocol.h`
    /// (identical to `../xserver/hw/xfree86/drivers/inputtest/`).
    #[test]
    fn sizes_match_the_c_header() {
        assert_eq!(VALUATOR_DATA_SIZE, 4 + 8 + 4 + 8 * 64 + 8 * 64);
        assert_eq!((VALUATORS_AT, UNACCELERATED_AT), (16, 528));
        assert_eq!(MOTION_SIZE, 1056);
        assert_eq!(BUTTON_SIZE, 1064);
        assert_eq!(KEY_SIZE, 16);
        assert_eq!(CLIENT_VERSION_SIZE, 12);
        assert_eq!(WAIT_FOR_SYNC_SIZE, 8);
        assert_eq!((PROXIMITY_SIZE, TOUCH_SIZE), (1056, 1056));
        assert_eq!((GESTURE_PINCH_SIZE, GESTURE_SWIPE_SIZE), (64, 48));
        assert_eq!((SERVER_VERSION_SIZE, SYNC_FINISHED_SIZE), (12, 8));
    }

    #[test]
    fn responses_are_laid_out_as_the_header_says() {
        let version = server_version();
        assert_eq!(u32_at(&version, 0), 12);
        assert_eq!(u32_at(&version, 4), response_type::SERVER_VERSION);
        assert_eq!((u16_at(&version, 8), u16_at(&version, 10)), (1, 1));
        let sync = sync_finished();
        assert_eq!((u32_at(&sync, 0), u32_at(&sync, 4)), (8, 1));
    }

    #[test]
    fn decodes_each_mapped_message() {
        let one = |bytes: Vec<u8>| {
            let (event, len) = decode(&bytes).unwrap().unwrap();
            assert_eq!(len, bytes.len());
            event.unwrap()
        };
        assert_eq!(
            one(encode::client_version(1, 1)),
            Event::ClientVersion { major: 1, minor: 1 }
        );
        assert_eq!(one(encode::wait_for_sync()), Event::WaitForSync);
        let Event::Motion {
            is_absolute,
            valuators,
        } = one(encode::motion(
            false,
            &[(0, 1.5, Some(1.0)), (1, -2.0, Some(-3.0))],
        ))
        else {
            panic!()
        };
        assert!(!is_absolute);
        assert!(valuators.has_unaccelerated && valuators.is_set(0) && valuators.is_set(1));
        assert!(!valuators.is_set(2) && !valuators.any_set_from(2));
        assert_eq!(valuators.valuators[..2], [1.5, -2.0]);
        assert_eq!(valuators.unaccelerated[..2], [1.0, -3.0]);
        assert_eq!(
            one(encode::key(38, true)),
            Event::Key {
                key_code: 38,
                is_press: true
            }
        );
        let Event::Button {
            button, is_press, ..
        } = one(encode::button(3, false))
        else {
            panic!()
        };
        assert_eq!((button, is_press), (3, false));
    }

    #[test]
    fn waits_for_a_whole_message() {
        let bytes = encode::motion(false, &[]);
        assert_eq!(decode(&bytes[..7]), Ok(None));
        assert_eq!(decode(&bytes[..MOTION_SIZE - 1]), Ok(None));
    }

    #[test]
    fn refuses_what_the_driver_refuses() {
        let mut bytes = encode::key(10, true);
        bytes[0..4].copy_from_slice(&20u32.to_ne_bytes());
        bytes.resize(20, 0);
        assert_eq!(
            decode(&bytes),
            Err(WireError::BadLength {
                kind: event_type::KEY,
                length: 20
            })
        );
        bytes[0..4].copy_from_slice(&4096u32.to_ne_bytes());
        assert_eq!(decode(&bytes), Err(WireError::TooLong(4096)));
    }

    #[test]
    fn skips_an_unknown_type() {
        let mut bytes = vec![0u8; 12];
        bytes[0..4].copy_from_slice(&12u32.to_ne_bytes());
        bytes[4..8].copy_from_slice(&99u32.to_ne_bytes());
        assert_eq!(decode(&bytes), Ok(Some((None, 12))));
    }
}
