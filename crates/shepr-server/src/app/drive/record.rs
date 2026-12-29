use super::*;

/// All three bindings end with the runtime. Only the completion ends
/// with a tenure. A later send replaces the sole receipt we keep.
pub(super) struct Record {
    pub runtime: RuntimeGeneration,
    pub launch: Option<Launch>,
    pub latest: Option<Submission>,
    pub live: Option<Completion>,
    // Both hooks stamp the same host monotonic clock. Keep ordering even
    // across A, B, A: an old hook might only connect after A returns.
    watermark: Option<(u64, String)>,
}

pub(super) struct Launch {
    pub profile: Option<LaunchProfile>,
    pub origin: String,
    pub phase: DriveLaunch,
    pub agent: Agent,
    // Drive execs the agent in the original child. Until we have seen
    // its start ticks, the runtime's unreaped child pins that instance.
    pub root: Option<shepr_platform::Pid>,
    process: Option<AgentProcess>,
    conversation: Option<String>,
    displaced: bool,
}

pub(super) struct Submission {
    pub prompt: Prompt,
    pub target: Target,
}

pub(super) enum Target {
    Launch,
    Followup(AgentProcess, String),
}

pub(super) struct Completion {
    pub observation: OwnerObservation,
    pub peer: AgentProcess,
    pub conversation: String,
    pub reply: Option<String>,
    pub reply_omitted: bool,
    pub offer: Option<Offer>,
}

pub(super) struct Offer {
    pub id: String,
    pub ready: Arc<AtomicBool>,
    pub tx: oneshot::Sender<String>,
}

pub(super) struct View {
    pub owner: Option<OwnerObservation>,
    pub session: Option<(Agent, String)>,
    pub release: bool,
}

impl View {
    fn permits(&self, peer: AgentProcess, conversation: &str) -> bool {
        self.session
            .as_ref()
            .is_none_or(|(agent, id)| *agent == peer.agent && id == conversation)
    }
}

impl Launch {
    fn matches(&self, peer: AgentProcess) -> bool {
        self.agent == peer.agent
            && self.root == Some(peer.process.pid)
            && self.process.is_none_or(|known| known == peer)
    }

    fn bind(&mut self, peer: AgentProcess) {
        if self.matches(peer) {
            self.process = Some(peer);
        }
    }

    pub(super) fn visible(&self, view: &View) -> bool {
        if self.displaced && view.session.is_none() {
            return false;
        }
        if let Some(peer) = view.owner.and_then(|o| o.owner) {
            if !self.matches(peer) {
                return false;
            }
        } else if self.process.is_some() || view.owner.is_some_and(|o| o.tenure != 0) {
            // A start can be opened before the first process observation.
            return false;
        }
        view.session.as_ref().is_none_or(|(agent, id)| {
            *agent == self.agent && self.conversation.as_ref().is_none_or(|known| known == id)
        })
    }
}

impl Record {
    pub(super) fn empty(runtime: RuntimeGeneration) -> Self {
        Self {
            runtime,
            launch: None,
            latest: None,
            live: None,
            watermark: None,
        }
    }

    pub(super) fn started(
        runtime: RuntimeGeneration,
        root: Option<shepr_platform::Pid>,
        agent: Agent,
        conversation: Option<String>,
        profile: Option<LaunchProfile>,
        prompt: Prompt,
    ) -> Self {
        Self {
            launch: Some(Launch {
                profile,
                origin: prompt.id.clone(),
                phase: DriveLaunch::Launching,
                agent,
                root,
                process: None,
                conversation,
                displaced: false,
            }),
            latest: Some(Submission {
                prompt,
                target: Target::Launch,
            }),
            ..Self::empty(runtime)
        }
    }

    pub(super) fn reconcile(&mut self, applied: OwnerObservation) {
        if self.runtime != applied.runtime {
            return;
        }
        if let (Some(launch), Some(peer)) = (&mut self.launch, applied.owner) {
            launch.bind(peer);
        }
        if self
            .live
            .as_ref()
            .is_some_and(|live| !live.observation.same_tenure(applied))
        {
            self.live = None;
        }
    }

    pub(super) fn submission_agent(&self) -> Option<Agent> {
        match &self.latest.as_ref()?.target {
            Target::Launch => self.launch.as_ref().map(|l| l.agent),
            Target::Followup(peer, _) => Some(peer.agent),
        }
    }

    fn receipt(&mut self, peer: AgentProcess, report: &DriveObservation) {
        let Some(latest) = &mut self.latest else {
            return;
        };
        let Some(text) = latest.prompt.expected.as_ref() else {
            return;
        };
        if Some(text) != report.receipt.as_ref() {
            return;
        }
        match &latest.target {
            Target::Launch => {
                let Some(launch) = self.launch.as_mut().filter(|l| l.matches(peer)) else {
                    return;
                };
                if launch
                    .conversation
                    .get_or_insert_with(|| report.session.clone())
                    != &report.session
                {
                    return;
                }
            }
            Target::Followup(expected, id) if *expected == peer && *id == report.session => {}
            Target::Followup(..) => return,
        }
        latest.prompt.expected = None;
    }

    pub(super) fn observe(
        &mut self,
        report: DriveObservation,
        evidence: &ReportEvidence,
        view: &View,
    ) -> Result<(), ApiError> {
        let Peer::Sole(peer) = evidence.peer else {
            return Err(invalid("unattributed drive report"));
        };
        let observation = evidence.observation;
        if observation.runtime != self.runtime
            || !report.valid_identity()
            || Agent::parse_source(&report.source) != Some(peer.agent)
        {
            return Err(invalid("invalid drive reporter"));
        }
        if let Some(launch) = &mut self.launch {
            launch.bind(peer);
        }
        // Even a background process can prove delivery. Do this before
        // testing live ownership, conversation switches or completion order.
        self.receipt(peer, &report);
        if observation.owner != Some(peer)
            || !view.owner.is_some_and(|o| o.same_tenure(observation))
            || !view.permits(peer, &report.session)
        {
            return Err(invalid("not the current drive conversation"));
        }
        let launch = self.launch.as_mut().filter(|l| l.matches(peer));
        let original = launch.as_ref().and_then(|l| l.conversation.as_ref());
        let conflict = original != Some(&report.session);
        if peer.agent == Agent::Codex {
            if original.is_none() || (conflict && view.release) {
                return Err(invalid("unconfirmed Codex thread"));
            }
        } else if !view.release && original.is_none() {
            return Err(invalid("unconfirmed dev Claude session"));
        }

        if let Some((seq, id)) = &self.watermark {
            if *id == report.offer || report.seq < *seq {
                return Err(invalid("duplicate or old completion"));
            }
            if report.seq == *seq {
                self.live = None;
                return Err(invalid("ambiguous completion order"));
            }
        }
        self.watermark = Some((report.seq, report.offer.clone()));
        self.live = None;
        if let Some(launch) = launch {
            launch.displaced = conflict;
        }
        // Dev has no session hook. A newer completion in a different
        // conversation retires the old capability without creating one.
        if !view.release && conflict {
            return Err(invalid("different drive conversation"));
        }

        let offer = if peer.agent == Agent::Codex
            && self
                .latest
                .as_ref()
                .is_some_and(|s| s.prompt.expected.is_some())
        {
            // An owner turn can finish before queue pickup.
            None
        } else {
            Some(Offer::open(peer.agent, &report.session, report.offer))
        };
        self.live = Some(Completion {
            observation,
            peer,
            conversation: report.session,
            reply: report.reply,
            reply_omitted: report.reply_omitted,
            offer,
        });
        Ok(())
    }

    pub(super) fn current(&self, view: &View) -> Option<&Completion> {
        let live = self.live.as_ref()?;
        (live.observation.same_tenure(view.owner?) && view.permits(live.peer, &live.conversation))
            .then_some(live)
    }

    pub(super) fn send(
        &mut self,
        prompt: Prompt,
        published: impl FnOnce() -> Option<OwnerObservation>,
    ) -> Result<(), ApiError> {
        let live = self.live.as_mut().ok_or_else(|| invalid("no completion"))?;
        let message = prompt.message();
        // Commit at this read. The app cannot switch sessions under us,
        // but a probe can publish another tenure before dispatch.
        if !published().is_some_and(|o| o.same_tenure(live.observation)) {
            return Err(invalid("drive owner changed"));
        }
        let offer = live.offer.take().ok_or_else(|| invalid("no offer"))?;
        offer
            .tx
            .send(message)
            .map_err(|_| invalid("offer expired"))?;
        self.latest = Some(Submission {
            prompt,
            target: Target::Followup(live.peer, live.conversation.clone()),
        });
        Ok(())
    }
}

impl Completion {
    pub(super) fn available(&self, view: &View) -> Option<&String> {
        if self.peer.agent == Agent::Codex && view.release && view.session.is_none() {
            return None;
        }
        let offer = self.offer.as_ref()?;
        (offer.ready.load(Ordering::Acquire) && !offer.tx.is_closed()).then_some(&offer.id)
    }
}

impl Offer {
    fn open(agent: Agent, session: &str, id: String) -> Self {
        let (tx, rx) = oneshot::channel();
        let ready = Arc::new(AtomicBool::new(agent == Agent::Codex));
        if agent == Agent::Codex {
            tokio::spawn(queue_codex(session.to_owned(), rx));
        } else {
            tokio::spawn(deliver(
                format!("\0shepr-drive-{id}"),
                rx,
                Arc::clone(&ready),
            ));
        }
        Self { id, ready, tx }
    }
}
