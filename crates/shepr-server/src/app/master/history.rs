//! One writer under the server data lease. Index offsets, not whole transcripts.
use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Seek, SeekFrom, Write};
use std::path::Path;

use shepr_api::schema::master::{Conversation, Event, Page, State};

use crate::limits::MASTER_CONTEXT;

#[derive(Default)]
struct Thread {
    offsets: Vec<u64>,
    last: Option<Event>,
    attempts: usize,
}

impl Thread {
    fn push(&mut self, offset: u64, event: Event) {
        match event {
            Event::Owner { .. } => self.attempts = 0,
            Event::Running { .. } => self.attempts += 1,
            _ => {}
        }
        self.offsets.push(offset);
        self.last = Some(event);
    }
}

pub(super) struct History {
    file: File,
    threads: BTreeMap<String, Thread>,
}

impl History {
    pub(super) fn open(directory: &Path) -> io::Result<Self> {
        shepr_platform::create_private_directory_all(directory)?;
        shepr_platform::require_private_directory(directory)
            .map_err(|_| io::Error::other("master directory must be private"))?;
        let path = directory.join("events.jsonl");
        match shepr_platform::create_private_file(&path) {
            Ok(_) => shepr_platform::sync_directory(directory)?,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        let file = File::options().read(true).append(true).open(path)?;
        let mut threads = BTreeMap::<String, Thread>::new();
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
            let (id, event): (String, Event) = serde_json::from_slice(&line)?;
            let thread = threads.entry(id).or_default();
            thread.push(offset, event);
            offset += size as u64;
        }
        let mut history = Self { file, threads };
        for conversation in history.list() {
            if conversation.state == State::Blocked {
                history.record(
                    &conversation.id,
                    Event::Fault {
                        message: "Restart expired the checked destination. Give a new order."
                            .into(),
                    },
                )?;
            } else if conversation.state == State::Working
                && !matches!(
                    history.last(&conversation.id),
                    Some(Event::Running {
                        action: shepr_api::schema::master::Action::Publish { .. }
                    })
                )
            {
                history.record(
                    &conversation.id,
                    Event::Fault {
                        message: "Restart interrupted this turn. Any unconfirmed send or deploy is unknown. Check status before acting."
                            .into(),
                    },
                )?;
            }
        }
        Ok(history)
    }

    pub(super) fn attempts(&self, id: &str) -> usize {
        self.threads.get(id).map_or(0, |t| t.attempts)
    }
    pub(super) fn last(&self, id: &str) -> Option<&Event> {
        self.threads.get(id)?.last.as_ref()
    }

    pub(super) fn summary(&self, id: &str) -> Conversation {
        Conversation {
            id: id.into(),
            state: self.last(id).map_or(State::Idle, Event::state),
            revision: self
                .threads
                .get(id)
                .map_or(0, |thread| thread.offsets.len()),
        }
    }

    pub(super) fn list(&self) -> Vec<Conversation> {
        self.threads.keys().map(|id| self.summary(id)).collect()
    }

    pub(super) fn record(&mut self, id: &str, event: Event) -> io::Result<()> {
        let mut line = serde_json::to_vec(&(id, &event))?;
        line.push(b'\n');
        let offset = self.file.seek(SeekFrom::End(0))?;
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        let thread = self.threads.entry(id.into()).or_default();
        thread.push(offset, event);
        Ok(())
    }

    fn read(file: &mut File, offset: u64) -> io::Result<(Event, usize)> {
        file.seek(SeekFrom::Start(offset))?;
        let mut line = Vec::new();
        let size = BufReader::new(file).read_until(b'\n', &mut line)?;
        let (_, event): (String, Event) = serde_json::from_slice(&line)?;
        Ok((event, size))
    }

    pub(super) fn page(&mut self, id: &str, after: usize, draft: String) -> io::Result<Page> {
        let mut events = Vec::new();
        let mut bytes = 0;
        for offset in &self.threads[id].offsets[after..] {
            let (event, size) = Self::read(&mut self.file, *offset)?;
            events.push(event);
            bytes += size;
            if bytes >= MASTER_CONTEXT {
                break;
            }
        }
        Ok(Page {
            conversation: self.summary(id),
            events,
            draft,
        })
    }

    pub(super) fn context(&mut self, id: &str) -> io::Result<Vec<Event>> {
        self.recent(id, self.summary(id).revision, usize::MAX)
    }

    pub(super) fn recent(
        &mut self,
        id: &str,
        before: usize,
        count: usize,
    ) -> io::Result<Vec<Event>> {
        let mut events = Vec::new();
        let mut bytes = 0;
        for offset in self.threads[id].offsets[..before].iter().rev().take(count) {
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
