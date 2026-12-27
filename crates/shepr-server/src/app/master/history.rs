//! One writer under the server data lease. Index offsets, not whole transcripts.
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

use shepr_api::schema::master::{Conversation, Event, Page, State};

use crate::limits::MASTER_CONTEXT;

#[derive(Default)]
struct Thread {
    offsets: Vec<u64>,
    times: Vec<Option<u64>>,
    last: Option<Event>,
    attempts: usize,
}

impl Thread {
    fn push(&mut self, offset: u64, time: Option<u64>, event: Event) {
        match event {
            Event::Owner { .. } => self.attempts = 0,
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
            } else {
                let (time, event) = serde_json::from_slice(&line)?;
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
        // clock-io-ok: record the wall time of the durable event.
        let time = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs());
        let offset = self.append(serde_json::to_vec(&(time, &event))?)?;
        self.thread.push(offset, time, event);
        Ok(())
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
        let (_, event): (Option<u64>, Event) = serde_json::from_slice(&line)?;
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
        self.recent(self.summary().revision, usize::MAX)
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
