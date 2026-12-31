//! What a sidebar says about an account. The terminal and the native window share these
//! rules, so an account means the same in both.
use super::master::{distinguish, duration};
use super::{Account, reply_age};
use shepr_protocol::usage::{Health, Scope, Window};

/// One limit of an account with current figures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Figure {
    /// Percent left, `None` when unknown or when the window has elapsed.
    pub left: Option<u8>,
    /// Tells several limits of one account apart. Empty when there is nothing to tell apart.
    pub tag: String,
    /// How long ago a Claude reply reported it.
    pub age: Option<String>,
    /// Time to the reset: `145h`, `29m`, `due` or `?`.
    pub reset: String,
    /// The same time in minutes, `None` when unknown.
    pub minutes: Option<u64>,
}

impl Figure {
    /// Running out.
    pub fn low(&self) -> bool {
        self.left
            .is_some_and(|left| left <= crate::limits::USAGE_LOW_PERCENT)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Never empty.
    Figures(Vec<Figure>),
    /// A verified account without current figures, and why.
    Reason(String),
    /// Nothing worth a row, such as a machine without that login.
    Nothing,
}

/// What the owner has to do about a login that stopped working. `None` for a health that
/// is not a broken login. The token helper runs only once the saved login is missing or
/// expired, so signing in is the remedy for its failure too.
pub fn login_problem(health: Health) -> Option<&'static str> {
    Some(match health {
        Health::Expired | Health::Rejected | Health::LoggedOut | Health::ClaudeHelperFailed => {
            "sign in"
        }
        Health::Denied => "denied",
        Health::Unreadable => "unreadable",
        Health::InvalidFile => "bad login",
        _ => return None,
    })
}

fn tag(window: &Window) -> String {
    let scope = match window.scope {
        Scope::Main => "",
        Scope::Gemini => "Gem",
        Scope::ThirdParty => "3p",
        Scope::Opus => "Opus",
        Scope::Fable => "Fable",
        Scope::Sonnet => "Sonnet",
        Scope::Other => "other",
    };
    let period = match window.seconds {
        Some(604_800) => "week".to_owned(),
        Some(s) => duration(s),
        _ => String::new(),
    };
    format!("{scope} {period}").trim().to_owned()
}

impl Account {
    pub fn compact_label(&self) -> String {
        // Each additional sample represents one distinct machine. A host
        // can also have several login warnings in hosts.
        let count = self.other_samples.len() + 1;
        if count > 1 {
            format!("{} ({count} hosts)", self.label)
        } else {
            self.label.clone()
        }
    }

    /// The machine warnings are separate: an account can have figures from one machine and
    /// a broken login on another.
    pub fn standing(&self) -> Standing {
        let reading = &self.reading;
        let active = reading.windows.iter().filter(|w| !w.inactive).count();
        let verified = reading.identity.is_some();
        match reading.health {
            // Windows outlive a failure, so only a current reading may show its figures.
            Health::Current if active == 0 && !reading.windows.is_empty() => Standing::Nothing,
            Health::Current if active > 0 => Standing::Figures(
                reading
                    .windows
                    .iter()
                    .enumerate()
                    .filter(|(_, window)| !window.inactive)
                    .map(|(index, window)| {
                        let several =
                            active > 1 || window.scope != Scope::Main || window.reply_at.is_some();
                        Figure {
                            left: window.left(reading.minute),
                            tag: if several {
                                distinguish(reading, index, tag(window))
                            } else {
                                String::new()
                            },
                            age: reply_age(window, reading.minute),
                            minutes: window.remaining_minutes(reading.minute),
                            reset: match window.remaining_minutes(reading.minute) {
                                None => "?".to_owned(),
                                Some(0) => "due".to_owned(),
                                Some(m) if m < 60 => format!("{m}m"),
                                Some(m) => format!("{}h", m / 60),
                            },
                        }
                    })
                    .collect(),
            ),
            Health::Current if verified => Standing::Reason("no limits reported".into()),
            Health::Pending if verified => Standing::Reason("checking".into()),
            // The warning says it, unless another machine still reports the account.
            health if login_problem(health).is_some() => {
                if verified && self.hosts.iter().any(|(_, h)| *h == Health::Current) {
                    Standing::Reason("updating".into())
                } else {
                    Standing::Nothing
                }
            }
            Health::Current
            | Health::Pending
            | Health::Missing
            | Health::InstallAgy
            | Health::AwaitingReply
            | Health::ApiKey
            | Health::MissingProfileScope => Standing::Nothing,
            health if verified => Standing::Reason(health.message()),
            _ => Standing::Nothing,
        }
    }

    /// Whether a sidebar shows this account at all.
    pub fn listed(&self) -> bool {
        self.hosts.iter().any(|(_, h)| login_problem(*h).is_some())
            || self.standing() != Standing::Nothing
    }
}
