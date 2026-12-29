//! One writer under the server data lease. Index offsets, not whole transcripts.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

use shepr_api::schema::master::{Account, Conversation, Event, Page, State};

use crate::limits::MASTER_CONTEXT;

pub(super) fn now() -> Option<u64> {
    // clock-io-ok: session expiry must survive server restarts.
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

// Separate log rows never move the public revision or split action/report pairs.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Session {
    pub id: Option<String>,
    pub reply: Option<u64>,
    pub report: super::ProcessReport,
    pub cursor: usize,
}

#[derive(Default)]
struct Thread {
    offsets: Vec<u64>,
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

// Older held orders have no snapshot. Treat their readings as unknown.
fn decode(line: &[u8]) -> io::Result<(Option<u64>, Event, Vec<Account>)> {
    #[derive(serde::Deserialize)]
    struct Row(Option<u64>, Event, #[serde(default)] Vec<Account>);
    let Row(time, event, accounts) = serde_json::from_slice(line)?;
    Ok((time, event, accounts))
}

impl Thread {
    fn checkpoint(&mut self, session: Session) {
        self.session = session;
        self.continued = None;
        self.recovering = false;
    }

    fn push(&mut self, offset: u64, time: Option<u64>, event: Event) {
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
    id: String,
    thread: Thread,
}

impl History {
    pub(super) fn open(directory: &Path) -> io::Result<Self> {
        shepr_platform::create_private_directory_all(directory)?;
        shepr_platform::require_private_directory(directory)
            .map_err(|_| io::Error::other("master directory must be private"))?;
        let path = directory.join("conversation.jsonl");
        match shepr_platform::create_private_file(&path) {
            Ok(_) => shepr_platform::sync_directory(directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let file = File::options().read(true).append(true).open(path)?;
        let mut id = String::new();
        let mut thread = Thread::default();
        let mut reader = BufReader::new(&file);
        let mut line = Vec::new();
        let mut offset = 0;
        loop {
            line.clear();
            let size = reader.read_until(b'\n', &mut line)?;
            if size == 0 {
                break;
            }
            if !line.ends_with(b"\n") {
                file.set_len(offset)?;
                break;
            }
            if line.starts_with(b"\"") {
                id = serde_json::from_slice(&line)?;
                thread = Thread::default();
            } else if line.starts_with(b"{") {
                thread.checkpoint(serde_json::from_slice(&line)?);
            } else {
                let (time, event, accounts) = decode(&line)?;
                if matches!(event, Event::Held { .. }) {
                    thread.snapshot = accounts;
                }
                thread.push(offset, time, event);
            }
            offset += size as u64;
        }
        let mut history = Self { file, thread, id };
        if history.id.is_empty() {
            let id = format!("master-{:016x}", shepr_platform::unpredictable_token()?);
            history.append(serde_json::to_vec(&id)?)?;
            history.id = id;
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

    pub(super) fn owners(&self, after: usize, before: usize) -> Vec<usize> {
        let rows = &self.thread.owners;
        let start = rows.partition_point(|i| *i < after);
        let end = rows.partition_point(|i| *i < before);
        rows[start..end].to_vec()
    }

    pub(super) fn times(&self, end: usize, count: usize) -> Vec<Option<u64>> {
        self.thread.times[end - count..end].to_vec()
    }

    pub(super) fn attempts(&self) -> usize {
        self.thread.attempts
    }
    pub(super) fn last(&self) -> Option<&Event> {
        self.thread.last.as_ref()
    }
    pub(super) fn summary(&self) -> Conversation {
        Conversation {
            id: self.id.clone(),
            state: self.last().map_or(State::Idle, Event::state),
            revision: self.thread.offsets.len(),
        }
    }
    pub(super) fn record(&mut self, event: Event) -> io::Result<()> {
        let time = now();
        let offset = self.append(serde_json::to_vec(&(time, &event))?)?;
        self.thread.push(offset, time, event);
        Ok(())
    }
    pub(super) fn hold(&mut self, text: String, accounts: Vec<Account>) -> io::Result<()> {
        let time = now();
        let event = Event::Held { text };
        let offset = self.append(serde_json::to_vec(&(time, &event, &accounts))?)?;
        self.thread.snapshot = accounts;
        self.thread.push(offset, time, event);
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
        }
        accounts
    }

    fn append(&mut self, mut line: Vec<u8>) -> io::Result<u64> {
        line.push(b'\n');
        let offset = self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        Ok(offset)
    }

    fn read(file: &mut File, offset: u64) -> io::Result<(Event, usize)> {
        file.seek(SeekFrom::Start(offset))?;
        let mut line = Vec::new();
        let size = BufReader::new(file).read_until(b'\n', &mut line)?;
        let (_, event, _) = decode(&line)?;
        Ok((event, size))
    }

    pub(super) fn page(&mut self, after: usize, draft: String) -> io::Result<Page> {
        let mut events = Vec::new();
        let mut bytes = 0;
        for offset in &self.thread.offsets[after..] {
            let (event, size) = Self::read(&mut self.file, *offset)?;
            events.push(event);
            bytes += size;
            if bytes >= MASTER_CONTEXT {
                break;
            }
        }
        Ok(Page {
            conversation: self.summary(),
            times: self.times(after + events.len(), events.len()),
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
    pub(super) fn checkpoint(&mut self, session: Session) -> io::Result<()> {
        self.append(serde_json::to_vec(&session)?)?;
        self.thread.checkpoint(session);
        Ok(())
    }

    pub(super) fn recent(&mut self, before: usize, count: usize) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut bytes = 0;
        for offset in self.thread.offsets[..before].iter().rev().take(count) {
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
