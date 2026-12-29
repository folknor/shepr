// installed by shepr
// managed by shepr; release servers repair missing or outdated integrations at startup.
// add custom hooks/plugins beside this file instead of editing it.
// @ts-nocheck

import net from "node:net";
import path from "node:path";

const SHEPR_ENV = process.env.SHEPR_ENV;
const socketPath = process.env.SHEPR_SOCKET_PATH;
const paneId = process.env.SHEPR_PANE_ID;
const source = "shepr:pi";
const METHOD_SESSION = "pane.report_agent_session";
const METHOD_STATE = "pane.report_agent";
const START = { startup: "startup", resume: "resume", select: "select" };
const SOCKET_WAIT_MS = 500;

// Only a release pane of a shepr server has anything to report to, and the
// agent's own decoder can stand the extension down further.
function enabled() {
  return (
    process.env.SHEPR_BUILD_PROFILE === "release" &&
    SHEPR_ENV === "1" &&
    !!socketPath &&
    !!paneId &&
    agentEnabled()
  );
}

let requestQueue = Promise.resolve();

function sendRequestAttempt(request: unknown, timeoutMs: number): Promise<boolean> {
  if (!enabled()) {
    return Promise.resolve(true);
  }

  return new Promise((resolve) => {
    let done = false;
    let timeout: ReturnType<typeof setTimeout> | undefined;
    const finish = (delivered: boolean) => {
      if (done) return;
      done = true;
      if (timeout) {
        clearTimeout(timeout);
      }
      socket.destroy();
      resolve(delivered);
    };

    const socket = net.createConnection(socketPath!);
    socket.on("error", () => finish(false));
    socket.on("connect", () => socket.write(`${JSON.stringify(request)}\n`));
    socket.on("data", () => finish(true));
    socket.on("end", () => finish(false));
    timeout = setTimeout(() => finish(false), timeoutMs);
    timeout.unref?.();
  });
}

// This retry is for socket delivery. It is not a state debounce: the agent's
// own events supply the state boundaries.
async function sendRequestNow(request: unknown): Promise<void> {
  if (await sendRequestAttempt(request, SOCKET_WAIT_MS)) {
    return;
  }
  await sendRequestAttempt(request, SOCKET_WAIT_MS);
}

function sendRequest(request: unknown): Promise<void> {
  // Keep both attempts in one slot so a retry cannot arrive after a newer seq.
  const pending = requestQueue.then(
    () => sendRequestNow(request),
    () => sendRequestNow(request),
  );
  requestQueue = pending.catch(() => {});
  return pending;
}

type AgentState = "working" | "blocked" | "idle";

type QueuedState = {
  state: AgentState;
  seq: number;
  generation: number;
  sessionRef: Record<string, unknown>;
};

const STATE = { working: "working", blocked: "blocked", idle: "idle" };

// Seqs are microseconds since the epoch plus one per report, while the shell
// and Python hooks send nanoseconds. The units never meet: shepr orders seqs
// per source string, and every JavaScript reporter under one source uses this
// unit. Nanoseconds are not an option here: they exceed 2^53, where a JS
// number stops being exact, so `+= 1` would round away. The wall-clock seed
// puts a restarted process above its predecessor's last seq; after a backwards
// clock step, shepr re-anchors only if wall time is earlier than it was at the
// last accepted report or has fallen seconds behind monotonic time. Silence alone
// never permits re-anchoring.
let reportSeq = Date.now() * 1000;
let currentAgentSessionId: string | undefined;
let currentAgentSessionPath: string | undefined;

function nextReportSeq(): number {
  reportSeq += 1;
  return reportSeq;
}

function isAbsoluteSessionPath(file: unknown): file is string {
  return typeof file === "string" && path.posix.isAbsolute(file);
}

let sessionGeneration = 0;

function updateSessionRef(ctx: any): number {
  sessionGeneration += 1;
  queuedState = undefined;
  try {
    const file = ctx?.sessionManager?.getSessionFile?.();
    currentAgentSessionPath = isAbsoluteSessionPath(file) ? file : undefined;
  } catch {
    currentAgentSessionPath = undefined;
  }

  try {
    const id = ctx?.sessionManager?.getSessionId?.();
    currentAgentSessionId = typeof id === "string" && id.length > 0 ? id : undefined;
  } catch {
    currentAgentSessionId = undefined;
  }
  return sessionGeneration;
}

function currentSessionRef(): Record<string, unknown> | undefined {
  if (currentAgentSessionPath) {
    return { agent_session_path: currentAgentSessionPath };
  }
  if (currentAgentSessionId) {
    return { agent_session_id: currentAgentSessionId };
  }
  return undefined;
}

function reportSession(sessionStartSource?: string): Promise<void> {
  const sessionRef = currentSessionRef();
  if (!sessionRef) {
    return Promise.resolve();
  }

  const seq = nextReportSeq();
  return sendRequest({
    id: `${source}:${seq}`,
    method: METHOD_SESSION,
    params: {
      pane_id: paneId,
      source,
      seq,
      ...(sessionStartSource ? { session_start_source: sessionStartSource } : {}),
      ...sessionRef,
    },
  });
}

function sendState({ state, seq, sessionRef, generation }: QueuedState): Promise<void> {
  if (generation !== sessionGeneration) {
    return Promise.resolve();
  }

  return sendRequest({
    id: `${source}:${seq}`,
    method: METHOD_STATE,
    params: {
      ...sessionRef,
      pane_id: paneId,
      source,
      state,
      seq,
    },
  });
}

let sendInFlight = false;
let queuedState: QueuedState | undefined;

function queueState(state: AgentState): void {
  const sessionRef = currentSessionRef();
  if (!sessionRef) {
    return;
  }
  queuedState = { state, seq: nextReportSeq(), sessionRef, generation: sessionGeneration };
  if (!sendInFlight) {
    void drainStateQueue();
  }
}

async function drainStateQueue(): Promise<void> {
  if (sendInFlight) {
    return;
  }

  sendInFlight = true;
  try {
    while (queuedState) {
      const next = queuedState;
      queuedState = undefined;
      await sendState(next);
    }
  } finally {
    sendInFlight = false;
    if (queuedState) {
      void drainStateQueue();
    }
  }
}

function agentEnabled() {
  return true;
}

function sessionStartSource(reason: unknown): string | undefined {
  if (reason === undefined || reason === null || reason === "") {
    return START.startup;
  }
  // Pi's `reload` event reinitializes extensions in the same session. It is
  // not a new start; preserve other agent-supplied values for server handling.
  if (reason === "reload") {
    return undefined;
  }
  return typeof reason === "string" ? reason : undefined;
}

// Pi's agent_settled event supplies the state boundary, so it does not need
// OMP's state debounce or retry grace.
export default function (pi) {
  if (!enabled()) {
    return;
  }

  let agentActive = false;
  let lastState: AgentState | undefined;
  let rootSession = false;

  function desiredState() {
    return agentActive ? STATE.working : STATE.idle;
  }

  function publishState(force = false) {
    const next = desiredState();
    if (!force && next === lastState) {
      return;
    }
    lastState = next;
    queueState(next);
  }

  pi.on("session_start", async (event, ctx) => {
    // TUI only: RPC/JSON/print modes are headless (no PTY shepr can display),
    // and RPC still reports hasUI=true, so mode is the reliable gate.
    if (ctx?.mode !== "tui") {
      return;
    }
    rootSession = true;
    const generation = updateSessionRef(ctx);
    const startSource = sessionStartSource(event?.reason);
    if (startSource !== undefined) {
      await reportSession(startSource);
      if (generation !== sessionGeneration) return;
    }
    // A reload can replace this extension mid-run without emitting another agent_start.
    agentActive = ctx?.isIdle?.() === false;
    publishState(true);
  });

  pi.on("agent_start", (_event, ctx) => {
    if (!rootSession) {
      return;
    }
    agentActive = true;
    publishState();
  });

  pi.on("agent_settled", (_event, ctx) => {
    if (!rootSession || ctx?.isIdle?.() !== true) {
      return;
    }

    agentActive = false;
    publishState();
  });
}
