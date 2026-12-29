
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
