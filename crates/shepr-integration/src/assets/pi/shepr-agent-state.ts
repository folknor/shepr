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

// Only a release pane of a shepr server has anything to report to. A worker
// hrafnar runs inherits the pane variables but is not the pane's agent. The
// agent's own decoder can stand the extension down further.
function enabled() {
  return (
    !process.env.HRAFNAR_WORKER_RUN &&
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
    let reply = "";
    socket.on("data", (chunk) => {
      reply += chunk;
      if (reply.length > 4096) return finish(false);
      const end = reply.indexOf("\n");
      if (end < 0) return;
      try {
        const answer = JSON.parse(reply.slice(0, end));
        finish(answer.id === request.id && answer.result?.type === "ok" && !answer.error);
      } catch {
        finish(false);
      }
    });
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

// JS reports use exact epoch microseconds, Python and shell use nanoseconds.
// Ordering is per source. Keep one counter across lifecycle entries and module
// reloads in this realm, even under a frozen or reversing clock. A fresh realm
// can repeat a seed. The receiver then needs an authority reset or evidence
// of clock reversal before it can accept equal or older reports.
function reportCounter(realm = globalThis, clock = Date.now) {
  const key = Symbol.for("shepr.sequence.shepr:pi");
  if (!Reflect.has(realm, key)) Reflect.set(realm, key, clock() * 1000);
  return () => {
    const next = Reflect.get(realm, key) + 1;
    Reflect.set(realm, key, next);
    return next;
  };
}
const nextReportSeq = reportCounter();
let currentAgentSessionId: string | undefined;
let currentAgentSessionPath: string | undefined;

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
