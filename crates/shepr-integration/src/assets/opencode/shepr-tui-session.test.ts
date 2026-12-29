import { afterEach, beforeEach, expect, jest, mock, setSystemTime, test } from "bun:test";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { expectContractTrace } from "../../contract_traces.ts";
import {
  assetTiming,
  createAssetScratchDir,
  flushMicrotasks,
  removeAssetScratchDir,
  restoreEnvironment,
  saveEnvironment,
} from "../../bun_test_support.ts";

// The plugin's timings are generated from shepr-integration's limits. They are
// read from the asset's text rather than exported by it: OpenCode-family
// loaders may treat every export of a plugin module as a plugin.
const TUI_SOURCE = await readFile(new URL("./shepr-tui-session.js", import.meta.url), "utf8");
const ROUTE_POLL_INTERVAL_MS = Number(assetTiming(TUI_SOURCE, "ROUTE_POLL_INTERVAL_MS"));
const RETRY_WAIT_MS = Number(assetTiming(TUI_SOURCE, "RETRY_WAIT_MS"));
const SOCKET_WAIT_MS = Number(assetTiming(TUI_SOURCE, "SOCKET_WAIT_MS"));
const SELECTION_RETRY_DELAYS_MS: number[] = JSON.parse(assetTiming(TUI_SOURCE, "SELECTION_RETRY_DELAYS_MS"));
const originalEnvironment = saveEnvironment([
  "SHEPR_ENV", "SHEPR_BUILD_PROFILE", "SHEPR_SOCKET_PATH", "SHEPR_PANE_ID",
  "HRAFNAR_WORKER_RUN",
]);

const requests: unknown[] = [];
const activeDisposers: Array<() => void> = [];
const activeScratchDirs: string[] = [];
const requestWaiters: Array<() => void> = [];
const stateWaiters: Array<() => void> = [];
let importCounter = 0;
let holdConnections = false;
let failConnections = false;
let refuseSelection = false;
const connections: Array<() => void> = [];

mock.module("node:net", () => ({
  default: {
    createConnection(_path: string, onConnect: () => void) {
      const handlers = new Map<string, (chunk?: string) => void>();
      const client = {
        destroyed: false,
        write(input: string) {
          if (client.destroyed) return;
          const request = JSON.parse(input.trim());
          requests.push(request);
          if (isRecord(request) && isRecord(request.params) && request.params.state !== undefined) {
            stateWaiters.shift()?.();
          }
          requestWaiters.shift()?.();
          const response = refuseSelection && request.method === "pane.report_agent_session"
            ? { id: request.id, error: { code: "invalid_agent" } }
            : { id: request.id, result: { type: "ok" } };
          queueMicrotask(() => {
            client.emit("data", "{");
            client.emit("data", JSON.stringify(response).slice(1) + "\n");
          });
        },
        setTimeout() {},
        on(event: string, handler: (chunk?: string) => void) {
          handlers.set(event, handler);
        },
        destroy() {
          client.destroyed = true;
        },
        emit(event: string, chunk?: string) {
          handlers.get(event)?.(chunk);
        },
      };
      if (holdConnections) connections.push(onConnect);
      else if (failConnections) queueMicrotask(() => client.emit("error"));
      else queueMicrotask(onConnect);
      return client;
    },
  },
}));

beforeEach(() => {
  jest.useFakeTimers();
  probeClock();
  requests.length = 0;
  requestWaiters.length = 0;
  stateWaiters.length = 0;
  holdConnections = false;
  failConnections = false;
  refuseSelection = false;
  connections.length = 0;
  process.env.SHEPR_BUILD_PROFILE = "release";
  process.env.SHEPR_ENV = "1";
  process.env.SHEPR_SOCKET_PATH = "test.sock";
  process.env.SHEPR_PANE_ID = "test:p1";
  delete process.env.HRAFNAR_WORKER_RUN;
});

afterEach(async () => {
  for (const dispose of activeDisposers.splice(0)) {
    dispose();
  }
  await Promise.all(
    activeScratchDirs.splice(0).map(removeAssetScratchDir),
  );
  restoreEnvironment(originalEnvironment);
  jest.useRealTimers();
});

async function loadPlugin(entry = "./shepr-tui-session.js") {
  importCounter += 1;
  const module = await import(`${entry}?test=${importCounter}`);
  return module.default;
}

function fakeApi() {
  const sessions = new Map<string, { id: string; parentID?: string }>();
  const statuses: Record<string, { type: string }> = {};
  const permissions: Array<{ id: string; sessionID: string; tool?: { messageID: string; callID: string } }> = [];
  const questions: typeof permissions = [];
  const messages = new Map<string, { info?: { error?: { name: string } }; parts: Array<object> }>();
  const listeners = new Map<string, Set<(event: object) => void>>();
  const calls: string[] = [];
  let current: { name: string; params?: { sessionID: string } } = { name: "home" };
  let dispose: (() => void) | undefined;
  activeDisposers.push(() => dispose?.());

  return {
    statuses, permissions, questions, messages, listeners, calls,
    emit(type: string, properties: object) {
      for (const receive of listeners.get(type) ?? []) receive({ type, properties });
    },
    api: {
      client: {
        session: {
          async get({ sessionID }: { sessionID: string }) {
            calls.push(`get:${sessionID}`);
            const data = sessions.get(sessionID);
            if (!data) throw new Error("session not found");
            return { data };
          },
          async status() { calls.push("status"); return { data: { ...statuses } }; },
          async message({ messageID }: { sessionID: string; messageID: string }) {
            calls.push(`message:${messageID}`);
            const data = messages.get(messageID);
            if (!data) throw new Error("message unavailable");
            return { data };
          },
        },
        permission: { async list() { return { data: [...permissions] }; } },
        question: { async list() { return { data: [...questions] }; } },
      },
      event: {
        on(type: string, receive: (event: object) => void) {
          if (!listeners.has(type)) listeners.set(type, new Set());
          listeners.get(type)!.add(receive);
          return () => listeners.get(type)!.delete(receive);
        },
      },
      route: {
        get current() {
          return current;
        },
      },
      state: {
        session: {
          get(sessionID: string) {
            return sessions.get(sessionID);
          },
        },
      },
      lifecycle: {
        onDispose(handler: () => void) {
          dispose = handler;
          return () => {};
        },
      },
    },
    addSession(session: { id: string; parentID?: string }) {
      sessions.set(session.id, session);
    },
    select(sessionID: string) {
      current = { name: "session", params: { sessionID } };
    },
    home() { current = { name: "home" }; },
    dispose() {
      dispose?.();
    },
  };
}

// Resolves with the requests sent up to and including the next one, so a
// report queued right behind it cannot leak into the caller's view.
function waitForNextRequest(): Promise<unknown[]> {
  return new Promise((resolve) => requestWaiters.push(() => resolve([...requests])));
}

function waitForStateReport(): Promise<void> {
  return new Promise((resolve) => stateWaiters.push(resolve));
}

// Advances fake time in route-poll sized steps, settling the report chains
// between steps. The plugin reads Date.now() as well as timers, so when the
// fake timers leave the clock alone it is moved to the end of each step before
// the timers fire.
let clockFollowsTimers = false;

function probeClock(): void {
  const before = Date.now();
  jest.advanceTimersByTime(10);
  clockFollowsTimers = Date.now() - before === 10;
}

function tick(step: number): void {
  if (clockFollowsTimers) jest.advanceTimersByTime(step);
  else {
    setSystemTime(new Date(Date.now() + step));
    jest.advanceTimersByTime(step);
  }
}

async function advanceTimers(milliseconds: number): Promise<void> {
  for (let elapsed = 0; elapsed < milliseconds; ) {
    const step = Math.min(ROUTE_POLL_INTERVAL_MS, milliseconds - elapsed);
    tick(step);
    elapsed += step;
    await flushReports();
  }
  await flushReports();
}

// Drives fake time until the awaited report arrives, returning as soon as it
// does so that reports queued behind it have not yet been sent.
async function settle<T>(report: Promise<T>, limitMs = 30_000): Promise<T> {
  let arrived = false;
  const arrival = report.then((value) => {
    arrived = true;
    return value;
  });
  await Promise.race([arrival, flushReports()]);
  for (let waited = 0; !arrived && waited < limitMs; waited += ROUTE_POLL_INTERVAL_MS) {
    tick(ROUTE_POLL_INTERVAL_MS);
    await Promise.race([arrival, flushReports()]);
  }
  if (!arrived) throw new Error("the expected report never arrived");
  return arrival;
}

async function flushReports(): Promise<void> {
  await flushMicrotasks(16);
}

test("stays passive in a hrafnar worker", async () => {
  process.env.HRAFNAR_WORKER_RUN = "997b4fcc-f9a3-438c-9efb-ae73263d7236";
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "session-a" });
  await plugin.tui(tui.api);
  tui.select("session-a");
  await advanceTimers(10 * ROUTE_POLL_INTERVAL_MS);
  expect(await plugin.setup(v2Api().api)).toBeUndefined();
  await flushReports();
  expect(requests).toEqual([]);

  // An empty marker is no marker.
  process.env.HRAFNAR_WORKER_RUN = "";
  const pane = fakeApi();
  pane.addSession({ id: "session-b" });
  await plugin.tui(pane.api);
  const dispatched = waitForNextRequest();
  pane.select("session-b");
  expect(await settle(dispatched)).toHaveLength(1);
});

test("reports a root session when only the local route changes", async () => {
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "session-a" });
  await plugin.tui(tui.api);

  const dispatched = waitForNextRequest();
  tui.select("session-a");
  const sent = await settle(dispatched);

  expect(sent).toHaveLength(1);
  expect(requestParam(sent[0], "agent_session_id")).toBe("session-a");
  expect(requestParam(sent[0], "session_start_source")).toBe("select");
  expect(requestParam(sent[0], "seq")).toBeUndefined();
  expectContractTrace("opencode_tui_v1", sent);
});

test("V2 TUI entry reports its selected root session", async () => {
  const installedRoot = await createAssetScratchDir("opencode-v2");
  activeScratchDirs.push(installedRoot);
  const pluginDirectory = join(installedRoot, "shepr-opencode");
  await mkdir(pluginDirectory);
  await writeFile(
    join(installedRoot, "shepr-tui-session.js"),
    await readFile(new URL("./shepr-tui-session.js", import.meta.url)),
  );
  await writeFile(
    join(pluginDirectory, "tui.js"),
    await readFile(new URL("./tui.js", import.meta.url)),
  );
  const plugin = await loadPlugin(pathToFileURL(join(pluginDirectory, "tui.js")).href);
  const tui = fakeApi();
  tui.addSession({ id: "v2-session" });
  await plugin.tui(tui.api);

  const dispatched = waitForNextRequest();
  tui.select("v2-session");
  const sent = await settle(dispatched);

  expect(sent).toHaveLength(1);
  expect(requestParam(sent[0], "agent_session_id")).toBe("v2-session");
  expect(requestParam(sent[0], "session_start_source")).toBe("select");
  expectContractTrace("opencode_tui_v2", sent);
  tui.dispose();
});

test("retries an initial selection while Shepr detects the process", async () => {
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "session-a" });
  tui.select("session-a");

  await plugin.tui(tui.api);
  await advanceTimers(2 * ROUTE_POLL_INTERVAL_MS);

  const selections = requests.filter((request) => requestParam(request, "state") === undefined);
  expect(selections.length).toBeGreaterThanOrEqual(2);
  expect(selections.every((request) => requestParam(request, "agent_session_id") === "session-a")).toBe(true);
});

test("does not report root sessions not selected by this TUI", async () => {
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "session-a" });
  tui.addSession({ id: "session-b" });
  tui.select("session-a");
  await plugin.tui(tui.api);

  await advanceTimers(ROUTE_POLL_INTERVAL_MS);

  expect(requests.length).toBeGreaterThan(0);
  expect(requests.every((request) => requestParam(request, "agent_session_id") === "session-a")).toBe(
    true,
  );
});

test("does not replace the root session with a selected child session", async () => {
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "root-session" });
  tui.addSession({ id: "child-session", parentID: "root-session" });
  tui.select("root-session");
  await plugin.tui(tui.api);
  await flushReports();

  tui.select("child-session");
  await advanceTimers(ROUTE_POLL_INTERVAL_MS);

  expect(requests.length).toBeGreaterThan(0);
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "root-session")).toBe(true);
});

test("stops route polling when the TUI plugin is disposed", async () => {
  const plugin = await loadPlugin();
  const tui = fakeApi();
  tui.addSession({ id: "session-a" });
  await plugin.tui(tui.api);
  tui.dispose();
  tui.select("session-a");

  await advanceTimers(ROUTE_POLL_INTERVAL_MS);

  expect(requests).toHaveLength(0);
});

function requestParam(request: unknown, name: string): unknown {
  if (!isRecord(request) || !isRecord(request.params)) {
    return undefined;
  }
  return request.params[name];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function v2Api() {
  const sessions = new Map([
    ["a", { id: "a" }],
    ["b", { id: "b" }],
    ["child", { id: "child", parentID: "a" }],
  ]);
  let route = { type: "session", sessionID: "a" };
  const listeners = new Set<(event: unknown) => void>();
  const permissions = new Map<string, Array<{ id: string }> | undefined>();
  const forms = new Map<string, Array<{ id: string }> | undefined>();
  return {
    api: {
      ui: { router: { current: () => route } },
      data: {
        session: {
          get: (id: string) => sessions.get(id),
          family: () => [...sessions.keys()],
          status: () => "idle",
          permission: { list: (id: string) => permissions.get(id) },
          form: { list: (id: string) => forms.get(id) },
        },
        listen: (handler: (event: unknown) => void) => {
          listeners.add(handler);
          return () => listeners.delete(handler);
        },
      },
    },
    select(sessionID: string) { route = { type: "session", sessionID }; },
    home() { route = { type: "home", sessionID: "" }; },
    emit(type: string, data?: object) {
      for (const listener of listeners) listener({ details: { type, data } });
    },
    listeners,
    sessions,
    permissions,
    forms,
  };
}

const states = () => requests.filter((r) => requestParam(r, "state") !== undefined)
  .map((r) => requestParam(r, "state"));

function familyApi() {
  const tui = fakeApi();
  tui.addSession({ id: "root" });
  tui.addSession({ id: "child", parentID: "root" });
  tui.addSession({ id: "sibling", parentID: "root" });
  tui.addSession({ id: "grandchild", parentID: "child" });
  tui.addSession({ id: "other" });
  tui.select("root");
  return tui;
}

test("V1 hydrates active descendants and keeps working until the whole family settles", async () => {
  const tui = familyApi();
  tui.statuses.child = { type: "busy" };
  tui.statuses.grandchild = { type: "retry" };
  tui.statuses.other = { type: "busy" };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("working");
  tui.emit("session.status", { sessionID: "child", status: { type: "idle" } });
  await flushReports();
  expect(states().at(-1)).toBe("working");
  tui.emit("session.status", { sessionID: "grandchild", status: { type: "idle" } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "root")).toBe(true);
});

test("V1 retains sibling blockers and cancellation does not finish an active parent", async () => {
  const tui = familyApi();
  tui.statuses.root = { type: "busy" };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  tui.emit("permission.asked", { id: "p", sessionID: "child" });
  tui.emit("question.asked", { id: "q", sessionID: "sibling", tool: { messageID: "m", callID: "call" } });
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  tui.emit("permission.replied", { requestID: "p", sessionID: "child" });
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  tui.emit("session.idle", { sessionID: "sibling" });
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  tui.emit("message.part.updated", { part: {
    type: "tool", sessionID: "sibling", messageID: "m", callID: "call", state: { status: "error" },
  } });
  await flushReports();
  expect(states().at(-1)).toBe("working");
  tui.emit("session.idle", { sessionID: "root" });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 hydration rejects aborted tool requests even if their session is busy again", async () => {
  for (const kind of ["permissions", "questions"] as const) {
    const tui = familyApi();
    tui.statuses.child = { type: "busy" };
    tui[kind].push({ id: "stale", sessionID: "child", tool: { messageID: "m", callID: "call" } });
    tui.messages.set("m", { info: { error: { name: "MessageAbortedError" } }, parts: [
      { type: "tool", callID: "call", state: { status: "error" } },
    ] });
    await (await loadPlugin()).tui(tui.api);
    await flushReports();
    expect(states().at(-1)).toBe("working");
    tui.dispose();
  }
});

test("V1 validates pending tools instead of assuming an idle owner has no requests", async () => {
  const tui = familyApi();
  tui.permissions.push({ id: "pending", sessionID: "child", tool: { messageID: "m", callID: "call" } });
  tui.messages.set("m", { parts: [{ type: "tool", callID: "call", state: { status: "running" } }] });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  tui.emit("message.part.updated", { part: {
    type: "tool", sessionID: "child", messageID: "m", callID: "call", state: { status: "error" },
  } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 replays completion and replies over a late initial snapshot", async () => {
  const tui = familyApi();
  let resolveStatus!: (result: { data: Record<string, { type: string }> }) => void;
  tui.api.client.session.status = () => new Promise((resolve) => { resolveStatus = resolve; });
  tui.permissions.push({ id: "p", sessionID: "child" });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states()).not.toContain("idle");
  tui.emit("session.idle", { sessionID: "child" });
  tui.emit("permission.replied", { sessionID: "child", requestID: "p" });
  resolveStatus({ data: { child: { type: "busy" } } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 retains replies received between failed hydration and its retry", async () => {
  const tui = familyApi();
  tui.permissions.push({ id: "p", sessionID: "child" });
  const status = tui.api.client.session.status;
  tui.api.client.session.status = async () => {
    tui.api.client.session.status = status;
    throw new Error("temporarily unavailable");
  };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  tui.emit("permission.replied", { sessionID: "child", requestID: "p" });
  await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
  expect(states().at(-1)).toBe("idle");
  expect(states()).not.toContain("blocked");
});

test("V1 deleted sessions cannot return through a late hydration snapshot", async () => {
  const tui = familyApi();
  let resolveStatus!: (result: { data: Record<string, { type: string }> }) => void;
  tui.api.client.session.status = () => new Promise((resolve) => { resolveStatus = resolve; });
  tui.permissions.push({ id: "p", sessionID: "child" });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  tui.emit("session.deleted", { info: { id: "child", parentID: "root" } });
  resolveStatus({ data: { child: { type: "busy" } } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 ignores stale hydration across A/B/A route changes and disposal", async () => {
  const tui = familyApi();
  let resolveOld!: (result: { data: Record<string, { type: string }> }) => void;
  const status = tui.api.client.session.status;
  tui.api.client.session.status = () => {
    tui.api.client.session.status = status;
    return new Promise((resolve) => { resolveOld = resolve; });
  };
  await (await loadPlugin()).tui(tui.api);
  tui.select("other");
  tui.emit("session.updated", { info: { id: "other" } });
  await flushReports();
  tui.select("root");
  tui.emit("session.updated", { info: { id: "root" } });
  await flushReports();
  requests.length = 0;
  resolveOld({ data: { root: { type: "busy" } } });
  await flushReports();
  expect(states()).not.toContain("working");
  tui.dispose();
  expect([...tui.listeners.values()].every((set) => set.size === 0)).toBe(true);
});

test("V1 a directly attached child owns its descendants, not its parent or siblings", async () => {
  const tui = familyApi();
  tui.select("child");
  tui.statuses.root = { type: "busy" };
  tui.statuses.sibling = { type: "busy" };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("idle");
  tui.emit("session.status", { sessionID: "grandchild", status: { type: "busy" } });
  await flushReports();
  expect(states().at(-1)).toBe("working");
  tui.select("grandchild");
  tui.emit("session.updated", { info: { id: "grandchild", parentID: "child" } });
  await flushReports();
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "child")).toBe(true);
});

test("V1 a terminal tool event during hydration cannot revive a cancelled blocker", async () => {
  const tui = familyApi();
  tui.questions.push({ id: "q", sessionID: "child", tool: { messageID: "m", callID: "call" } });
  let resolveMessage!: (result: { data: { parts: Array<object> } }) => void;
  tui.api.client.session.message = () => new Promise((resolve) => { resolveMessage = resolve; });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  tui.emit("message.part.updated", { part: {
    type: "tool", sessionID: "child", messageID: "m", callID: "call", state: { status: "error" },
  } });
  resolveMessage({ data: { parts: [{ type: "tool", callID: "call", state: { status: "running" } }] } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 unknown tool evidence remains blocked and retries failed message reads", async () => {
  const tui = familyApi();
  tui.permissions.push({ id: "p", sessionID: "child", tool: { messageID: "m", callID: "call" } });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  tui.messages.set("m", { parts: [{ type: "tool", callID: "call", state: { status: "error" } }] });
  await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
  expect(states().at(-1)).toBe("idle");
});

test("V1 request validation matches the exact tool and deduplicates message reads", async () => {
  const tui = familyApi();
  tui.permissions.push({ id: "p", sessionID: "child", tool: { messageID: "m", callID: "running" } });
  tui.questions.push({ id: "q", sessionID: "child", tool: { messageID: "m", callID: "finished" } });
  tui.messages.set("m", { parts: [
    { type: "tool", callID: "running", state: { status: "running" } },
    { type: "tool", callID: "finished", state: { status: "completed" } },
  ] });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  expect(tui.calls.filter((call) => call === "message:m")).toHaveLength(1);
  tui.emit("permission.replied", { sessionID: "child", requestID: "p" });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 reselecting an aborted request does not resurrect it or poll completed tools", async () => {
  const tui = familyApi();
  tui.permissions.push({ id: "p", sessionID: "child", tool: { messageID: "m", callID: "call" } });
  tui.messages.set("m", { parts: [{ type: "tool", callID: "call", state: { status: "error" } }] });
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  tui.select("other");
  tui.emit("session.updated", { info: { id: "other" } });
  await flushReports();
  tui.select("root");
  tui.emit("session.updated", { info: { id: "root" } });
  await flushReports();
  expect(states()).not.toContain("blocked");
  const reads = tui.calls.length;
  await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
  expect(tui.calls).toHaveLength(reads);
});

test("V1 home and selected-session deletion settle authority and retry a dropped idle report", async () => {
  for (const action of ["home", "delete"]) {
    const tui = familyApi();
    tui.statuses.root = { type: "busy" };
    await (await loadPlugin()).tui(tui.api);
    await flushReports();
    expect(states().at(-1)).toBe("working");
    failConnections = true;
    if (action === "home") {
      tui.home();
      tui.emit("session.updated", { info: { id: "root" } });
    } else tui.emit("session.deleted", { info: { id: "root" } });
    await flushReports();
    failConnections = false;
    await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
    expect(states().at(-1)).toBe("idle");
    tui.dispose();
  }
});

test("V1 a delayed home settlement cannot overwrite the next selected session", async () => {
  const tui = familyApi();
  tui.statuses.root = { type: "busy" };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  requests.length = 0;
  holdConnections = true;
  tui.home();
  tui.emit("session.updated", { info: { id: "root" } });
  await flushReports();
  expect(connections.length).toBeGreaterThan(0);
  tui.select("other");
  tui.emit("session.updated", { info: { id: "other" } });
  holdConnections = false;
  for (const connect of connections.splice(0)) connect();
  await flushReports();
  expect(requests.length).toBeGreaterThan(0);
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "other")).toBe(true);
  expect(states().at(-1)).toBe("idle");
});

test("V2 ignores events without data", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  requests.length = 0;
  expect(() => tui.emit("legacy.event")).not.toThrow();
  tui.emit("session.execution.started", { sessionID: "a" });
  await flushReports();
  expect(states()).toEqual(["working"]);
});

test("V2 completes and interrupts without legacy idle events", async () => {
  for (const terminal of ["succeeded", "interrupted", "failed"]) {
    const plugin = await loadPlugin();
    const tui = v2Api();
    const dispose = await plugin.setup(tui.api);
    activeDisposers.push(dispose);
    await flushReports();
    requests.length = 0;
    tui.emit("session.execution.started", { sessionID: "a" });
    tui.emit(`session.execution.${terminal}`, { sessionID: "a" });
    await flushReports();
    expect(states()).toEqual(["working", terminal === "failed" ? "blocked" : "idle"]);
    dispose();
  }
});

test("V2 aggregates root and child blockers and ignores other roots and child completion", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  requests.length = 0;
  tui.emit("session.execution.started", { sessionID: "a" });
  tui.emit("permission.asked", { sessionID: "a", id: "permission-a" });
  tui.emit("form.created", { form: { sessionID: "child", id: "form-child" } });
  tui.emit("permission.replied", { sessionID: "a", requestID: "permission-a" });
  tui.emit("session.execution.succeeded", { sessionID: "child" });
  tui.emit("session.execution.started", { sessionID: "b" });
  tui.emit("permission.asked", { sessionID: "b", id: "other" });
  await flushReports();
  expect(states().at(-1)).toBe("blocked");
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "a")).toBe(true);
  tui.emit("form.cancelled", { sessionID: "child", id: "form-child" });
  tui.emit("session.execution.succeeded", { sessionID: "a" });
  await flushReports();
  expect(states().slice(-2)).toEqual(["working", "idle"]);
});

test("V2 discards queued reports after selection changes and stops on disposal", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  requests.length = 0;
  tui.emit("session.execution.started", { sessionID: "a" });
  tui.select("b");
  tui.emit("session.execution.started", { sessionID: "b" });
  await flushReports();
  expect(requests.every((r) => requestParam(r, "agent_session_id") === "b")).toBe(true);
  requests.length = 0;
  tui.emit("session.execution.succeeded", { sessionID: "b" });
  tui.home();
  await flushReports();
  expect(requests).toHaveLength(0);
  dispose();
  expect(tui.listeners.size).toBe(0);
  tui.select("a");
  await advanceTimers(250);
  expect(requests).toHaveLength(0);
});

test("V2 reconciles late blocker hydration without reviving an already-replied request", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  tui.permissions.set("child", [{ id: "late" }]);
  await settle(waitForStateReport());
  expect(states().at(-1)).toBe("blocked");
  tui.emit("permission.replied", { sessionID: "child", requestID: "late" });
  await settle(waitForStateReport());
  expect(states().at(-1)).toBe("idle");
  tui.permissions.set("child", []);
  tui.forms.set("child", [{ id: "second" }]);
  await settle(waitForStateReport());
  expect(states().at(-1)).toBe("blocked");
  tui.sessions.delete("child");
  tui.emit("session.deleted", { sessionID: "child" });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V2 never writes a delayed connection after disposal or a session switch", async () => {
  for (const action of ["dispose", "switch"]) {
    const plugin = await loadPlugin();
    const tui = v2Api();
    holdConnections = true;
    requests.length = 0;
    const dispose = await plugin.setup(tui.api);
    activeDisposers.push(dispose);
    await flushReports();
    expect(connections.length).toBeGreaterThan(0);
    if (action === "dispose") dispose();
    else tui.select("b");
    holdConnections = false;
    for (const connect of connections.splice(0)) connect();
    await flushReports();
    expect(requests).toHaveLength(0);
    dispose();
  }
});

test("V2 settles a connection that never completes", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  holdConnections = true;
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  await advanceTimers(SOCKET_WAIT_MS);
  expect(connections.length).toBeGreaterThan(1);
  dispose();
});

test("V2 retries refused selections even after state was acknowledged", async () => {
  refuseSelection = true;
  const plugin = await loadPlugin();
  const tui = v2Api();
  activeDisposers.push(await plugin.setup(tui.api));
  await flushReports();
  for (const delay of SELECTION_RETRY_DELAYS_MS) {
    await advanceTimers(delay + 2 * ROUTE_POLL_INTERVAL_MS);
  }
  expect(states().at(-1)).toBe("idle");
  requests.length = 0;
  refuseSelection = false;
  await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
  expect(requests[0]).toMatchObject({ method: "pane.report_agent_session" });
  expect(states()).toEqual(["idle"]);
  requests.length = 0;
  await advanceTimers(RETRY_WAIT_MS * 2);
  expect(requests).toEqual([]);
});

test("V2 retains a failed final state across a route change between polls", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  activeDisposers.push(await plugin.setup(tui.api));
  await flushReports();
  for (const delay of SELECTION_RETRY_DELAYS_MS) {
    await advanceTimers(delay + 2 * ROUTE_POLL_INTERVAL_MS);
  }
  requests.length = 0;
  tui.emit("session.execution.started", { sessionID: "a" });
  await flushReports();
  holdConnections = true;
  tui.emit("session.execution.succeeded", { sessionID: "a" });
  await flushReports();
  expect(connections).toHaveLength(1);
  // Offset the retry timer from the route poll so neither trip home
  // starts a new generation that would itself send the latest state.
  await advanceTimers(ROUTE_POLL_INTERVAL_MS / 2);
  tui.home();
  connections.shift()?.();
  await flushReports();
  expect(states()).toEqual(["working"]);
  holdConnections = false;
  tui.select("a");
  await advanceTimers(RETRY_WAIT_MS - 1);
  tui.home();
  await advanceTimers(1);
  expect(states()).toEqual(["working"]);
  tui.select("a");
  await advanceTimers(RETRY_WAIT_MS + ROUTE_POLL_INTERVAL_MS);
  expect(states()).toEqual(["working", "idle"]);
});

test("V2 resends the latest state after a failed delivery", async () => {
  const plugin = await loadPlugin();
  const tui = v2Api();
  const dispose = await plugin.setup(tui.api);
  activeDisposers.push(dispose);
  await flushReports();
  // Exhaust the selection retry schedule so only the event report remains.
  await advanceTimers(SELECTION_RETRY_DELAYS_MS.reduce((sum, delay) => sum + delay, 0) + ROUTE_POLL_INTERVAL_MS);
  requests.length = 0;
  tui.emit("session.execution.started", { sessionID: "a" });
  await flushReports();
  failConnections = true;
  tui.emit("session.execution.succeeded", { sessionID: "a" });
  const resend = waitForStateReport();
  await advanceTimers(RETRY_WAIT_MS + 2 * ROUTE_POLL_INTERVAL_MS);
  failConnections = false;
  await settle(resend);
  expect(states().at(-1)).toBe("idle");
  dispose();
});


test("V1 unknown status kinds do not prevent snapshot hydration", async () => {
  const tui = familyApi();
  tui.statuses.root = { type: "future-status" };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  expect(states().at(-1)).toBe("idle");
  tui.emit("session.status", { sessionID: "root", status: { type: "busy" } });
  await flushReports();
  expect(states().at(-1)).toBe("working");
  tui.emit("session.status", { sessionID: "root", status: { type: "future-status" } });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});

test("V1 failed hydration bounds event retention by taking a fresh snapshot", async () => {
  const tui = familyApi();
  let attempts = 0;
  tui.api.client.session.status = async () => {
    attempts += 1;
    if (attempts === 1) throw new Error("snapshot unavailable");
    return { data: {} };
  };
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  for (let index = 0; index < 4097; index += 1) {
    tui.emit("session.updated", { info: { id: "root" } });
  }
  await flushReports();
  expect(attempts).toBe(2);
  expect(states().at(-1)).toBe("idle");
});

test("V1 deletion tombstones retire with a fresh context at their limit", async () => {
  const tui = familyApi();
  await (await loadPlugin()).tui(tui.api);
  await flushReports();
  for (let index = 0; index < 4097; index += 1) {
    tui.emit("session.deleted", { sessionID: `retired-${index}` });
  }
  await flushReports();
  expect(tui.calls.filter((call) => call === "status").length).toBe(2);
  expect(states().at(-1)).toBe("idle");
});

test("V2 bounds lagging replies and publishes the latest state after a stalled selection", async () => {
  // Each reply reconciles every retained one, so the shipped budget is too slow
  // to fill here. Run the same plugin with a small one.
  const limit = 8;
  const installedRoot = await createAssetScratchDir("opencode-v2-bound");
  activeScratchDirs.push(installedRoot);
  const bounded = join(installedRoot, "shepr-tui-session.js");
  const budget = `const MAX_RETAINED_EVENTS = ${assetTiming(TUI_SOURCE, "MAX_RETAINED_EVENTS")};`;
  expect(TUI_SOURCE).toContain(budget);
  await writeFile(bounded, TUI_SOURCE.replace(budget, `const MAX_RETAINED_EVENTS = ${limit};`));
  const plugin = await loadPlugin(pathToFileURL(bounded).href);
  const tui = v2Api();
  holdConnections = true;
  activeDisposers.push(await plugin.setup(tui.api));
  await flushReports();
  // The host cache lags every reply, so none of them converges.
  const replied = Array.from({ length: limit }, (_, i) => String(i));
  tui.permissions.set("a", ["old", ...replied].map((id) => ({ id })));
  for (const requestID of ["old", ...replied]) {
    tui.emit("permission.replied", { sessionID: "a", requestID });
  }
  expect(connections).toHaveLength(1);
  holdConnections = false;
  connections.shift()?.();
  await flushReports();
  // Overflow reconciles against the host snapshot, which still lists "old".
  expect(states()).toEqual(["blocked"]);
  tui.permissions.set("a", []);
  tui.emit("session.execution.succeeded", { sessionID: "a" });
  await flushReports();
  expect(states().at(-1)).toBe("idle");
});
