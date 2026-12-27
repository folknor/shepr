//! Recording and source discovery adapted from rost's private
//! roest-dictation/src/pulse.rs and pulse/ (MIT, see `reference/voice/NOTICE-roest.txt`).
//! Use inline data over the local socket. Stream notifications interrupt
//! this press. Only a new press may start a new recording.

use std::fmt;

use crate::limits::SERVER_LIMIT;

use wire::Reader;

mod connection;
mod device;
mod discover;
mod dispatch;
mod interrupt;
mod record;
mod wire;

pub(crate) use connection::Connection;
pub(crate) use device::{Device, DeviceName, Target};
pub(crate) use interrupt::Interrupt;
pub(crate) use record::Recording;

// NoSuchEntity is also used for missing devices.
macro_rules! refusals {
    ($($name:ident = $code:literal => $meaning:literal),* $(,)?) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Refusal {
            $($name,)*
            Other(u32),
        }

        impl Refusal {
            fn from_code(code: u32) -> Self {
                match code {
                    $($code => Self::$name,)*
                    other => Self::Other(other),
                }
            }

            fn details(self) -> (u32, &'static str) {
                match self {
                    $(Self::$name => ($code, $meaning),)*
                    Self::Other(code) => (code, "see the error codes of PulseAudio"),
                }
            }
        }

    };
}

refusals! {
    AccessDenied = 1 => "access denied",
    InvalidArgument = 3 => "invalid argument",
    NoSuchEntity = 5 => "no such device",
    ConnectionRefused = 6 => "connection refused",
    Timeout = 8 => "timeout",
    BadState = 15 => "bad state",
    TooLarge = 18 => "too large",
    NotSupported = 19 => "not supported",
    Busy = 26 => "device busy",
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (code, meaning) = self.details();
        write!(f, "The sound server refused: {meaning} ({code})")
    }
}

impl std::error::Error for Refusal {}

fn refusal(body: &[u8]) -> anyhow::Error {
    match Reader(body).only_u32() {
        Ok(code) => Refusal::from_code(code).into(),
        Err(error) => error,
    }
}

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
mod tests;

#[cfg(test)]
#[test]
fn refusal_codes_round_trip() {
    for code in [1, 3, 5, 6, 8, 15, 18, 19, 26, 999] {
        assert_eq!(Refusal::from_code(code).details().0, code);
    }
}
