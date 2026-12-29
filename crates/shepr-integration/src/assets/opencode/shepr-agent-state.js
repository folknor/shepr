// installed by shepr
// managed by shepr; release servers repair missing or outdated integrations at startup.
// add custom hooks/plugins beside this file instead of editing it.

import net from "node:net";

const SOURCE = "shepr:opencode";
const METHOD_SESSION = "pane.report_agent_session";
const METHOD_STATE = "pane.report_agent";
const START = { startup: "startup", resume: "resume", select: "select" };
const SOCKET_WAIT_MS = 500;
const STATE = { working: "working", blocked: "blocked", idle: "idle" };
const MAX_SESSIONS = 4096;
// JS reports use exact epoch microseconds, Python and shell use nanoseconds.
// Ordering is per source. Keep one counter across lifecycle entries and module
// reloads in this realm, even under a frozen or reversing clock. A fresh realm
// can repeat a seed. The receiver then needs an authority reset or evidence
// of clock reversal before it can accept equal or older reports.
function reportCounter(realm = globalThis, clock = Date.now) {
  const key = Symbol.for("shepr.sequence.shepr:opencode");
  if (!Reflect.has(realm, key)) Reflect.set(realm, key, clock() * 1000);
  return () => {
    const next = Reflect.get(realm, key) + 1;
    Reflect.set(realm, key, next);
    return next;
  };
}
const nextReportSeq = reportCounter();
let draining;
let pendingSession;
let pendingState;

// Only a release pane of a shepr server has anything to report to. A worker
// hrafnar runs inherits the pane variables but is not the pane's agent.
function reportingEnabled() {
  return (
    !process.env.HRAFNAR_WORKER_RUN &&
    process.env.SHEPR_BUILD_PROFILE === "release" &&
    process.env.SHEPR_ENV === "1" &&
    !!process.env.SHEPR_SOCKET_PATH &&
    !!process.env.SHEPR_PANE_ID
  );
}

// A new session supersedes pending work. Keep its start ahead of its
// latest state, without chaining one write per concurrent callback.
function request(method, params) {
  const id = params.agent_session_id;
  if (method === METHOD_SESSION) {
    if (pendingState?.agent_session_id !== id) pendingState = undefined;
    pendingSession = params;
  } else if (!pendingSession || pendingSession.agent_session_id === id) {
    pendingState = params;
  }
  // Concurrent host callbacks must not each await the stalled socket.
  if (draining) return Promise.resolve();
  draining = drain();
  return draining;
}

async function drain() {
  try {
    while (pendingSession || pendingState) {
      const session = pendingSession;
      const params = session ?? pendingState;
      if (session) pendingSession = undefined;
      else pendingState = undefined;
      try {
        await requestOnce(session ? METHOD_SESSION : METHOD_STATE, params);
      } catch {
        // A synchronous connection failure must not strand newer reports.
      }
    }
  } finally {
    draining = undefined;
  }
}

function requestOnce(method, params) {
  const paneId = process.env.SHEPR_PANE_ID;
  const socketPath = process.env.SHEPR_SOCKET_PATH;

  if (!paneId || !socketPath) {
    return Promise.resolve();
  }

  const seq = nextReportSeq();
  const request = {
    id: `${SOURCE}:${seq}`,
    method,
    params: {
      pane_id: paneId,
      source: SOURCE,
      seq,
      ...params,
    },
  };

  return new Promise((resolve) => {
    const client = net.createConnection(socketPath, () => {
      client.write(`${JSON.stringify(request)}\n`);
    });

    let timer;
    const settle = () => {
      clearTimeout(timer);
      client.destroy();
      resolve();
    };

    // A plain timer, not socket.setTimeout (an idle timeout), so a connection
    // that never finishes connecting still settles within the wait.
    timer = setTimeout(settle, SOCKET_WAIT_MS);
    timer.unref?.();
    client.on("data", settle);
    client.on("error", settle);
    client.on("end", settle);
    client.on("close", settle);
  });
}

function reportSession(sessionID, sessionStartSource) {
  if (!sessionID) {
    return Promise.resolve();
  }
  const params = { agent_session_id: sessionID };
  if (sessionStartSource) {
    params.session_start_source = sessionStartSource;
  }
  return request(METHOD_SESSION, params);
}

function reportState(state, sessionID) {
  if (!sessionID) {
    return Promise.resolve();
  }
  return request(METHOD_STATE, { state, agent_session_id: sessionID });
}

// Subagent (child) sessions must not speak for the pane: their created or
// updated reports would replace the resumable root session, and their idle
// would mark the pane idle while the root is still working. Only a child's
// prompts for the user (blocked) and the replies to them (working) are
// forwarded, attributed to the root session.
// After losing ancestry only explicit session payloads can establish roots.
// An unseen id could belong to any discarded child, and a child taken for a
// root would show its state as the pane's. So such a session stays unreported
// until its next created or updated event, which names its parent or none.
let ancestryLost = false;
const childSessions = new Map();
const CHILD_EVENT_STATES = new Map([
  ["permission.asked", STATE.blocked],
  ["question.asked", STATE.blocked],
  ["permission.replied", STATE.working],
  ["question.replied", STATE.working],
  ["question.rejected", STATE.working],
]);

function sessionIDFromProperties(properties) {
  if (typeof properties?.sessionID === "string" && properties.sessionID) {
    return properties.sessionID;
  }
  return typeof properties?.info?.id === "string" && properties.info.id
    ? properties.info.id
    : undefined;
}

// A session payload names its parent when it is a subagent's.
function trackChildSession(info) {
  if (typeof info?.id !== "string" || !info.id) return;
  if (childSessions.size >= MAX_SESSIONS && !childSessions.has(info.id)) {
    childSessions.clear();
    ancestryLost = true;
  }
  if (!info.parentID && childSessions.get(info.id)) return;
  childSessions.set(info.id, info.parentID || null);
}

function rootSessionOf(id) {
  const seen = new Set();
  while (childSessions.has(id)) {
    if (seen.has(id)) return;
    seen.add(id);
    const parent = childSessions.get(id);
    if (parent === null) return id;
    id = parent;
  }
  if (!ancestryLost) return id;
}

const SESSION_STATE_BY_STATUS = new Map([
  ["idle", STATE.idle],
  ["active", STATE.working],
  ["busy", STATE.working],
  ["pending", STATE.working],
  ["retry", STATE.working],
  ["running", STATE.working],
  ["streaming", STATE.working],
  ["working", STATE.working],
]);

// OpenCode and Kilo's local-run checks consume the same leading CLI options.
// Their commands have different ownership rules, so each decoder applies its
// own verdict after this shared normalization.
function localLifecycleArgs() {
  const args = process.argv.slice(2);
  const separator = args.indexOf("--");
  if (separator !== -1) args.splice(separator);
  if (args.some((arg) => arg === "--attach" || arg.startsWith("--attach="))) {
    return undefined;
  }
  while (
    args[0] === "--print-logs" ||
    args[0] === "--log-level" ||
    args[0]?.startsWith("--log-level=")
  ) {
    args.splice(0, args[0] === "--log-level" ? 2 : 1);
  }
  return args;
}

// Status arrives either as a bare string or as an object such as
// `{ type: "busy" }` / `{ type: "retry", ... }`.
function stateFromSessionStatus(status) {
  const kind = typeof status === "string" ? status : status?.type;
  return typeof kind === "string"
    ? SESSION_STATE_BY_STATUS.get(kind.toLowerCase())
    : undefined;
}

// The TUI plugin reports under this source too and uses the same seq unit.
// `ownsLocalLifecycle` is a launch-shape heuristic, not coordination with the
// TUI plugin; a launch enabling both can run both reporters.
let reportedRootSessionID;
let reportedLocalSessionID;

// The local root's recognized start. Only the TUI integration reports
// `select`, which can replace an existing OpenCode root.
const LOCAL_START_SOURCE = START.startup;

// A state report also records which root session this process last spoke for.
function reportRootState(state, sessionID) {
  if (sessionID) {
    reportedRootSessionID = sessionID;
  }
  return reportState(state, sessionID);
}

// A session report for the local root re-sends its recognized start, as Kilo
// does on every session update. Each report gets one attempt, and shepr parks
// state reports until a start anchors the session, so a start lost once (a
// busy socket, a server restarting) would leave the pane unanchored for the
// whole run. The plugin cannot see whether shepr accepted it; a repeat for the
// session shepr already holds selects that same session again and changes
// nothing. Any other session keeps its unrecognized report: server-global
// events may belong to an attached client.
function reportSessionOf(sessionID) {
  return reportSession(
    sessionID,
    sessionID === reportedLocalSessionID ? LOCAL_START_SOURCE : undefined,
  );
}

function ownsLocalLifecycle() {
  const args = localLifecycleArgs();
  if (!args) return false;
  // Supported local clients are intended to have no TUI plugin. This relies on
  // current launch shapes; no ownership token is shared with the TUI plugin.
  // Shared servers and the TUI worker cannot identify their attached panes.
  return args[0] === "run" ||
    (!["serve", "web", "attach"].includes(args[0]) && args.includes("--mini"));
}

export const SheprAgentStatePlugin = async () => {
  if (!ownsLocalLifecycle() || !reportingEnabled()) {
    return {};
  }

  return {
    "chat.message": async ({ sessionID }) => {
      if (sessionID && rootSessionOf(sessionID) !== sessionID) {
        return;
      }
      // Event-bus session events are server-global. The local chat hook is the
      // first point that identifies this run's root session for the pane.
      if (sessionID && !reportedLocalSessionID) {
        reportedLocalSessionID = sessionID;
        // This recognized start anchors the first local identity; later
        // session events for it re-send it (`reportSessionOf`).
        const started = reportSession(sessionID, LOCAL_START_SOURCE);
        // Queue both before yielding so an old callback cannot re-enter after a switch.
        await Promise.all([started, reportRootState(STATE.working, sessionID)]);
        return;
      }
      await reportRootState(STATE.working, sessionID);
    },
    event: async ({ event }) => {
      const type = event?.type;
      const properties = event?.properties ?? {};
      const sessionID = sessionIDFromProperties(properties);

      if (type === "session.deleted") {
        childSessions.delete(sessionID);
        return;
      }
      trackChildSession(properties.info);
      if (sessionID && rootSessionOf(sessionID) !== sessionID) {
        const state = CHILD_EVENT_STATES.get(type);
        const root = rootSessionOf(sessionID);
        if (state && root) {
          await reportRootState(state, root);
        }
        return;
      }

      switch (type) {
        case "session.created":
          // Creation is server-global, so an attached client may own it. The
          // TUI plugin separately reports the root selected in this pane.
          reportedRootSessionID = sessionID;
          break;
        case "session.updated":
          if (
            sessionID &&
            (sessionID === reportedLocalSessionID || sessionID !== reportedRootSessionID)
          ) {
            await reportSessionOf(sessionID);
          }
          break;
        case "session.status": {
          const state = stateFromSessionStatus(properties.status);
          if (state) {
            await reportRootState(state, sessionID);
          } else {
            await reportSessionOf(sessionID);
          }
          break;
        }
        case "tool.execute.before":
        case "tool.execute.after":
        case "permission.replied":
        case "question.replied":
        case "question.rejected":
        case "session.compacted":
          await reportRootState(STATE.working, sessionID);
          break;
        case "permission.asked":
        case "question.asked":
          await reportRootState(STATE.blocked, sessionID);
          break;
        case "session.error":
          // Escape aborts a request without leaving the session blocked.
          if (properties.error?.name !== "MessageAbortedError") {
            await reportRootState(STATE.blocked, sessionID);
          }
          break;
        case "session.idle":
          await reportRootState(STATE.idle, sessionID);
          break;
      }
    },
  };
};

// V1 local run/Mini retain their server hooks. V1/V2 full TUIs own both
// selection and lifecycle, including when attached to a shared remote server.
export default {
  id: "shepr.opencode",
  server: SheprAgentStatePlugin,
  setup() {},
};
