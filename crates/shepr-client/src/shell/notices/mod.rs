//! Notice suppression, boot-card queueing and drawn lifetimes have one owner.

use crate::endpoint::ClientEndpointId;
use crate::limits::{
    ENDPOINT_NOTICE_TIMEOUT, MAX_AUTOMATIC_NOTICE_BODY_ROWS, NOTICE_CARD_READABLE_WIDTH,
};
use shepr_protocol::BootId;
use shepr_protocol::command::{CommandKind, EndpointError};
use std::collections::{HashSet, VecDeque};

pub(in crate::shell) mod cards;
pub(in crate::shell) mod machine_diagnostics;
pub(in crate::shell) mod transient_error;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::shell) struct CommandKey {
    pub(in crate::shell) endpoint: ClientEndpointId,
    pub(in crate::shell) boot: BootId,
    pub(in crate::shell) command: CommandKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum CommandFailure {
    Timeout,
    Interrupted,
    Server(EndpointError),
}

/// Local editor and reader refusals have no protocol payload measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::shell) enum TextRefusal {
    Stalled,
    TooLarge,
    SearchLimit,
    EditorFull {
        max: usize,
    },
    EditorRoom {
        bytes: usize,
        used: usize,
        max: usize,
    },
}

impl TextRefusal {
    pub(in crate::shell) fn message(self) -> String {
        match self {
            Self::Stalled => "A paste has not finished. It and all input after it are dropped. \
                Press Ctrl+C to type again, or paste again."
                .to_owned(),
            Self::TooLarge => {
                "The paste is over shepr's 16 MiB limit. Nothing was pasted.".to_owned()
            }
            Self::SearchLimit => "Search exceeds the text limit".to_owned(),
            Self::EditorFull { max } => format!("The text exceeds the {max} byte limit"),
            Self::EditorRoom { bytes, used, max } => format!(
                "{bytes} bytes do not fit here. The limit is {max} bytes, and {used} are in use"
            ),
        }
    }
}

/// Equality compares causes, never the wording chosen for the card. Free text
/// belongs here only where the source itself supplies variable detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::shell) enum NoticeCause {
    Boot(ClientEndpointId, BootId, BootNoticeCode),
    Command(CommandKey, CommandFailure),
    Diagnostic(ClientEndpointId),
    Endpoint(cards::EndpointNotice),
    Server(ClientEndpointId, shepr_protocol::NoticeKind),
    SelectionEmpty,
    CopyUnassisted(String),
    PasteRejected(TextRefusal),
    PendingLimit,
}

/// The cards an endpoint's snapshot carries for its whole server boot. Only these queue
/// behind the visible card, once per endpoint, boot and code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[expect(
    clippy::enum_variant_names,
    reason = "every boot card is about the session, and the variant names say which part"
)]
pub(in crate::shell) enum BootNoticeCode {
    SessionRestoreIncomplete,
    SessionSavesStopped,
    SessionSavesBlockedOnBackup,
}

impl NoticeCause {
    fn automatic_body_row_limit(&self) -> Option<usize> {
        (!matches!(self, Self::Diagnostic(_))).then_some(MAX_AUTOMATIC_NOTICE_BODY_ROWS)
    }

    fn warning(&self) -> bool {
        matches!(
            self,
            Self::Diagnostic(_)
                | Self::Endpoint(_)
                | Self::CopyUnassisted(_)
                | Self::Command(
                    _,
                    CommandFailure::Timeout
                        | CommandFailure::Interrupted
                        | CommandFailure::Server(EndpointError::ShuttingDown)
                )
        )
    }
}

pub(in crate::shell) struct ClientVisibleEndpointNotice {
    pub(in crate::shell) key: NoticeCause,
    pub(in crate::shell) title: String,
    pub(in crate::shell) body: String,
    // Byte offset at a grapheme boundary. A resize keeps this text in view.
    scroll: usize,
}

#[derive(Default)]
pub(in crate::shell) struct Notices {
    timeout_seen: HashSet<CommandKey>,
    visible: Option<ClientVisibleEndpointNotice>,
    boot_seen: HashSet<(ClientEndpointId, BootId, BootNoticeCode)>,
    boot_queue: VecDeque<ClientVisibleEndpointNotice>,
    pub(in crate::shell) revision: u64,
    drawn_until: Option<std::time::Instant>,
}

impl Notices {
    pub(in crate::shell) fn visible(&self) -> Option<&ClientVisibleEndpointNotice> {
        self.visible.as_ref()
    }
    pub(in crate::shell) fn command_succeeded(&mut self, key: &CommandKey) {
        self.timeout_seen.remove(key);
    }

    fn showing_boot(&self) -> bool {
        matches!(
            self.visible().map(|card| &card.key),
            Some(NoticeCause::Boot(..))
        )
    }

    pub(in crate::shell) fn reset_endpoint(&mut self) {
        self.timeout_seen.clear();
        if !self.showing_boot() {
            self.advance();
        }
    }

    pub(in crate::shell) fn push(
        &mut self,
        key: NoticeCause,
        title: impl Into<String>,
        body: impl Into<String>,
    ) -> bool {
        let current = self.visible().map(|card| &card.key);
        match &key {
            NoticeCause::Diagnostic(_) => {
                // An explicit click can reopen this machine's diagnostic.
                if current.is_some_and(|shown| shown != &key) {
                    return false;
                }
            }
            NoticeCause::Command(command, CommandFailure::Timeout) => {
                if !self.timeout_seen.insert(command.clone()) {
                    return false;
                }
            }
            NoticeCause::Boot(endpoint, boot, code) => {
                if !self
                    .boot_seen
                    .insert((endpoint.clone(), boot.clone(), *code))
                {
                    return false;
                }
                self.boot_queue.push_back(ClientVisibleEndpointNotice {
                    key,
                    title: title.into(),
                    body: body.into(),
                    scroll: 0,
                });
                if self.visible.is_none() {
                    self.advance();
                }
                return true;
            }
            _ if current == Some(&key) => return false,
            _ => {}
        }
        if self.showing_boot()
            && let Some(notice) = self.visible.take()
        {
            self.boot_queue.push_front(notice);
        }
        self.revision = self.revision.wrapping_add(1);
        self.drawn_until = None;
        self.visible = Some(ClientVisibleEndpointNotice {
            key,
            title: title.into(),
            body: body.into(),
            scroll: 0,
        });
        true
    }

    /// Queues `endpoint_id`'s boot card, titled after `label`, the name the
    /// client shows for that endpoint.
    pub(in crate::shell) fn queue_boot(
        &mut self,
        endpoint_id: &ClientEndpointId,
        label: &str,
        boot_id: &shepr_protocol::BootId,
        code: BootNoticeCode,
        title: &str,
        body: String,
    ) -> bool {
        self.push(
            NoticeCause::Boot(endpoint_id.clone(), boot_id.clone(), code),
            format!("{label}: {title}"),
            body,
        )
    }

    pub(in crate::shell) fn dismiss_if_current(&mut self, revision: u64) -> bool {
        if revision != self.revision || self.visible.is_none() {
            return false;
        }
        self.advance();
        true
    }

    /// Page from the displayed card only. A scroll buys reading time.
    pub(in crate::shell) fn scroll(
        &mut self,
        revision: u64,
        rect: ratatui::layout::Rect,
        down: bool,
    ) -> bool {
        if self.revision != revision {
            return false;
        }
        let Some(card) = self.visible.as_mut() else {
            return false;
        };
        let rows = usize::from(rect.height.saturating_sub(3));
        if rows == 0 || rect.width < NOTICE_CARD_READABLE_WIDTH {
            return false;
        }
        // Keep one row for context where there is room. Only move down
        // if at least one row is still hidden below the displayed page.
        let step = (rows - 1).max(1);
        let next = if down {
            let body = &card.body[card.scroll..];
            let mut lines = cards::body_rows(body, rect.width);
            let bytes = lines.by_ref().take(step).map(str::len).sum::<usize>();
            if lines.nth(rows - step).is_none() {
                return false;
            }
            card.scroll + bytes
        } else {
            let before = &card.body[..card.scroll];
            let count = cards::body_rows(before, rect.width).count();
            cards::body_rows(before, rect.width)
                .take(count.saturating_sub(step))
                .map(str::len)
                .sum()
        };
        if next == card.scroll {
            return false;
        }
        card.scroll = next;
        self.drawn_until = None;
        true
    }

    /// Starts the lifetime of the endpoint notice card, once per distinct notice, when a
    /// compose first draws it.
    pub(in crate::shell) fn drawn(&mut self, now: std::time::Instant) {
        if self.visible.is_some() && self.drawn_until.is_none() {
            self.drawn_until = Some(now + ENDPOINT_NOTICE_TIMEOUT);
        }
    }

    /// A frame without the card, or with one too small to read, stops its lifetime, so it
    /// cannot run out behind a question or Master. The next readable frame starts it anew.
    pub(in crate::shell) fn hold(&mut self) {
        self.drawn_until = None;
    }

    /// Hides the endpoint notice card once its lifetime (started when first drawn) runs
    /// out. A replacement notice carries its own lifetime, so it is not cut short by its
    /// predecessor's. Returns whether anything was hidden.
    pub(in crate::shell) fn tick(&mut self, now: std::time::Instant) -> bool {
        let notice_expired = self.deadline().is_some_and(|deadline| now >= deadline);
        if notice_expired {
            self.advance();
            return true;
        }

        false
    }

    /// Retire the visible card and show the next queued boot card, if any.
    fn advance(&mut self) {
        self.visible = self.boot_queue.pop_front();
        self.revision = self.revision.wrapping_add(1);
        self.drawn_until = None;
    }

    pub(in crate::shell) fn deadline(&self) -> Option<std::time::Instant> {
        self.visible.as_ref()?;
        self.drawn_until
    }
    #[cfg(test)]
    pub(in crate::shell) fn timeout_suppressed(&self, command: CommandKind) -> bool {
        self.timeout_seen.iter().any(|key| key.command == command)
    }
    #[cfg(test)]
    pub(in crate::shell) fn queued(&self) -> usize {
        self.boot_queue.len()
    }
}

#[cfg(test)]
impl NoticeCause {
    pub(in crate::shell) fn boot_id(&self) -> Option<BootId> {
        match self {
            Self::Boot(_, boot, _) => Some(boot.clone()),
            Self::Command(key, _) => Some(key.boot.clone()),
            _ => None,
        }
    }
}

#[cfg(test)]
impl crate::shell::ClientShellState {
    /// The title of the notice card on screen, for tests outside the shell.
    pub(crate) fn visible_notice_title(&self) -> Option<&str> {
        self.notices.visible().map(|notice| notice.title.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn boot(name: &str) -> shepr_protocol::BootId {
        crate::tests::test_boot_id(name)
    }

    fn visible_title(notices: &Notices) -> Option<&str> {
        notices.visible().map(|notice| notice.title.as_str())
    }

    fn push_rejected(notices: &mut Notices, title: &str, body: &str) -> bool {
        notices.push(
            NoticeCause::Endpoint(cards::EndpointNotice::new(
                ClientEndpointId::Local,
                cards::EndpointNoticeKind::StatusFailure(body.to_owned()),
            )),
            title,
            body,
        )
    }

    fn command_key(boot_id: &str, command: CommandKind) -> CommandKey {
        CommandKey {
            endpoint: ClientEndpointId::Local,
            boot: boot(boot_id),
            command,
        }
    }

    fn push_timeout(notices: &mut Notices, boot_id: &str, command: CommandKind) -> bool {
        notices.push(
            NoticeCause::Command(command_key(boot_id, command), CommandFailure::Timeout),
            "Server timed out",
            "no answer",
        )
    }

    fn queue_restore(notices: &mut Notices, boot_id: &str, title: &str) -> bool {
        notices.queue_boot(
            &ClientEndpointId::Local,
            "Desk",
            &boot(boot_id),
            BootNoticeCode::SessionRestoreIncomplete,
            title,
            "some panes were not restored".into(),
        )
    }

    #[test]
    fn a_repeated_visible_notice_is_dropped_but_a_new_body_replaces_it() {
        let mut notices = Notices::default();
        assert!(push_rejected(&mut notices, "Rejected", "first"));
        assert!(!push_rejected(&mut notices, "Rejected", "first"));
        assert!(push_rejected(&mut notices, "Rejected", "second"));
        assert_eq!(
            notices.visible().map(|notice| notice.body.as_str()),
            Some("second")
        );
        // Once the card is gone, the same notice may show again.
        notices.advance();
        assert!(notices.visible().is_none());
        assert!(push_rejected(&mut notices, "Rejected", "second"));
    }

    #[test]
    fn wording_does_not_change_a_notices_identity() {
        let mut notices = Notices::default();
        assert!(notices.push(NoticeCause::SelectionEmpty, "title", "first"));
        assert!(!notices.push(NoticeCause::SelectionEmpty, "changed", "second"));
    }

    #[test]
    fn a_command_timeout_is_suppressed_until_that_command_succeeds_on_that_boot() {
        let mut notices = Notices::default();
        let rename = CommandKind::WorkspaceRename;
        assert!(push_timeout(&mut notices, "boot", rename));
        notices.advance();
        // Suppressed even with no card on screen.
        assert!(!push_timeout(&mut notices, "boot", rename));
        assert!(notices.timeout_suppressed(rename));
        // Another command, or the same one on another boot, is a different notice.
        assert!(push_timeout(
            &mut notices,
            "boot",
            CommandKind::PaneCopySearch
        ));
        assert!(push_timeout(&mut notices, "other-boot", rename));
        // Success on another boot leaves this boot's suppression in place.
        notices.command_succeeded(&command_key("other-boot", rename));
        assert!(!push_timeout(&mut notices, "boot", rename));
        notices.command_succeeded(&command_key("boot", rename));
        assert!(push_timeout(&mut notices, "boot", rename));
    }

    #[test]
    fn resetting_the_endpoint_clears_timeouts_and_retires_only_an_ordinary_card() {
        let mut notices = Notices::default();
        let rename = CommandKind::WorkspaceRename;
        assert!(push_timeout(&mut notices, "boot", rename));
        notices.reset_endpoint();
        assert!(notices.visible().is_none());
        assert!(!notices.timeout_suppressed(rename));
        assert!(push_timeout(&mut notices, "boot", rename));

        // A boot card belongs to its server boot, not to the presentation: it stays.
        notices.advance();
        assert!(queue_restore(&mut notices, "boot", "Restore incomplete"));
        notices.reset_endpoint();
        assert_eq!(visible_title(&notices), Some("Desk: Restore incomplete"));
    }

    #[test]
    fn boot_cards_show_once_each_in_arrival_order() {
        let mut notices = Notices::default();
        assert!(queue_restore(&mut notices, "boot-1", "First"));
        // With nothing on screen the first card shows at once, named for its endpoint.
        assert_eq!(visible_title(&notices), Some("Desk: First"));
        assert_eq!(notices.queued(), 0);
        assert!(queue_restore(&mut notices, "boot-2", "Second"));
        assert_eq!(visible_title(&notices), Some("Desk: First"));
        assert_eq!(notices.queued(), 1);
        // The same boot's card is never queued twice, even after it was seen.
        assert!(!queue_restore(&mut notices, "boot-1", "First"));
        notices.advance();
        assert_eq!(visible_title(&notices), Some("Desk: Second"));
        notices.advance();
        assert!(notices.visible().is_none());
        assert!(!queue_restore(&mut notices, "boot-1", "First"));
        assert!(notices.visible().is_none());
    }

    #[test]
    fn a_notice_pushed_over_a_boot_card_puts_the_card_back_first_in_line() {
        let mut notices = Notices::default();
        assert!(queue_restore(&mut notices, "boot-1", "First"));
        assert!(queue_restore(&mut notices, "boot-2", "Second"));
        assert!(push_rejected(&mut notices, "Rejected", "body"));
        assert_eq!(visible_title(&notices), Some("Rejected"));
        assert_eq!(notices.queued(), 2);
        notices.advance();
        assert_eq!(visible_title(&notices), Some("Desk: First"));
        notices.advance();
        assert_eq!(visible_title(&notices), Some("Desk: Second"));
    }

    #[test]
    fn a_card_lives_from_its_first_draw_and_a_replacement_starts_its_own_lifetime() {
        let mut notices = Notices::default();
        let start = Instant::now();
        // Nothing on screen: drawing starts no lifetime.
        notices.drawn(start);
        assert!(notices.deadline().is_none());

        assert!(push_rejected(&mut notices, "Rejected", "first"));
        assert!(notices.deadline().is_none());
        assert!(!notices.tick(start + ENDPOINT_NOTICE_TIMEOUT * 4));
        notices.drawn(start);
        assert_eq!(notices.deadline(), Some(start + ENDPOINT_NOTICE_TIMEOUT));
        // A later draw does not extend it.
        notices.drawn(start + Duration::from_secs(1));
        assert_eq!(notices.deadline(), Some(start + ENDPOINT_NOTICE_TIMEOUT));

        // A replacement waits for its own first draw.
        let later = start + Duration::from_secs(1);
        assert!(push_rejected(&mut notices, "Rejected", "second"));
        assert!(notices.deadline().is_none());
        notices.drawn(later);
        assert_eq!(notices.deadline(), Some(later + ENDPOINT_NOTICE_TIMEOUT));
        assert!(!notices.tick(start + ENDPOINT_NOTICE_TIMEOUT));
        assert!(notices.tick(later + ENDPOINT_NOTICE_TIMEOUT));
        assert!(notices.visible().is_none());
        assert!(notices.deadline().is_none());
        assert!(!notices.tick(later + ENDPOINT_NOTICE_TIMEOUT * 2));
    }

    #[test]
    fn an_expired_card_gives_way_to_the_next_boot_card_with_a_fresh_lifetime() {
        let mut notices = Notices::default();
        let start = Instant::now();
        assert!(queue_restore(&mut notices, "boot-1", "First"));
        assert!(queue_restore(&mut notices, "boot-2", "Second"));
        notices.drawn(start);
        assert!(notices.tick(start + ENDPOINT_NOTICE_TIMEOUT));
        assert_eq!(visible_title(&notices), Some("Desk: Second"));
        assert!(notices.deadline().is_none());
    }
}
