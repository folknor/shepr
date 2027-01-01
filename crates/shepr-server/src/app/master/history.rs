//! One writer under the server data lease. Index offsets, not whole transcripts.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};

use shepr_api::schema::master::{Account, Conversation, Event, Page, State};

use crate::limits::{MASTER_CONTEXT, MASTER_RECORD};

pub(super) fn now() -> Option<u64> {
    // clock-io-ok: session expiry must survive server restarts.
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// Keep the saved string representation, including old unusable ids.
/// Restore decides whether to resume or recap after reading the checkpoint.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub(super) struct ClaudeSessionId(String);

impl From<&str> for ClaudeSessionId {
    fn from(id: &str) -> Self {
        Self(id.to_owned())
    }
}

impl std::ops::Deref for ClaudeSessionId {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

// Separate log rows never move the public revision or split action/report pairs.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub id: Option<ClaudeSessionId>,
    pub reply: Option<u64>,
    pub report: super::ProcessReport,
    pub cursor: usize,
}

#[derive(Default)]
struct Thread {
    offsets: Vec<(u64, usize)>,
    session: Session,
    start: usize,
    recovering: bool,
    continued: Option<u64>,
    held: Option<String>,
    snapshot: Vec<Account>,
    submitted: Option<u64>,
    owners: Vec<usize>,
    times: Vec<Option<u64>>,
    last: Option<Event>,
    attempts: usize,
}

// The string header, tuple events and bare checkpoints are part of the
// retained transcript. Keep their shapes distinct from versioned commits.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Record {
    Header(String),
    Row(Option<u64>, Event, #[serde(default)] Vec<Account>),
    Checkpoint(Session),
    Commit { transition_v1: Transition },
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Transition {
    events: Vec<(Option<u64>, Event)>,
    session: Option<Update>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) enum Update {
    Model(Session),
    Stop(Session),
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

impl Record {
    fn event(self, index: usize) -> io::Result<Event> {
        match self {
            Self::Row(_, event, _) if index == 0 => Ok(event),
            Self::Commit { transition_v1 } => transition_v1
                .events
                .into_iter()
                .nth(index)
                .map(|(_, event)| event)
                .ok_or_else(invalid),
            _ => Err(invalid()),
        }
    }
}

impl Thread {
    // Refuse only what cannot be read back. The conversation spans builds, so
    // a rule that holds for new records is not grounds to lose an old file.
    // Cursors and session ids only shape the next model call. A bad one costs
    // some context, which is less than the whole transcript.
    fn restore(&mut self, offset: u64, record: Record) -> io::Result<()> {
        match record {
            Record::Header(_) => return Err(invalid()),
            // A bare checkpoint can precede its answer by one.
            Record::Checkpoint(session) => self.resume(session, self.offsets.len() + 1),
            Record::Row(time, event, accounts) => {
                if matches!(event, Event::Held { .. }) {
                    self.snapshot = accounts;
                }
                self.push((offset, 0), time, event);
            }
            Record::Commit { mut transition_v1 } => {
                if transition_v1.events.is_empty() {
                    return Err(invalid());
                }
                let mut lost = false;
                if let Some(Update::Model(session) | Update::Stop(session)) =
                    &mut transition_v1.session
                {
                    session.cursor = self.offsets.len();
                    lost = Self::drop_unusable_id(session);
                }
                self.apply(offset, transition_v1);
                self.recovering |= lost;
            }
        }
        Ok(())
    }

    fn resume(&mut self, mut session: Session, limit: usize) {
        session.cursor = session.cursor.clamp(self.start, limit);
        let lost = Self::drop_unusable_id(&mut session);
        self.checkpoint(session);
        self.recovering = lost;
    }

    /// Whether the session named an id that must not reach a command line. The
    /// next order then starts a fresh one with a recap, as after a lost session.
    fn drop_unusable_id(session: &mut Session) -> bool {
        session
            .id
            .take_if(|id| !super::process::valid_session(id))
            .is_some()
    }

    fn validate(&self, session: &Session, limit: usize) -> io::Result<()> {
        if session.cursor < self.start
            || session.cursor > limit
            || session
                .id
                .as_deref()
                .is_some_and(|id| !super::process::valid_session(id))
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// The shapes this build writes, checked before they are written.
    fn check(&self, transition: &Transition) -> io::Result<()> {
        let Some((_, last)) = transition.events.last() else {
            return Err(invalid());
        };
        let prefix = &transition.events[..transition.events.len() - 1];
        let valid = match prefix {
            [] => transition.session.is_some(),
            [(_, Event::Continued | Event::NewSession)] => {
                transition.session.is_none()
                    && matches!(last, Event::Owner { text } if self.held.as_ref() == Some(text))
            }
            [(_, Event::Compacted)] => true,
            [(_, Event::Advisory { .. })]
            | [(_, Event::Compacted), (_, Event::Advisory { .. })] => {
                matches!(last, Event::Approval { .. } | Event::Running { .. })
            }
            _ => false,
        };
        if !valid
            || matches!(
                last,
                Event::Held { .. } | Event::Continued | Event::NewSession
            )
        {
            return Err(invalid());
        }
        if let Some(Update::Model(session) | Update::Stop(session)) = &transition.session
            && session.cursor != self.offsets.len()
        {
            return Err(invalid());
        }
        match &transition.session {
            Some(Update::Stop(session)) => {
                // Older ledgers wrote the stop notice as an answer.
                if !prefix.is_empty()
                    || !matches!(last, Event::Notice { .. } | Event::Answer { .. })
                {
                    return Err(invalid());
                }
                self.validate(session, self.offsets.len())?;
            }
            Some(Update::Model(session)) => self.validate(session, self.offsets.len())?,
            None => {}
        }
        Ok(())
    }

    fn apply(&mut self, offset: u64, transition: Transition) {
        if let Some(update) = transition.session {
            let session = match update {
                Update::Model(mut session) => {
                    // The model has seen its own compaction and answer. An
                    // advisory staged before its proposal, policy notice or
                    // deploy result is still news to it.
                    session.cursor += transition
                        .events
                        .iter()
                        .filter(|(_, e)| matches!(e, Event::Compacted | Event::Answer { .. }))
                        .count();
                    session
                }
                Update::Stop(session) => session,
            };
            self.checkpoint(session);
        }
        for (index, (time, event)) in transition.events.into_iter().enumerate() {
            self.push((offset, index), time, event);
        }
    }

    fn checkpoint(&mut self, session: Session) {
        self.session = session;
        self.continued = None;
        self.recovering = false;
    }

    fn push(&mut self, offset: (u64, usize), time: Option<u64>, event: Event) {
        match event {
            Event::Owner { .. } => {
                self.continued = None;
                self.owners.push(self.offsets.len());
                self.held = None;
                self.snapshot.clear();
                self.attempts = 0;
            }
            Event::Held { ref text } => {
                self.held = Some(text.clone());
                self.submitted = time;
            }
            Event::NewSession => {
                self.start = self.offsets.len() + 1;
                self.checkpoint(Session {
                    cursor: self.start,
                    ..Default::default()
                });
            }
            Event::Continued => self.continued = time,
            Event::Recovered => {
                self.checkpoint(Session::default());
                self.recovering = true;
            }
            Event::Running { .. } => self.attempts += 1,
            _ => {}
        }
        self.offsets.push(offset);
        self.times.push(time);
        self.last = Some(event);
    }
}

pub(super) struct History {
    file: File,
    id: super::binding::ConversationId,
    thread: Thread,
    pending: Transition,
}

/// Reads one record. A complete one above the limit is an older build's and is
/// read whole, so no limit can close the conversation. An unfinished tail
/// never holds more than the limit, and its caller discards it.
fn scan(reader: &mut (impl BufRead + Seek), line: &mut Vec<u8>, limit: usize) -> io::Result<usize> {
    line.clear();
    let size = Read::take(&mut *reader, limit as u64).read_until(b'\n', line)?;
    if size < limit || line.ends_with(b"\n") {
        return Ok(size);
    }
    let rest = reader.stream_position()?;
    loop {
        let bytes = reader.fill_buf()?;
        if bytes.is_empty() {
            return Ok(size);
        }
        if bytes.contains(&b'\n') {
            break;
        }
        let count = bytes.len();
        reader.consume(count);
    }
    reader.seek(SeekFrom::Start(rest))?;
    reader.read_until(b'\n', line)?;
    Ok(line.len())
}

impl History {
    pub(super) fn open(paths: &shepr_paths::MasterPaths) -> io::Result<Self> {
        let directory = paths.root();
        shepr_platform::create_private_directory_all(directory)?;
        if let Some(parent) = directory.parent().filter(|p| !p.as_os_str().is_empty()) {
            shepr_platform::sync_directory(parent)?;
        }
        shepr_platform::require_private_directory(directory)
            .map_err(|_| io::Error::other("master directory must be private"))?;
        let path = paths.conversation();
        match shepr_platform::create_private_file(&path) {
            Ok(_) => shepr_platform::sync_directory(directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let file = File::options().read(true).append(true).open(&path)?;
        let mut id = String::new();
        let mut thread = Thread::default();
        let mut reader = BufReader::new(&file);
        let mut line = Vec::new();
        let mut offset = 0;
        loop {
            let size = scan(&mut reader, &mut line, MASTER_RECORD)?;
            if size == 0 {
                break;
            }
            if !line.ends_with(b"\n") {
                shepr_platform::structured_log!(
                    WARN, event = persist.master, outcome = Dropped,
                    path = %path.display(), offset = offset, "discarding unfinished Master record"
                );
                file.set_len(offset)?;
                file.sync_data()?;
                break;
            }
            let result = serde_json::from_slice::<Record>(&line)
                .map_err(|_| invalid())
                .and_then(|record| {
                    if offset == 0 {
                        let Record::Header(header) = record else {
                            return Err(invalid());
                        };
                        let token = header.strip_prefix("master-").ok_or_else(invalid)?;
                        if token.len() != 16 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return Err(invalid());
                        }
                        id = header;
                        Ok(())
                    } else {
                        thread.restore(offset, record)
                    }
                });
            if result.is_err() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unreadable record at byte {offset} of {}", path.display()),
                ));
            }
            offset += size as u64;
        }
        // Never skip a restart fault when the answer itself was torn.
        thread.session.cursor = thread.session.cursor.min(thread.offsets.len());
        let mut history = Self {
            file,
            thread,
            id: super::binding::ConversationId(id),
            pending: Transition::default(),
        };
        if history.id.0.is_empty() {
            let id = format!("master-{:016x}", shepr_platform::unpredictable_token()?);
            history.append(serde_json::to_vec(&id)?)?;
            history.id.0 = id;
        }
        let conversation = history.summary();
        if conversation.state == State::Blocked {
            history.record(Event::Fault {
                message: "Restart expired the checked destination. Give a new order.".into(),
            })?;
        } else if conversation.state == State::Working
            && !matches!(
                history.last(),
                Some(Event::Running {
                    action: shepr_api::schema::master::Action::Publish { .. }
                })
            )
        {
            history.record(
                    Event::Fault {
                        message: "Restart interrupted this turn. Any unconfirmed send or deploy is unknown. Check status before acting."
                            .into(),
                    },
                )?;
        }
        Ok(history)
    }

    pub(super) fn owners(&self, after: usize, before: usize) -> io::Result<Vec<usize>> {
        if after > before || before > self.thread.offsets.len() {
            return Err(invalid());
        }
        let rows = &self.thread.owners;
        let start = rows.partition_point(|i| *i < after);
        let end = rows.partition_point(|i| *i < before);
        Ok(rows[start..end].to_vec())
    }

    pub(super) fn times(&self, end: usize, count: usize) -> io::Result<Vec<Option<u64>>> {
        let start = end.checked_sub(count).ok_or_else(invalid)?;
        let times = self.thread.times.get(start..end).ok_or_else(invalid)?;
        Ok(times.to_vec())
    }

    pub(super) fn attempts(&self) -> usize {
        self.thread.attempts
    }
    pub(super) fn last(&self) -> Option<&Event> {
        self.thread.last.as_ref()
    }
    pub(super) fn summary(&self) -> Conversation {
        Conversation {
            id: self.id.0.clone(),
            state: self.last().map_or(State::Idle, Event::state),
            revision: self.thread.offsets.len(),
        }
    }
    pub(super) fn record(&mut self, event: Event) -> io::Result<()> {
        let time = now();
        if self.pending.session.is_some() || !self.pending.events.is_empty() {
            let mut transition = std::mem::take(&mut self.pending);
            transition.events.push((time, event));
            #[derive(serde::Serialize)]
            struct Commit {
                transition_v1: Transition,
            }
            self.thread.check(&transition)?;
            let commit = Commit {
                transition_v1: transition,
            };
            let offset = self.append(serde_json::to_vec(&commit)?)?;
            self.thread.apply(offset, commit.transition_v1);
            return Ok(());
        }
        let offset = self.append(serde_json::to_vec(&(time, &event))?)?;
        self.thread.push((offset, 0), time, event);
        Ok(())
    }
    pub(super) fn hold(&mut self, text: String, accounts: Vec<Account>) -> io::Result<()> {
        let time = now();
        let event = Event::Held { text };
        let offset = self.append(serde_json::to_vec(&(time, &event, &accounts))?)?;
        self.thread.snapshot = accounts;
        self.thread.push((offset, 0), time, event);
        Ok(())
    }

    pub(super) fn held_accounts(&self, at: Option<u64>) -> Vec<Account> {
        let minutes = at
            .zip(self.thread.submitted)
            .and_then(|(end, start)| end.checked_sub(start))
            .map(|seconds| seconds / 60);
        let mut accounts = self.thread.snapshot.clone();
        for window in accounts.iter_mut().flat_map(|account| &mut account.windows) {
            window.age_minutes = window
                .age_minutes
                .zip(minutes)
                .map(|(age, n)| age.saturating_add(n));
            window.reset_minutes = window
                .reset_minutes
                .zip(minutes)
                .map(|(reset, n)| reset.saturating_sub(n));
            if window.reset_minutes == Some(0) {
                window.left = None;
            }
        }
        accounts
    }

    fn append(&mut self, mut line: Vec<u8>) -> io::Result<u64> {
        if line.len() >= MASTER_RECORD {
            return Err(io::Error::other("Master record exceeds the size limit"));
        }
        line.push(b'\n');
        let offset = self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        Ok(offset)
    }

    fn read(file: &mut File, (offset, index): (u64, usize)) -> io::Result<(Event, usize)> {
        file.seek(SeekFrom::Start(offset))?;
        let mut line = Vec::new();
        let size = scan(&mut BufReader::new(file), &mut line, MASTER_RECORD)?;
        let event = serde_json::from_slice::<Record>(&line)?.event(index)?;
        Ok((event, size))
    }

    pub(super) fn page(&mut self, after: usize, draft: String) -> io::Result<Page> {
        let mut events = Vec::new();
        let mut bytes = 0;
        let offsets = self.thread.offsets.get(after..).ok_or_else(invalid)?;
        for offset in offsets {
            let (event, size) = Self::read(&mut self.file, *offset)?;
            events.push(event);
            bytes += size;
            if bytes >= MASTER_CONTEXT {
                break;
            }
        }
        Ok(Page {
            conversation: self.summary(),
            times: self.times(after + events.len(), events.len())?,
            events,
            draft,
        })
    }

    pub(super) fn context(&mut self) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut bytes = 0;
        let mut owner = false;
        for offset in self.thread.offsets[self.thread.start..].iter().rev() {
            let (event, size) = Self::read(&mut self.file, *offset)?;
            bytes += size;
            if owner && bytes > MASTER_CONTEXT {
                break;
            }
            owner |= matches!(event, Event::Owner { .. });
            events.push(event);
        }
        events.reverse();
        Ok(events)
    }

    pub(super) fn recovering(&self) -> bool {
        self.thread.recovering
    }

    pub(super) fn session(&self) -> &Session {
        &self.thread.session
    }
    pub(super) fn held(&self) -> Option<&str> {
        self.thread.held.as_deref()
    }
    pub(super) fn expired(&self, minutes: u32, now: Option<u64>) -> bool {
        // An unused Continue lasts one more session interval. The interval says
        // how long a gap the owner accepts before being asked again, and
        // choosing Continue starts such a gap. A separate grace period
        // would be a second clock to explain.
        let since = self.thread.continued.or(self.session().reply);
        self.summary().state == State::Idle
            && (self.held().is_some()
                || (minutes != 0
                    && since.zip(now).is_some_and(|(then, now)| {
                        now.saturating_sub(then) >= u64::from(minutes) * 60
                    })))
    }
    // Prefixes have no public revision until record syncs the decision.
    pub(super) fn stage(&mut self, event: Event) {
        self.pending.events.push((now(), event));
    }

    pub(super) fn stage_session(&mut self, update: Update) {
        self.pending.session = Some(update);
    }

    pub(super) fn recent(&mut self, before: usize, count: usize) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut bytes = 0;
        let offsets = self.thread.offsets.get(..before).ok_or_else(invalid)?;
        for offset in offsets.iter().rev().take(count) {
            let (event, size) = Self::read(&mut self.file, *offset)?;
            if bytes + size > MASTER_CONTEXT && !events.is_empty() {
                break;
            }
            events.push(event);
            bytes += size;
        }
        events.reverse();
        Ok(events)
    }
}

#[cfg(test)]
impl History {
    /// The bare checkpoint row that earlier builds wrote.
    pub(super) fn checkpoint(&mut self, session: Session) -> io::Result<()> {
        self.append(serde_json::to_vec(&session)?)?;
        self.thread.checkpoint(session);
        Ok(())
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn an_oversized_tail_is_bounded_and_a_complete_record_is_read_whole() {
        let mut line = Vec::new();
        let mut tail = io::Cursor::new(b"12345678");
        assert_eq!(scan(&mut tail, &mut line, 4).expect("tail"), 4);
        assert_eq!(line, b"1234");
        // A small buffer makes the newline arrive in a later read.
        let mut rows = BufReader::with_capacity(3, io::Cursor::new(b"12345678\n123\n"));
        assert_eq!(scan(&mut rows, &mut line, 4).expect("older record"), 9);
        assert_eq!(line, b"12345678\n");
        assert_eq!(scan(&mut rows, &mut line, 4).expect("next record"), 4);
        assert_eq!(line, b"123\n");
    }
}
