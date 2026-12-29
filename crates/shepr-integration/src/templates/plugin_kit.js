import net from "node:net";

const SOURCE = "@SOURCE@";
const METHOD_SESSION = "@METHOD_SESSION@";
const METHOD_STATE = "@METHOD_STATE@";
const START = @START_JS@;
const SOCKET_WAIT_MS = @SOCKET_WAIT_MS@;
const STATE = @STATES_JS@;
const MAX_SESSIONS = @TUI_MAX_RETAINED@;
@SEQ_UNITS_NOTE@
let draining;
let pendingSession;
let pendingState;

// Only a release pane of a shepr server has anything to report to. A worker
// hrafnar runs inherits the pane variables but is not the pane's agent.
function reportingEnabled() {
  return (
    !process.env.@ENV_WORKER@ &&
    process.env.@ENV_PROFILE@ === "@PROFILE_RELEASE@" &&
    process.env.@ENV_MARKER@ === "@ENV_MARKER_VALUE@" &&
    !!process.env.@ENV_SOCKET@ &&
    !!process.env.@ENV_PANE@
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
  const paneId = process.env.@ENV_PANE@;
  const socketPath = process.env.@ENV_SOCKET@;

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
