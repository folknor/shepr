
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
