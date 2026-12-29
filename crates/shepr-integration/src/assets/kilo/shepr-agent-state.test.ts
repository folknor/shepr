import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import { readFile } from "node:fs/promises";
import { assetTiming } from "../../bun_test_support.ts";

const source = await readFile(new URL("./shepr-agent-state.js", import.meta.url), "utf8");
const sessionLimit = Number(assetTiming(source, "MAX_SESSIONS"));
const originalEnvironment = {
  SHEPR_ENV: process.env.SHEPR_ENV,
  SHEPR_BUILD_PROFILE: process.env.SHEPR_BUILD_PROFILE,
  SHEPR_PANE_ID: process.env.SHEPR_PANE_ID,
  SHEPR_SOCKET_PATH: process.env.SHEPR_SOCKET_PATH,
  HRAFNAR_WORKER_RUN: process.env.HRAFNAR_WORKER_RUN,
};

const originalArgv = process.argv;

const requests: unknown[] = [];
const clients: FakeClient[] = [];
let holdResponse = false;
let importCounter = 0;

type FakeClient = {
  emit: (event: string) => void;
};

mock.module("node:net", () => ({
  default: {
    createConnection(_path: string, onConnect: () => void) {
      const handlers = new Map<string, () => void>();
      const client = {
        write(input: string) {
          requests.push(JSON.parse(input.trim()));
          if (!holdResponse) queueMicrotask(() => client.emit("data"));
        },
        on(event: string, handler: () => void) {
          handlers.set(event, handler);
        },
        destroy() {},
        emit(event: string) {
          handlers.get(event)?.();
        },
      };
      clients.push(client);
      queueMicrotask(onConnect);
      return client;
    },
  },
}));

beforeEach(() => {
  requests.length = 0;
  clients.length = 0;
  holdResponse = false;
  process.env.SHEPR_BUILD_PROFILE = "release";
  process.env.SHEPR_ENV = "1";
  process.env.SHEPR_SOCKET_PATH = "test.sock";
  process.env.SHEPR_PANE_ID = "test:p1";
  delete process.env.HRAFNAR_WORKER_RUN;
});

afterEach(() => {
  process.argv = originalArgv;
  for (const [name, value] of Object.entries(originalEnvironment)) {
    if (value === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = value;
    }
  }
});

async function loadPlugin() {
  importCounter += 1;
  const { SheprAgentStatePlugin } = await import(`./shepr-agent-state.js?test=${importCounter}`);
  return SheprAgentStatePlugin();
}

test("stays passive in a hrafnar worker", async () => {
  process.env.HRAFNAR_WORKER_RUN = "";
  expect(await loadPlugin()).not.toEqual({});
  process.env.HRAFNAR_WORKER_RUN = "997b4fcc-f9a3-438c-9efb-ae73263d7236";
  expect(await loadPlugin()).toEqual({});
});

test("reports session IDs from info.id and sessionID payloads", async () => {
  const plugin = await loadPlugin();

  await plugin.event({
    event: { type: "session.created", properties: { info: { id: "info-session" } } },
  });
  await plugin.event({
    event: { type: "session.updated", properties: { sessionID: "field-session" } },
  });

  expect(requests.map(requestMethod)).toEqual([
    "pane.report_agent_session",
    "pane.report_agent_session",
  ]);
  expect(requests.map((request) => requestParam(request, "agent_session_id"))).toEqual([
    "info-session",
    "field-session",
  ]);
  expect(requests.map((request) => requestParam(request, "session_start_source"))).toEqual([
    "startup",
    "startup",
  ]);
  expect(requestSeq(requests[1])).toBe((requestSeq(requests[0]) as number) + 1);
});

test("routes child permission events to the root session with either ID shape", async () => {
  const plugin = await loadPlugin();

  await plugin.event({
    event: {
      type: "session.created",
      properties: { info: { id: "child-session", parentID: "root-session" } },
    },
  });
  await plugin.event({
    event: { type: "permission.asked", properties: { sessionID: "child-session" } },
  });

  expect(requests.map(requestMethod)).toEqual([
    "pane.report_agent",
  ]);
  expect(requests.map((request) => requestParam(request, "agent_session_id"))).toEqual([
    "root-session",
  ]);
  expect(requests.map((request) => requestParam(request, "state"))).toEqual(["blocked"]);
});

test("the TUI worker and local launches own the pane, shared servers and remote do not", async () => {
  // The default TUI runs the plugin in a Bun Web Worker whose argv carries no
  // arguments, so the gate sees none and owns the pane.
  process.argv = ["bun", "/$bunfs/root/src/cli/tui/worker.js"];
  expect((await loadPlugin()).event).toBeFunction();
  for (const args of [
    [], ["run"], ["--mini"], ["--print-logs", "--log-level", "DEBUG", "run"], ["run", "--", "--attach"],
  ]) {
    process.argv = ["bun", "/$bunfs/root/src/index.js", ...args];
    expect((await loadPlugin()).event).toBeFunction();
  }
  for (const args of [
    ["remote"], ["--log-level=DEBUG", "remote"], ["serve"], ["acp"], ["attach", "http://localhost:4096"],
    ["console"], ["daemon"], ["web"], ["run", "--attach", "http://localhost:4096"],
    ["--mini", "--attach=http://localhost:4096"],
  ]) {
    process.argv = ["bun", "/$bunfs/root/src/index.js", ...args];
    expect(await loadPlugin()).toEqual({});
  }
  expect(requests).toHaveLength(0);
});

test("default-exports a module descriptor whose server is the plugin", async () => {
  importCounter += 1;
  const module = await import(`./shepr-agent-state.js?test=${importCounter}`);
  expect(module.default.id).toBe("shepr.kilo");
  expect(module.default.server).toBe(module.SheprAgentStatePlugin);
  expect(Object.keys(module.default).sort()).toEqual(["id", "server"]);
  expect(requests).toHaveLength(0);
  const hooks = await module.default.server();
  await hooks["chat.message"]({ sessionID: "descriptor-root" });
  expect(requests.map(requestMethod)).toEqual(["pane.report_agent"]);
  expect(requestParam(requests[0], "state")).toBe("working");
});

function requestSeq(request: unknown): unknown {
  return requestParam(request, "seq");
}

function requestMethod(request: unknown): unknown {
  return isRecord(request) ? request.method : undefined;
}

function requestParam(request: unknown, name: string): unknown {
  if (!isRecord(request) || !isRecord(request.params)) {
    return undefined;
  }
  return request.params[name];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

for (const profile of ["dev", "unknown", undefined]) {
  test(`release plugin rejects ${profile ?? "missing"} pane profile`, async () => {
    const previous = process.env.SHEPR_BUILD_PROFILE;
    try {
      if (profile === undefined) delete process.env.SHEPR_BUILD_PROFILE;
      else process.env.SHEPR_BUILD_PROFILE = profile;
      expect(await loadPlugin()).toEqual({});
      expect(requests).toEqual([]);
    } finally {
      if (previous === undefined) delete process.env.SHEPR_BUILD_PROFILE;
      else process.env.SHEPR_BUILD_PROFILE = previous;
    }
  });
}


test("deletion retires child ancestry before an id is reused", async () => {
  const plugin = await loadPlugin();
  await plugin.event({ event: {
    type: "session.created", properties: { info: { id: "reused", parentID: "old-root" } },
  } });
  await plugin.event({ event: {
    type: "session.deleted", properties: { info: { id: "reused", parentID: "old-root" } },
  } });
  await plugin.event({ event: {
    type: "permission.asked", properties: { sessionID: "reused" },
  } });
  expect(requests.map((request) => requestParam(request, "agent_session_id"))).toEqual(["reused"]);
});

test("cycles and lost child ancestry cannot claim the pane", async () => {
  const plugin = await loadPlugin();
  const child = (id: string, parentID: string) => plugin.event({ event: {
    type: "session.created", properties: { info: { id, parentID } },
  } });
  const ask = (sessionID: string) => plugin.event({ event: {
    type: "permission.asked", properties: { sessionID },
  } });
  await child("a", "b");
  await child("b", "a");
  await ask("a");
  for (let index = 0; index <= sessionLimit; index++) await child(String(index), "root");
  await ask("0");
  await ask(String(sessionLimit));
  expect(requests).toHaveLength(0);
  await plugin.event({ event: { type: "session.updated", properties: { info: { id: "root" } } } });
  await ask(String(sessionLimit));
  expect(requests.map((r) => requestParam(r, "agent_session_id"))).toEqual(["root", "root"]);
});

test("a held write retains the next start and only its latest state", async () => {
  const plugin = await loadPlugin();
  holdResponse = true;
  const event = (type: string, sessionID: string) => plugin.event({ event: {
    type, properties: { sessionID },
  } });
  const first = event("session.created", "a");
  await Promise.resolve();
  const burst = [event("session.created", "b")];
  for (let i = 0; i < 1000; i++) burst.push(event("permission.asked", "b"));
  burst.push(event("session.idle", "b"));
  burst.push(event("permission.asked", "a"));
  holdResponse = false;
  clients[0]?.emit("data");
  await Promise.all([first, ...burst]);
  expect(requests.map((r) => requestParam(r, "agent_session_id"))).toEqual(["a", "b", "b"]);
  expect(requestParam(requests.at(-1), "state")).toBe("idle");
});
