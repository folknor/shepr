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
// The start source of the report that selects the pane's session.
const SELECTION_START_SOURCE = START.select;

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

function paneEndpoint() {
  return {
    paneId: process.env.SHEPR_PANE_ID,
    socketPath: process.env.SHEPR_SOCKET_PATH,
  };
}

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
function seedSeq() {
  return Date.now() * 1000;
}

// Delivers one report: a state report, or with no `state` the selection of
// `sessionID` as the pane's session. Settles true on a matching success and
// false when it did not, so the caller can retry.
function requestOnce(sessionID, state, seq, isCurrent = () => true) {
  const { paneId, socketPath } = paneEndpoint();
  if (!paneId || !socketPath) {
    return Promise.resolve(true);
  }

  // A selection report has no seq; its id takes a clock reading in the seq's
  // unit instead, so the id keeps the `<source>:<seq>` shape of every hook.
  const request = {
    id: `${SOURCE}:${state === undefined ? seedSeq() : seq}`,
    method: state === undefined ? METHOD_SESSION : METHOD_STATE,
    params: {
      pane_id: paneId,
      source: SOURCE,
      agent_session_id: sessionID,
      ...(state === undefined ? { session_start_source: SELECTION_START_SOURCE } : { state, seq }),
    },
  };

  return new Promise((resolve) => {
    let settled = false;
    let timer;
    const settle = (delivered) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      client.destroy();
      resolve(delivered);
    };
    const client = net.createConnection(socketPath, () => {
      if (!isCurrent()) {
        settle(false);
        return;
      }
      client.write(`${JSON.stringify(request)}\n`);
    });

    // A plain timer, not socket.setTimeout, so a connection that never finishes
    // connecting still settles and cannot block later reports behind the queue.
    timer = setTimeout(() => settle(false), SOCKET_WAIT_MS);
    timer.unref?.();
    let reply = "";
    client.on("data", (chunk) => {
      reply += chunk;
      if (reply.length > 4096) return settle(false);
      const end = reply.indexOf("\n");
      if (end < 0) return;
      try {
        const answer = JSON.parse(reply.slice(0, end));
        settle(answer.id === request.id && answer.result?.type === "ok" && !answer.error);
      } catch {
        settle(false);
      }
    });
    client.on("error", () => settle(false));
    client.on("end", () => settle(false));
    client.on("close", () => settle(false));
  });
}

// Both lifecycle entries below share a counter and increment it once per
// report. The server plugin, the only other reporter under this source, uses
// the same unit and reports only for launch shapes that load no TUI plugin
// (`ownsLocalLifecycle`); nothing else keeps the two apart. Selection reports
// carry no seq at all.
const ROUTE_POLL_INTERVAL_MS = 100;
const RETRY_WAIT_MS = 500;
const REQUEST_WAIT_MS = 5000;
const SELECTION_RETRY_DELAYS_MS = [100, 400, 1000];
const MAX_RETAINED_EVENTS = 4096;

// One active write and one pending selection/state pair for the latest view.
function publicationQueue() {
  let running = false;
  let owner;
  let selection;
  let state;
  async function drain() {
    running = true;
    while (selection || state) {
      const send = selection ?? state;
      if (selection) selection = undefined;
      else state = undefined;
      try {
        await send();
      } catch {
        // A host callback can fail during disposal. Keep draining newer work.
      }
    }
    running = false;
  }
  return (revision, select, send) => {
    if (owner !== revision) {
      owner = revision;
      selection = state = undefined;
    }
    if (select) selection = send;
    else state = send;
    if (!running) void drain();
  };
}

export default {
  id: "shepr.opencode.session-selection",
  // Keep this plain object dependency-free: V1 and V2 expose different SDK
  // packages, but both loaders accept their own lifecycle entry on this object.
  setup,
  tui,
};

async function tui(api) {
  if (!reportingEnabled()) return;

  let disposed = false;
  let context;
  const dispatch = publicationQueue();

  function routeID() {
    const route = api.route.current;
    return route?.name === "session" ? route.params?.sessionID : undefined;
  }

  function current(ctx) {
    return !disposed && context === ctx && routeID() === ctx.route;
  }

  async function read(ctx, request) {
    const result = await request({
      signal: AbortSignal.any([ctx.controller.signal, AbortSignal.timeout(REQUEST_WAIT_MS)]),
      throwOnError: true,
    });
    if (!current(ctx) || result?.data === undefined) throw new Error("session data unavailable");
    return result.data;
  }

  // The first selected session owns this pane's subtree. Browsing descendants
  // keeps that boundary; directly attaching to a child does not claim siblings.
  function root(ctx, id) {
    const seen = new Set();
    while (typeof id === "string" && !seen.has(id) && !ctx.deleted.has(id)) {
      seen.add(id);
      if (id === ctx.boundary) return id;
      const session = ctx.sessions.get(id) ?? api.state.session.get(id);
      if (!session) return;
      if (!session.parentID) return id;
      id = session.parentID;
    }
  }

  async function resolveRoot(ctx, id) {
    const seen = new Set();
    while (typeof id === "string" && !seen.has(id) && !ctx.deleted.has(id)) {
      seen.add(id);
      if (id === ctx.boundary) return id;
      let session = ctx.sessions.get(id) ?? api.state.session.get(id);
      if (!session) {
        if (!ctx.lookups.has(id)) {
          const requestedID = id;
          const lookup = read(ctx, (options) => api.client.session.get({ sessionID: requestedID }, options));
          ctx.lookups.set(id, lookup);
          lookup.finally(() => ctx.lookups.delete(requestedID)).catch(() => {});
        }
        session = await ctx.lookups.get(id);
        if (ctx.deleted.has(id)) return;
        session = ctx.sessions.get(id) ?? session;
        if (session.id !== id) throw new Error("unexpected session identity");
        if (ctx.sessions.size >= MAX_RETAINED_EVENTS) throw new Error("session ancestry limit");
        ctx.sessions.set(id, session);
      }
      if (!session.parentID) return id;
      id = session.parentID;
    }
  }

  function owners(ctx) {
    return new Set([...ctx.statuses.keys(), ...[...ctx.blockers.values()].map((r) => r.sessionID)]);
  }

  function state(ctx) {
    if (ctx.settled) return STATE.idle;
    for (const request of ctx.blockers.values()) {
      if (root(ctx, request.sessionID) === ctx.selected) return STATE.blocked;
    }
    if (ctx.errors.has(ctx.selected)) return STATE.blocked;
    for (const id of ctx.statuses.keys()) {
      if (root(ctx, id) === ctx.selected) return STATE.working;
    }
    if (ctx.hydrated && [...owners(ctx)].every((id) => root(ctx, id) !== undefined)) return STATE.idle;
  }

  function publish(ctx, selection = false) {
    if (!current(ctx) || !ctx.selected) return;
    ctx.selectionPending ||= selection;
    dispatch(ctx, false, async () => {
      try {
        await sendLatest(ctx);
      } catch {
        if (current(ctx)) {
          ctx.lastState = undefined;
          ctx.retryAt = Date.now() + RETRY_WAIT_MS;
        }
      }
    });
  }

  async function sendLatest(ctx) {
    const selected = ctx.selected;
    const isCurrent = () => current(ctx) && !!selected && ctx.selected === selected &&
      (ctx.settled || root(ctx, ctx.route) === selected);
    if (!isCurrent()) return;
    if (ctx.selectionPending) {
      if (!await requestOnce(selected, undefined, undefined, isCurrent)) {
        ctx.retryAt = Date.now() + RETRY_WAIT_MS;
        return;
      }
      if (!isCurrent()) return;
      ctx.selectionPending = false;
      ctx.lastState = undefined;
    }
    const value = state(ctx);
    if (value === undefined || value === ctx.lastState) return;
    const delivered = await requestOnce(selected, value, nextReportSeq(), isCurrent);
    if (!isCurrent()) return;
    ctx.lastState = delivered ? value : undefined;
    if (!delivered) ctx.retryAt = Date.now() + RETRY_WAIT_MS;
  }

  function retire(ctx, route) {
    ctx?.controller?.abort();
    context = ctx?.selected
      ? { route, selected: ctx.selected, settled: true, retryAt: Infinity }
      : undefined;
    if (context) publish(context);
  }

  function reconcile(ctx) {
    if (!current(ctx)) return;
    publish(ctx);
    if (ctx.resolving) {
      ctx.resolveAgain = true;
      return;
    }
    ctx.resolving = true;
    void (async () => {
      const ancestor = await resolveRoot(ctx, ctx.route);
      if (!current(ctx) || !ancestor) return;
      const selected = ancestor === ctx.boundary ? ctx.boundary : ctx.route;
      if (selected !== ctx.selected) {
        ctx.boundary = selected;
        ctx.selected = selected;
        publish(ctx, true);
      }
      // Fetch ancestry only for active/request-bearing sessions, not historical trees.
      await Promise.all([...owners(ctx)].map((id) => resolveRoot(ctx, id)));
      if (current(ctx)) publish(ctx);
    })().catch(() => {
      if (current(ctx)) ctx.retryAt = Date.now() + RETRY_WAIT_MS;
    }).finally(() => {
      ctx.resolving = false;
      if (ctx.resolveAgain) {
        ctx.resolveAgain = false;
        reconcile(ctx);
      }
    });
  }

  function clearRequests(ctx, matches) {
    for (const [key, request] of ctx.blockers) if (matches(request)) ctx.blockers.delete(key);
  }

  function terminalTool(part) {
    return part?.type === "tool" && ["completed", "error"].includes(part.state?.status);
  }

  function apply(ctx, event) {
    const data = event.properties;
    if (!data) return;
    if (event.type === "message.part.updated") {
      const part = data.part;
      if (terminalTool(part)) {
        clearRequests(ctx, (r) => r.sessionID === part.sessionID &&
          r.tool?.messageID === part.messageID && r.tool?.callID === part.callID);
      }
      return;
    }
    const id = data.sessionID ?? data.info?.id;
    if (typeof id !== "string" || ctx.deleted.has(id)) return;
    switch (event.type) {
      case "session.created":
      case "session.updated":
        if (data.info) ctx.sessions.set(id, data.info);
        break;
      case "session.deleted":
        ctx.deleted.add(id);
        ctx.sessions.delete(id);
        ctx.statuses.delete(id);
        ctx.errors.delete(id);
        clearRequests(ctx, (r) => r.sessionID === id);
        if (ctx.selected === id) retire(ctx, ctx.route);
        break;
      case "session.status":
      case "session.idle": {
        const status = event.type === "session.idle" ? "idle" : data.status?.type;
        if (status === "busy" || status === "retry") {
          ctx.statuses.set(id, status);
          ctx.errors.delete(id);
        } else if (typeof status === "string") {
          // Unknown status kinds follow the same idle projection as snapshots.
          ctx.statuses.delete(id);
          ctx.errors.delete(id);
        }
        break;
      }
      case "session.error":
        if (data.error?.name !== "MessageAbortedError") ctx.errors.add(id);
        break;
      case "permission.asked":
      case "question.asked":
        if (typeof data.id === "string") ctx.blockers.set(`${event.type.split(".")[0]}:${data.id}`, data);
        break;
      case "permission.replied":
      case "question.replied":
      case "question.rejected":
        ctx.blockers.delete(`${event.type.split(".")[0]}:${data.requestID}`);
        break;
    }
  }

  async function hydrate(ctx) {
    if (!current(ctx) || ctx.loading) return;
    ctx.loading = true;
    try {
      const [statuses, permissions, questions] = await Promise.all([
        read(ctx, (options) => api.client.session.status(undefined, options)),
        read(ctx, (options) => api.client.permission.list(undefined, options)),
        read(ctx, (options) => api.client.question.list(undefined, options)),
      ]);
      if (!statuses || typeof statuses !== "object" || Array.isArray(statuses) ||
          !Object.values(statuses).every((s) => typeof s?.type === "string") ||
          !Array.isArray(permissions) || !Array.isArray(questions)) {
        throw new Error("incomplete session snapshot");
      }
      if (Object.keys(statuses).length > MAX_RETAINED_EVENTS ||
          permissions.length + questions.length > MAX_RETAINED_EVENTS) {
        throw new Error("session snapshot limit");
      }
      const messages = new Map();
      const blockers = new Map();
      let validated = true;
      await Promise.all([["permission", permissions], ["question", questions]].flatMap(([kind, requests]) =>
        requests.map(async (request) => {
          if (ctx.deleted.has(request.sessionID)) return;
          if (request.tool) {
            const { messageID, callID } = request.tool;
            const key = `${request.sessionID}:${messageID}`;
            if (!messages.has(key)) messages.set(key, read(ctx, (options) => api.client.session.message({
              sessionID: request.sessionID, messageID,
            }, options)));
            try {
              const message = await messages.get(key);
              const part = message.parts?.find((p) => p.type === "tool" && p.callID === callID);
              // OpenCode can retain pending requests after abort. Status alone is
              // insufficient: the same session may already be running a new turn.
              if (terminalTool(part)) return;
            } catch {
              validated = false;
            }
          }
          if (!ctx.deleted.has(request.sessionID)) blockers.set(`${kind}:${request.id}`, request);
        })));
      if (!current(ctx)) return;
      ctx.statuses = new Map(Object.entries(statuses)
        .filter(([id, status]) => !ctx.deleted.has(id) && (status.type === "busy" || status.type === "retry")));
      ctx.blockers = blockers;
      // Preserve deltas until hydration succeeds, including retry backoff:
      // a later snapshot must not revive a replied or cancelled request.
      for (const event of ctx.events) apply(ctx, event);
      ctx.hydrated = validated;
      if (!validated) ctx.retryAt = Date.now() + RETRY_WAIT_MS;
      reconcile(ctx);
    } catch {
      if (current(ctx)) ctx.retryAt = Date.now() + RETRY_WAIT_MS;
    } finally {
      ctx.loading = false;
      if (ctx.hydrated) ctx.events = [];
    }
  }

  function syncSelection(reset = false) {
    if (disposed) return;
    const id = routeID();
    if (reset || id !== context?.route) {
      if (typeof id !== "string" || !id) {
        retire(context, id);
        return;
      }
      const boundary = context?.settled ? undefined : context?.selected;
      context?.controller?.abort();
      const ctx = {
        route: id, boundary, controller: new AbortController(), sessions: new Map(), lookups: new Map(),
        statuses: new Map(), blockers: new Map(), errors: new Set(), deleted: new Set(),
        events: [], hydrated: false, loading: false, resolving: false,
        retryAt: Infinity, selectionAt: 0, retryIndex: 0,
      };
      context = ctx;
      reconcile(ctx);
      void hydrate(ctx);
    }
    const ctx = context;
    if (!ctx) return;
    if (!ctx.settled && ctx.selected && Date.now() >= ctx.selectionAt) {
      publish(ctx, true);
      const delay = SELECTION_RETRY_DELAYS_MS[ctx.retryIndex++];
      ctx.selectionAt = delay === undefined ? Infinity : Date.now() + delay;
    }
    if (Date.now() >= ctx.retryAt) {
      ctx.retryAt = Infinity;
      if (ctx.settled) publish(ctx);
      else {
        if (!ctx.hydrated) void hydrate(ctx);
        reconcile(ctx);
      }
    }
  }

  const subscriptions = [
    "session.created", "session.updated", "session.deleted", "session.status", "session.idle", "session.error",
    "permission.asked", "permission.replied", "question.asked", "question.replied", "question.rejected",
    "message.part.updated",
  ].map((type) => api.event.on(type, (event) => {
    if (type === "message.part.updated" && !terminalTool(event.properties?.part)) return;
    syncSelection();
    let ctx = context;
    if (!ctx || ctx.settled) return;
    // Persistent failures cannot retain unbounded deltas or tombstones. A new
    // context aborts old reads and takes a fresh snapshot before reporting idle.
    if (ctx.events.length >= MAX_RETAINED_EVENTS || ctx.deleted.size >= MAX_RETAINED_EVENTS ||
        ctx.sessions.size >= MAX_RETAINED_EVENTS || ctx.errors.size >= MAX_RETAINED_EVENTS ||
        ctx.statuses.size >= MAX_RETAINED_EVENTS || ctx.blockers.size >= MAX_RETAINED_EVENTS) {
      syncSelection(true);
      ctx = context;
      if (!ctx || ctx.settled) return;
    }
    if (ctx.loading || !ctx.hydrated) ctx.events.push(event);
    apply(ctx, event);
    reconcile(ctx);
  }));
  for (const type of ["server.connected", "server.instance.disposed", "global.disposed"]) {
    subscriptions.push(api.event.on(type, () => syncSelection(true)));
  }
  const poll = setInterval(syncSelection, ROUTE_POLL_INTERVAL_MS);
  api.lifecycle.onDispose(() => {
    disposed = true;
    context?.controller?.abort();
    clearInterval(poll);
    for (const unsubscribe of subscriptions) unsubscribe();
  });
  syncSelection();
}

function setup(api) {
  if (!reportingEnabled()) return;

  let disposed = false;
  let selected;
  let generation = 0;
  const dispatch = publicationQueue();
  let retryIndex = 0;
  let nextSelectionAt = 0;
  let selectionFailed = false;
  let state = STATE.idle;
  let retryTimer;
  const sessions = new Map();
  let blockers = new Map();
  // Event callbacks may precede cache updates. Retain each delta until the
  // cache reflects it or the delta budget forces a fresh snapshot.
  const blockerChanges = new Map();

  function root(id) {
    const seen = new Set();
    while (typeof id === "string" && !seen.has(id)) {
      seen.add(id);
      const session = api.data.session.get(id) ?? sessions.get(id);
      if (!session) return;
      if (!session.parentID) return id;
      id = session.parentID;
    }
  }

  function current() {
    const route = api.ui.router.current();
    return route.type === "session" ? root(route.sessionID) : undefined;
  }

  // Selection and lifecycle use one queue. Recheck attribution at dispatch,
  // not just when receiving the event, and reject A -> B -> A stale work too.
  function enqueue(value) {
    const sessionID = selected;
    const revision = generation;
    const isCurrent = () => !disposed && revision === generation && !!sessionID && current() === sessionID;
    dispatch(revision, value === undefined, async () => {
      const delivered = isCurrent() && await requestOnce(
        sessionID, value, value === undefined ? undefined : nextReportSeq(), isCurrent,
      );
      // A transient route change can disappear before the next poll.
      // Only a new generation or disposal cancels this delivery retry.
      if (disposed || revision !== generation || !sessionID) return;
      if (value === undefined) selectionFailed = !delivered;
      if (!delivered) scheduleStateRetry();
    });
  }

  // A dropped report must not strand the pane on a stale state once the
  // selection retry schedule has run out: resend the latest state until the
  // socket accepts it or the selection is no longer current.
  function scheduleStateRetry() {
    if (disposed || retryTimer) return;
    retryTimer = setTimeout(() => {
      retryTimer = undefined;
      // An acknowledged state can still be waiting for its selection.
      if (selectionFailed) enqueue(undefined);
      publish();
    }, RETRY_WAIT_MS);
    retryTimer.unref?.();
  }

  function publish() {
    enqueue(blockers.size ? STATE.blocked : state);
  }

  function changeBlocker(id, kind, requestID, present) {
    if (typeof requestID !== "string") return;
    const key = `${kind}:${requestID}`;
    if (blockerChanges.size >= MAX_RETAINED_EVENTS && !blockerChanges.has(key)) {
      // Fall back to the host snapshot if deltas never converge.
      blockerChanges.clear();
      blockers.clear();
      reconcileBlockers();
    }
    blockerChanges.set(key, { id, kind, present });
    if (present) blockers.set(key, id);
    else blockers.delete(key);
  }

  function reconcileBlockers() {
    const next = new Map();
    const hydrated = new Set();
    const members = new Set([selected, ...blockers.values(), ...api.data.session.family(selected)]);
    for (const member of members) {
      if (next.size >= MAX_RETAINED_EVENTS) break;
      if (root(member) !== selected) continue;
      for (const kind of ["permission", "form"]) {
        const items = api.data.session[kind].list(member);
        if (items === undefined) {
          for (const [key, owner] of blockers) {
            if (owner === member && key.startsWith(`${kind}:`)) next.set(key, owner);
          }
          continue;
        }
        hydrated.add(`${kind}:${member}`);
        for (const item of items) {
          next.set(`${kind}:${item.id}`, member);
          if (next.size >= MAX_RETAINED_EVENTS) break;
        }
      }
    }
    for (const [key, change] of blockerChanges) {
      if (hydrated.has(`${change.kind}:${change.id}`) && next.has(key) === change.present) {
        blockerChanges.delete(key);
      } else if (change.present) {
        next.set(key, change.id);
      } else {
        next.delete(key);
      }
    }
    const changed = (blockers.size > 0) !== (next.size > 0);
    blockers = next;
    return changed;
  }

  function syncSelection() {
    if (disposed) return;
    const id = current();
    if (id !== selected) {
      selected = id;
      generation += 1;
      retryIndex = 0;
      nextSelectionAt = 0;
      selectionFailed = false;
      blockers.clear();
      blockerChanges.clear();
      if (id) {
        state = api.data.session.status(id) === "running" ? STATE.working : STATE.idle;
      }
    }
    if (!id) return;
    const blockersChanged = reconcileBlockers();
    if (Date.now() < nextSelectionAt) {
      if (blockersChanged) publish();
      return;
    }
    enqueue(undefined);
    publish();
    const delay = SELECTION_RETRY_DELAYS_MS[retryIndex++];
    nextSelectionAt = delay === undefined ? Number.POSITIVE_INFINITY : Date.now() + delay;
  }

  function receive({ details: event }) {
    if (disposed) return;
    const data = event.data;
    if (data == null) return;
    if (event.type === "session.created") {
      if (sessions.size >= MAX_RETAINED_EVENTS) sessions.clear();
      sessions.set(data.sessionID, { id: data.sessionID, parentID: data.parentID });
    }
    if (event.type === "session.deleted") {
      const affected = data.sessionID === selected || [...blockers.values()].includes(data.sessionID);
      sessions.delete(data.sessionID);
      // Deletion is delivered after the cache can remove the session. Use
      // stored ownership rather than looking up the deleted child's ancestry.
      for (const [key, owner] of blockers) if (owner === data.sessionID) blockers.delete(key);
      for (const [key, change] of blockerChanges) {
        if (change.id === data.sessionID) blockerChanges.delete(key);
      }
      syncSelection();
      if (selected && affected) publish();
      return;
    }
    syncSelection();
    const id = event.type === "form.created" ? data.form.sessionID : data.sessionID;
    if (!selected || root(id) !== selected) return;
    switch (event.type) {
      case "permission.asked":
        changeBlocker(id, "permission", data.id, true);
        break;
      case "permission.replied":
        changeBlocker(id, "permission", data.requestID, false);
        break;
      case "form.created":
        changeBlocker(id, "form", data.form.id, true);
        break;
      case "form.replied":
      case "form.cancelled":
        changeBlocker(id, "form", data.id, false);
        break;
      case "session.execution.started":
        if (id !== selected) return;
        state = STATE.working;
        break;
      case "session.execution.succeeded":
      case "session.execution.interrupted":
        if (id !== selected) return;
        state = STATE.idle;
        break;
      case "session.execution.failed":
        if (id !== selected) return;
        state = STATE.blocked;
        break;
      default:
        return;
    }
    publish();
  }

  const unsubscribe = api.data.listen(receive);
  syncSelection();
  const poll = setInterval(syncSelection, ROUTE_POLL_INTERVAL_MS);
  return () => {
    disposed = true;
    generation += 1;
    clearTimeout(retryTimer);
    clearInterval(poll);
    unsubscribe();
    sessions.clear();
    blockers.clear();
    blockerChanges.clear();
  };
}
