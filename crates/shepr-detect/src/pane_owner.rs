//! Blocking evidence collection and a pure decision shared by detection,
//! report probes and usage discovery. The peer finding survives a different
//! foreground winner.

use super::process::{
    ProcessPriority, Runtime, identified_display_name, identify_process, process_priority, rank,
    readable_arguments_rule_out_an_agent,
};
use shepr_agent::Agent;
use shepr_platform::{
    ArgvError, ForegroundProcess, Pid, ProcessInstance,
    process_lines::{self, LineError, Missing, ProcessLines},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgentProcess {
    pub process: ProcessInstance,
    pub agent: Agent,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Candidate {
    pub identity: AgentProcess,
    pub display_name: String,
    /// The exact input to recognition, for comparison after an environment read.
    pub facts: ForegroundProcess,
    priority: ProcessPriority,
}

#[derive(Debug, PartialEq, Eq)]
enum Recognition {
    Agent(Candidate),
    Other,
    Unknown(ArgvError),
}

fn recognize(process: ForegroundProcess) -> Recognition {
    if let Some(id) = identify_process(&process) {
        return Recognition::Agent(Candidate {
            identity: AgentProcess {
                process: process.instance,
                agent: id.agent,
            },
            display_name: identified_display_name(&process, id),
            priority: process_priority(id),
            facts: process,
        });
    }
    let ruled_out = match &process.argv {
        Ok(_) => true,
        Err(ArgvError::Oversized(prefix)) => inline_command(&process, prefix),
        Err(ArgvError::NonUtf8(args)) => {
            inline_command(&process, args) || readable_arguments_rule_out_an_agent(&process, args)
        }
        Err(ArgvError::Unavailable) => false,
    };
    if ruled_out {
        return Recognition::Other;
    }
    match process.argv {
        Ok(_) => Recognition::Other,
        Err(reason) => Recognition::Unknown(reason),
    }
}

// A long shell command or Codex notify payload can exceed the argv cap.
// Only use complete flags that rule out a script regardless of the tail.
fn inline_command(process: &ForegroundProcess, prefix: &[String]) -> bool {
    let Some((program, flags)) = prefix.split_first() else {
        return false;
    };
    let runtime = Runtime::classify(&process.name);
    if Runtime::classify(program) != runtime {
        return false;
    }
    match runtime {
        Some(Runtime::Python) => {
            matches!(flags, [c, ..] if c == "-c")
                || matches!(flags, [i, c, ..] if i == "-I" && c == "-c")
        }
        Some(Runtime::Shell) => flags.first().is_some_and(|flag| {
            flag.strip_prefix('-')
                .is_some_and(|f| !f.starts_with('-') && f.contains('c'))
        }),
        _ => false,
    }
}

#[derive(Debug)]
pub struct Evidence {
    lines: ProcessLines<Recognition>,
    held: Option<AgentProcess>,
    peer: Option<ProcessInstance>,
}

/// Run off the event loop. The caller owns runtime and peer lifetime checks.
pub fn observe(root: Pid, held: Option<AgentProcess>, peer: Option<ProcessInstance>) -> Evidence {
    use process_lines::Discovery;
    let collect = |discovery| Evidence {
        lines: process_lines::collect(
            discovery,
            root,
            held.map(|h| h.process.pid),
            peer.map(|p| p.pid),
            recognize,
        ),
        held,
        peer,
    };
    // A recognised leader wins unless a different held agent can
    // still qualify through another member. Never infer absence here.
    let quick = collect(Discovery::Leader);
    if quick.leader_decides() {
        quick
    } else {
        collect(Discovery::Tree)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Owner<'a> {
    Agent(&'a Candidate),
    NoAgent,
    Undecided,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Held {
    Qualifies,
    Gone,
    Outside,
    Superseded,
    Unrecognised,
    Undecided,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Peer {
    Sole(AgentProcess),
    Nested,
    NoAgent,
    Outside,
    Gone,
    Undecided,
}

/// An undecided foreground with a qualifying held process keeps that
/// owner. A definite loss of the held process stands independently.
#[derive(Debug)]
pub struct Resolution<'a> {
    pub owner: Owner<'a>,
    pub held: Option<Held>,
    pub peer: Option<Peer>,
}

// Unknown evidence below a known outer agent cannot change the outer
// identity, but can hide a second agent from a report.
fn outer<'a>(line: impl Iterator<Item = &'a Recognition>) -> Owner<'a> {
    for value in line {
        match value {
            Recognition::Agent(candidate) => return Owner::Agent(candidate),
            Recognition::Unknown(_) => return Owner::Undecided,
            Recognition::Other => {}
        }
    }
    Owner::NoAgent
}

impl Evidence {
    fn leader_decides(&self) -> bool {
        let Some(group) = self.foreground() else {
            return true;
        };
        let Some(Ok(leader)) = self.lines.members.get(&group.leader_pid()) else {
            return false;
        };
        if leader.group != group || !matches!(leader.value, Recognition::Agent(_)) {
            return false;
        }
        let resolution = self.resolve();
        matches!(resolution.owner, Owner::Agent(c) if Some(c.identity) == self.held
            || !matches!(resolution.held, Some(Held::Qualifies | Held::Undecided)))
    }

    pub fn foreground(&self) -> Option<shepr_platform::Pgid> {
        self.lines.foreground
    }

    /// Usage needs a positive foreground line. An incumbent reached through
    /// that line still wins, but a background owner alone supplies no directory.
    pub fn foreground_candidate(&self) -> Option<&Candidate> {
        match self.choose(Owner::NoAgent) {
            Owner::Agent(candidate) => Some(candidate),
            Owner::NoAgent | Owner::Undecided => None,
        }
    }

    pub fn resolve(&self) -> Resolution<'_> {
        let (held, fallback) = self.held.map_or((None, Owner::NoAgent), |id| {
            let (status, fallback) = self.check_held(id);
            (Some(status), fallback)
        });
        Resolution {
            owner: self.choose(fallback),
            held,
            peer: self.peer.map(|peer| self.check_peer(peer)),
        }
    }

    fn check_held(&self, id: AgentProcess) -> (Held, Owner<'_>) {
        let pid = id.process.pid;
        let member = match self.lines.members.get(&pid) {
            Some(Err(Missing::Gone)) => return (Held::Gone, Owner::NoAgent),
            Some(Ok(m)) if m.process != id.process => return (Held::Gone, Owner::NoAgent),
            Some(Ok(m)) => m,
            _ => return (Held::Undecided, Owner::Undecided),
        };
        let line = self.lines.line(pid);
        if matches!(line, Err(LineError::Outside)) {
            return (Held::Outside, Owner::NoAgent);
        }
        match &member.value {
            Recognition::Other => return (Held::Unrecognised, Owner::NoAgent),
            Recognition::Agent(c) if c.identity != id => return (Held::Superseded, Owner::NoAgent),
            _ => {}
        }
        let Ok(line) = line else {
            return (Held::Undecided, Owner::Undecided);
        };
        match outer(line.iter().rev().map(|m| &m.value)) {
            Owner::Agent(c) if c.identity == id => (Held::Qualifies, Owner::Agent(c)),
            Owner::Agent(_) => (Held::Superseded, Owner::NoAgent),
            _ => (Held::Undecided, Owner::Undecided),
        }
    }

    fn choose<'a>(&'a self, fallback: Owner<'a>) -> Owner<'a> {
        let Some(group) = self.foreground() else {
            return if self.lines.partial {
                Owner::Undecided
            } else {
                fallback
            };
        };
        let mut partial = self.lines.partial;
        let mut best = None;
        for member in self
            .lines
            .members
            .values()
            .flatten()
            .filter(|m| m.group == group)
        {
            match member.value {
                Recognition::Other => continue,
                Recognition::Unknown(_) => {
                    partial = true;
                    continue;
                }
                Recognition::Agent(_) => {}
            }
            let pid = member.process.pid;
            let line = match self.lines.line(pid) {
                Ok(line) => line,
                Err(LineError::Outside) => continue,
                Err(LineError::Unknown) => {
                    partial = true;
                    continue;
                }
            };
            let Owner::Agent(candidate) = outer(line.iter().rev().map(|m| &m.value)) else {
                partial = true;
                continue;
            };
            if self.held == Some(candidate.identity) {
                return Owner::Agent(candidate);
            }
            let rank = rank(
                pid == group.leader_pid(),
                candidate.priority,
                candidate.identity.process.pid,
            );
            if best.is_none_or(|(score, _)| rank > score) {
                best = Some((rank, candidate));
            }
        }
        match best {
            Some(((leader, _, _), candidate)) if leader || !partial => Owner::Agent(candidate),
            _ if partial => Owner::Undecided,
            _ => fallback,
        }
    }

    fn check_peer(&self, peer: ProcessInstance) -> Peer {
        match self.lines.members.get(&peer.pid) {
            Some(Err(Missing::Gone)) => return Peer::Gone,
            Some(Ok(m)) if m.process != peer => return Peer::Gone,
            _ => {}
        }
        let line = match self.lines.line(peer.pid) {
            Ok(line) => line,
            Err(LineError::Outside) => return Peer::Outside,
            Err(LineError::Unknown) => return Peer::Undecided,
        };
        let mut sole = None;
        let mut unknown = false;
        for member in line {
            match &member.value {
                Recognition::Agent(_) if sole.is_some() => return Peer::Nested,
                Recognition::Agent(c) => sole = Some(c.identity),
                Recognition::Unknown(_) => unknown = true,
                Recognition::Other => {}
            }
        }
        if unknown {
            Peer::Undecided
        } else {
            sole.map_or(Peer::NoAgent, Peer::Sole)
        }
    }
}

#[cfg(test)]
mod tests;
