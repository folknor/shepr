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
        shepr_protocol::usage::low(self.left)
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

/// A remedy marks an actionable host warning, even without a verified identity.
pub struct Report {
    pub badge: &'static str,
    pub remedy: Option<&'static str>,
    pub message: String,
}

pub fn report(health: Health) -> Report {
    let (badge, remedy, message) = match health {
        Health::Current => ("Current", None, ""),
        Health::Pending => ("Checking", None, "checking usage"),
        Health::Missing => ("Signed out", None, "no login file - sign in"),
        Health::LoggedOut => ("Signed out", Some("sign in"), "signed out - sign in"),
        Health::Expired => ("Expired", Some("sign in"), "expired - sign in again"),
        Health::Rejected => ("Rejected", Some("sign in"), "rejected - sign in again"),
        Health::Denied => ("Denied", Some("denied"), "denied - check access"),
        Health::ApiKey => ("API key", None, "API key - no subscription"),
        Health::Unsupported => ("Unsupported", None, "unsupported login format"),
        Health::MissingProfileScope => ("No profile", None, "no profile for limits"),
        Health::ClaudeHelperFailed => (
            "Helper failed",
            Some("check command"),
            "token command failed",
        ),
        Health::AwaitingReply => ("Awaiting limits", None, "no Claude reply limits yet"),
        Health::Unreadable => ("Unreadable", Some("unreadable"), "cannot read login file"),
        Health::InvalidFile => ("Bad login", Some("bad login"), "invalid login file"),
        Health::Network => ("Network error", None, "check network - retrying"),
        Health::Timeout => ("Timed out", None, "timed out - retrying"),
        Health::InvalidResponse => ("Bad response", None, "bad response - retrying"),
        Health::Throttled => ("Rate limited", None, "rate limited - waiting"),
        Health::InstallAgy => ("Install agy", None, "install agy"),
        Health::KeyringLocked => ("Keyring locked", None, "keyring locked"),
        Health::KeyringUnreachable => ("Keyring offline", None, "keyring unreachable"),
        Health::UpdateAgy => ("Update agy", None, "update agy to 1.5.22+"),
        Health::AskAdmin => ("Ask admin", None, "ask admin for quota"),
        Health::ProbeFailed => ("Probe failed", None, "check agy usage --json"),
        Health::WorkerFailed => ("Worker failed", None, "check server log"),
        Health::Stale => ("Stale", None, "stale - awaiting update"),
        Health::Http(code) => {
            return Report {
                badge: "HTTP error",
                remedy: None,
                message: format!("HTTP {code} - retrying"),
            };
        }
    };
    Report {
        badge,
        remedy,
        message: message.into(),
    }
}

pub fn login_problem(health: Health) -> Option<&'static str> {
    report(health).remedy
}

pub fn explanation(health: Health) -> String {
    let advice = match health {
        Health::AwaitingReply => {
            return "This login does not report limits by itself. Figures appear when shepr sees them in a matching Claude pane or Master reply.".into();
        }
        Health::MissingProfileScope => "Use a login with user:profile for limits.",
        Health::ClaudeHelperFailed => {
            "Check the hrafnar token command on this host before launching Claude."
        }
        Health::InvalidFile | Health::Unreadable | Health::Unsupported => {
            "Check the login file and sign in with the provider CLI."
        }
        Health::ApiKey => "Use a subscription login for limits.",
        _ => return report(health).message,
    };
    format!("{}. {advice}", report(health).message)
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
            health if verified => Standing::Reason(report(health).message),
            _ => Standing::Nothing,
        }
    }

    /// Whether a sidebar shows this account at all.
    pub fn listed(&self) -> bool {
        self.hosts.iter().any(|(_, h)| login_problem(*h).is_some())
            || self.standing() != Standing::Nothing
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helper_advice_survives_without_identity_and_with_a_healthy_peer() {
        let mut reading = shepr_protocol::usage::Reading {
            provider: shepr_protocol::usage::Provider::Claude,
            identity: None,
            health: Health::ClaudeHelperFailed,
            observed_at: None,
            minute: 0,
            windows: vec![],
        };
        let accounts = super::super::merge([("desk", std::slice::from_ref(&reading))].into_iter());
        assert!(accounts[0].listed());
        assert_eq!(login_problem(reading.health), Some("check command"));
        assert!(explanation(reading.health).contains("token command"));
        reading.identity = Some([1; 32]);
        let mut peer = reading.clone();
        peer.health = Health::Current;
        let accounts = super::super::merge(
            [
                ("desk", std::slice::from_ref(&reading)),
                ("away", std::slice::from_ref(&peer)),
            ]
            .into_iter(),
        );
        assert_eq!(accounts.len(), 1);
        assert!(accounts[0].listed());
        assert_eq!(
            accounts[0]
                .hosts
                .iter()
                .filter(|(_, h)| login_problem(*h).is_some())
                .count(),
            1
        );
    }
}
