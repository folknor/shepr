//! Keep the flat phone command at the boundary. Only the worker can bind
//! the displayed generation and revision to its current history. Read cursors
//! can lag that revision and must never authorize an order.
use shepr_api::schema::master::{
    Account, Command, Conversation, DECISION_WARNING, State, decision,
};

pub(super) struct ConversationId(pub String);

struct Displayed {
    id: ConversationId,
    revision: usize,
}

pub(super) struct EventIndex(pub usize);

pub(super) enum Choice {
    Continue,
    New,
}

pub(super) enum Decision {
    Approve,
    Deny,
}

impl From<bool> for Decision {
    fn from(approve: bool) -> Self {
        if approve { Self::Approve } else { Self::Deny }
    }
}

pub(super) enum Bound {
    Status,
    Read(EventIndex),
    Recent(EventIndex),
    Turns(EventIndex, EventIndex),
    Interrupt,
    Session(Choice, Vec<Account>),
    Say(String, Vec<Account>),
    Decide(Decision),
}

pub(super) enum Refusal {
    Generation,
    Revision,
    Busy,
    Held,
    Approval,
    Idle,
    ActiveSession,
    NoProposal,
    Text,
    Answer,
    Range,
    Page,
    Cursor,
}

impl Refusal {
    pub(super) fn message(self) -> &'static str {
        match self {
            Self::Generation => "Conversation changed",
            Self::Revision => "The displayed revision is stale",
            Self::Busy => "Master is working",
            Self::Held => "Choose Continue or New session first",
            Self::Approval => "Master is waiting for approval",
            Self::Idle => "Master is idle",
            Self::ActiveSession => "The session has not expired",
            Self::NoProposal => "No pending approval",
            Self::Text => "Enter a nonblank order within the message size limit",
            Self::Answer => DECISION_WARNING,
            Self::Range => "Invalid turn range",
            Self::Page => "Invalid page",
            Self::Cursor => "Invalid conversation cursor",
        }
    }
}

impl ConversationId {
    fn check(self, current: &Conversation) -> Result<(), Refusal> {
        if self.0 != current.id {
            return Err(Refusal::Generation);
        }
        Ok(())
    }
}

impl Displayed {
    fn check(self, current: &Conversation) -> Result<(), Refusal> {
        self.id.check(current)?;
        if self.revision != current.revision {
            return Err(Refusal::Revision);
        }
        Ok(())
    }
}

impl Bound {
    pub(super) fn bind(command: Command, current: &Conversation) -> Result<Self, Refusal> {
        let displayed = |id, revision| {
            Displayed {
                id: ConversationId(id),
                revision,
            }
            .check(current)
        };
        Ok(match command {
            Command::Status => Self::Status,
            Command::Read { id, after } => {
                ConversationId(id).check(current)?;
                Self::Read(EventIndex(after))
            }
            Command::Recent { id, before } => {
                ConversationId(id).check(current)?;
                Self::Recent(EventIndex(before))
            }
            Command::Turns { id, after, before } => {
                ConversationId(id).check(current)?;
                Self::Turns(EventIndex(after), EventIndex(before))
            }
            Command::Interrupt { id, revision } => {
                displayed(id, revision)?;
                Self::Interrupt
            }
            Command::Session {
                id,
                revision,
                new,
                accounts,
            } => {
                displayed(id, revision)?;
                let choice = if new { Choice::New } else { Choice::Continue };
                Self::Session(choice, accounts)
            }
            Command::Decide {
                id,
                revision,
                approve,
            } => {
                displayed(id, revision)?;
                Self::Decide(approve.into())
            }
            Command::Say {
                id,
                revision,
                text,
                accounts,
            } => {
                displayed(id, revision)?;
                if text.trim().is_empty() || text.len() > shepr_api::MAX_MASTER_ORDER_BYTES {
                    return Err(Refusal::Text);
                }
                if current.state == State::Blocked {
                    Self::Decide(decision(&text).ok_or(Refusal::Answer)?.into())
                } else {
                    Self::Say(text, accounts)
                }
            }
        })
    }
}
