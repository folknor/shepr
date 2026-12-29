import { afterEach, expect, jest, test } from "bun:test";
import { readFile, rm } from "node:fs/promises";
import { createServer, type Server } from "node:net";
import { join } from "node:path";
import { expectContractTrace } from "../contract_traces.ts";
import {
  assetTiming,
  createAssetScratchDir,
  flushMicrotasks,
  nextEventLoopTurn,
  removeAssetScratchDir,
} from "../bun_test_support.ts";

const PI_SOURCE = await readFile(new URL("./pi/shepr-agent-state.ts", import.meta.url), "utf8");
const SOCKET_WAIT_MS = Number(assetTiming(PI_SOURCE, "SOCKET_WAIT_MS"));

const originalArgv = process.argv;
const originalEnvironment = {
  SHEPR_ENV: process.env.SHEPR_ENV,
  SHEPR_BUILD_PROFILE: process.env.SHEPR_BUILD_PROFILE,
  SHEPR_PANE_ID: process.env.SHEPR_PANE_ID,
  SHEPR_SOCKET_PATH: process.env.SHEPR_SOCKET_PATH,
  OMPCODE: process.env.OMPCODE,
  HRAFNAR_WORKER_RUN: process.env.HRAFNAR_WORKER_RUN,
};

let server: Server | undefined;
let socketPath: string | undefined;
const activeScratchDirs: string[] = [];
const progressWaiters: Array<() => void> = [];
let importCounter = 0;

function signalProgress() {
  for (const resolve of progressWaiters.splice(0)) resolve();
}

afterEach(async () => {
  await new Promise<void>((resolve, reject) => {
    if (!server) {
      resolve();
      return;
    }
    server.close((error) => (error ? reject(error) : resolve()));
  });
  server = undefined;

  if (socketPath) {
    await rm(socketPath, { force: true });
    socketPath = undefined;
  }
  for (const directory of activeScratchDirs.splice(0)) {
    await removeAssetScratchDir(directory);
  }

  process.argv = originalArgv;
  for (const [name, value] of Object.entries(originalEnvironment)) {
    if (value === undefined) {
      delete process.env[name];
    } else {
      process.env[name] = value;
    }
  }
  jest.useRealTimers();
});

const integrations = [
  { name: "Pi", modulePath: "./pi/shepr-agent-state.ts" },
  { name: "Oh My Pi", modulePath: "./omp/shepr-agent-state.ts" },
] as const;

function importFresh(modulePath: string) {
  importCounter += 1;
  return import(`${modulePath}?test=${importCounter}`);
}

type Handler = (event: unknown, context: unknown) => unknown;

function createExtensionHarness() {
  const handlers = new Map<string, Handler>();
  return {
    handlers,
    pi: {
      on(event: string, handler: Handler) {
        handlers.set(event, handler);
      },
    },
  };
}

function configureIntegrationEnvironment(recordingSocketPath: string) {
  // Tests may run inside an OMP shell or a hrafnar worker; the cases about
  // those opt in explicitly.
  delete process.env.OMPCODE;
  delete process.env.HRAFNAR_WORKER_RUN;
  process.env.SHEPR_BUILD_PROFILE = "release";
  process.env.SHEPR_ENV = "1";
  process.env.SHEPR_SOCKET_PATH = recordingSocketPath;
  process.env.SHEPR_PANE_ID = "test:p1";
}

function successReply(input: string) {
  return JSON.stringify({ id: JSON.parse(input).id, result: { type: "ok" } }) + "\n";
}

async function startRecordingServer(name: string, refuseFirst = false): Promise<unknown[]> {
  const directory = await createAssetScratchDir(name);
  activeScratchDirs.push(directory);
  const recordingSocketPath = join(directory, "s.sock");
  socketPath = recordingSocketPath;
  await rm(recordingSocketPath, { force: true });

  const requests: unknown[] = [];
  const recordingServer = createServer((socket) => {
    let input = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk) => {
      input += chunk;
      const newline = input.indexOf("\n");
      if (newline === -1) {
        return;
      }
      requests.push(JSON.parse(input.slice(0, newline)));
      signalProgress();
      if (refuseFirst && requests.length === 1) {
        socket.end(JSON.stringify({ id: JSON.parse(input).id, error: { code: "invalid_agent" } }) + "\n");
      } else {
        socket.end(successReply(input));
      }
    });
  });
  server = recordingServer;
  await new Promise<void>((resolve, reject) => {
    recordingServer.once("error", reject);
    recordingServer.listen(recordingSocketPath, resolve);
  });
  configureIntegrationEnvironment(recordingSocketPath);
  return requests;
}

test("OpenCode stays disabled without the Shepr socket environment", async () => {
  process.env.SHEPR_BUILD_PROFILE = "release";
  process.env.SHEPR_ENV = "1";
  process.env.SHEPR_PANE_ID = "test:p1";
  delete process.env.SHEPR_SOCKET_PATH;

  const { SheprAgentStatePlugin } = await importFresh("./opencode/shepr-agent-state.js");

  expect(await SheprAgentStatePlugin()).toEqual({});
});

for (const integration of integrations) {
  test(`${integration.name} stays passive in a hrafnar worker`, async () => {
    await startRecordingServer(
      `${integration.name.toLowerCase().replaceAll(" ", "-")}-worker`,
    );
    const { default: install } = await importFresh(integration.modulePath);
    process.env.HRAFNAR_WORKER_RUN = "";
    const pane = createExtensionHarness();
    install(pane.pi);
    expect(pane.handlers.size).toBeGreaterThan(0);

    process.env.HRAFNAR_WORKER_RUN = "997b4fcc-f9a3-438c-9efb-ae73263d7236";
    const worker = createExtensionHarness();
    install(worker.pi);
    expect(worker.handlers.size).toBe(0);
  });

  test(`${integration.name} reload preserves working state without a new session report`, async () => {
    const requests = await startRecordingServer(
      integration.name.toLowerCase().replaceAll(" ", "-"),
    );
    const { handlers, pi } = createExtensionHarness();

    const { default: install } = await importFresh(integration.modulePath);
    install(pi);

    const sessionStart = handlers.get("session_start");
    expect(sessionStart).toBeDefined();
    await sessionStart?.(
      { reason: "reload" },
      {
        hasUI: true,
        mode: "tui",
        isIdle: () => false,
        sessionManager: {
          getSessionFile: () => undefined,
          getSessionId: () => "integration-session",
        },
      },
    );

    const reportedState = () => {
      for (const request of requests) {
        if (!isRecord(request) || request.method !== "pane.report_agent") {
          continue;
        }
        const params = request.params;
        if (isRecord(params) && typeof params.state === "string") {
          return params.state;
        }
      }
      return undefined;
    };

    await waitFor(() => reportedState() !== undefined);

    expect(reportedState()).toBe("working");
    const sessionReport = requests.find(
      (request) => isRecord(request) && request.method === "pane.report_agent_session",
    );
    expect(sessionReport).toBeUndefined();
  });

  test(`${integration.name} preserves agent-supplied unknown start sources`, async () => {
    const requests = await startRecordingServer(
      `${integration.name.toLowerCase().replaceAll(" ", "-")}-unknown-start`,
    );
    const { handlers, pi } = createExtensionHarness();

    const { default: install } = await importFresh(integration.modulePath);
    install(pi);

    await handlers.get("session_start")?.(
      { reason: "future-source" },
      {
        hasUI: true,
        mode: "tui",
        isIdle: () => true,
        sessionManager: {
          getSessionFile: () => undefined,
          getSessionId: () => "integration-session",
        },
      },
    );
    await waitFor(() =>
      requests.some(
        (request) => isRecord(request) && request.method === "pane.report_agent_session",
      ),
    );

    const sessionReport = requests.find(
      (request) => isRecord(request) && request.method === "pane.report_agent_session",
    );
    expect(
      isRecord(sessionReport) && isRecord(sessionReport.params)
        ? sessionReport.params.session_start_source
        : undefined,
    ).toBe("future-source");
  });
}

test("OMP ignores nested sessions launched inside another OMP shell", async () => {
  const requests = await startRecordingServer("omp-nested");
  process.env.OMPCODE = "1";
  const { handlers, pi } = createExtensionHarness();

  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi);

  // OMP sets `OMPCODE` on every shell it spawns. A nested `omp` inherits it and
  // must not claim the pane's session for its short-lived conversation.
  expect(handlers.size).toBe(0);
  await assertNoNewRequests(requests, () => handlers.get("session_start")?.(
    { reason: "startup" },
    {
      hasUI: true,
      isIdle: () => true,
      sessionManager: {
        getSessionFile: () => "/nonexistent/omp-nested.jsonl",
        getSessionId: () => "omp-nested",
      },
    },
  ));
});

test("Pi retries a refused selection before sending state", async () => {
  const requests = await startRecordingServer("pi-refusal", true);
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);
  await handlers.get("session_start")?.({ reason: "startup" }, piContext(() => true));
  await waitFor(() => requests.length >= 3);
  expect(requests[0]).toMatchObject({ method: "pane.report_agent_session" });
  expect(requests[1]).toEqual(requests[0]);
  expect(requests[2]).toMatchObject({ method: "pane.report_agent" });
});

test("Pi reports idle only after the agent settles", async () => {
  const requests = await startRecordingServer("pi-settled");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  expect(completionHandlers(handlers)).toEqual(["agent_settled"]);
  let idle = true;
  const context = piContext(() => idle);
  await handlers.get("session_start")?.({ reason: "startup" }, context);
  await waitFor(() => requestStates(requests).length === 1);

  idle = false;
  handlers.get("agent_start")?.({}, context);
  await waitFor(() => requestStates(requests).length === 2);
  expect(requestStates(requests)).toEqual(["idle", "working"]);
  expect(handlers.has("agent_end")).toBe(false);

  const requestCountBeforeStaleSettlement = requests.length;
  await assertNoNewRequests(requests, () => handlers.get("agent_settled")?.({}, context));
  expect(requests).toHaveLength(requestCountBeforeStaleSettlement);
  expect(requestStates(requests)).toEqual(["idle", "working"]);

  idle = true;
  handlers.get("agent_settled")?.({}, context);
  await waitFor(() => requestStates(requests).length === 3);
  expect(requestStates(requests)).toEqual(["idle", "working", "idle"]);
});

test("Pi does not report state without a session reference", async () => {
  const requests = await startRecordingServer("pi-sessionless-state");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  const context = {
    ...piContext(() => false),
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => undefined,
    },
  };
  await assertNoNewRequests(requests, async () => {
    await handlers.get("session_start")?.({ reason: "startup" }, context);
    handlers.get("agent_start")?.({}, context);
  });
});

test("Pi ignores RPC sessions even when UI APIs are available", async () => {
  const requests = await startRecordingServer("pi-rpc");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  const context = {
    ...piContext(() => true),
    hasUI: true,
    mode: "rpc",
  };
  await assertNoNewRequests(requests, async () => {
    await handlers.get("session_start")?.({ reason: "startup" }, context);
    handlers.get("agent_start")?.({}, context);
    handlers.get("agent_settled")?.({}, context);
  });
});

test("Pi reports the session replacement source", async () => {
  const requests = await startRecordingServer("pi-session-source");
  const { handlers, pi } = createExtensionHarness();

  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  const sessionStart = handlers.get("session_start");
  expect(sessionStart).toBeDefined();
  await sessionStart?.(
    { reason: "new" },
    {
      hasUI: true,
      mode: "tui",
      isIdle: () => true,
      sessionManager: {
        getSessionFile: () => "/nonexistent/pi-new.jsonl",
        getSessionId: () => "pi-new",
      },
    },
  );

  const reportedSession = () =>
    requests.find((request) => isRecord(request) && request.method === "pane.report_agent_session");
  await waitFor(() => reportedSession() !== undefined);

  const request = reportedSession();
  expect(request).toBeDefined();
  expect(isRecord(request) && isRecord(request.params) ? request.params.session_start_source : null)
    .toBe("new");
});

test("Pi reports the session before state and does not refresh it on agent start", async () => {
  const directory = await createAssetScratchDir("pi-order");
  activeScratchDirs.push(directory);
  const recordingSocketPath = join(directory, "s.sock");
  socketPath = recordingSocketPath;
  await rm(recordingSocketPath, { force: true });

  const requests: unknown[] = [];
  let acknowledgeSessionReport: (() => void) | undefined;
  const recordingServer = createServer((socket) => {
    let input = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk) => {
      input += chunk;
      const newline = input.indexOf("\n");
      if (newline === -1) {
        return;
      }
      const request = JSON.parse(input.slice(0, newline));
      requests.push(request);
      if (isRecord(request) && request.method === "pane.report_agent_session") {
        acknowledgeSessionReport = () => socket.end(successReply(input));
        signalProgress();
        return;
      }
      socket.end(successReply(input));
      signalProgress();
    });
  });
  server = recordingServer;
  await new Promise<void>((resolve, reject) => {
    recordingServer.once("error", reject);
    recordingServer.listen(recordingSocketPath, resolve);
  });

  configureIntegrationEnvironment(recordingSocketPath);
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  let idle = true;
  const context = {
    ...piContext(() => idle),
    sessionManager: {
      getSessionFile: () => "/nonexistent/pi-new.jsonl",
      getSessionId: () => "pi-new",
    },
  };
  const sessionStart = handlers.get("session_start");
  expect(sessionStart).toBeDefined();
  const sessionStartResult = sessionStart?.(
    { reason: "new" },
    context,
  );

  await waitFor(() => acknowledgeSessionReport !== undefined);
  expect(acknowledgeSessionReport).toBeDefined();
  expect(
    requests.some((request) => isRecord(request) && request.method === "pane.report_agent"),
  ).toBe(false);

  const acknowledgeStartup = acknowledgeSessionReport;
  acknowledgeSessionReport = undefined;
  acknowledgeStartup?.();
  await sessionStartResult;

  await waitFor(() => requests.some((request) => isRecord(request) && request.method === "pane.report_agent"));
  expect(requests.map((request) => (isRecord(request) ? request.method : undefined))).toEqual([
    "pane.report_agent_session",
    "pane.report_agent",
  ]);

  idle = false;
  handlers.get("agent_start")?.({}, context);
  await waitFor(() => requestStates(requests).length >= 2);
  expect(requests.map((request) => (isRecord(request) ? request.method : undefined))).toEqual([
    "pane.report_agent_session",
    "pane.report_agent",
    "pane.report_agent",
  ]);
  expect(requestStates(requests)).toEqual(["idle", "working"]);
  const sequences = requests.map(requestSeq);
  for (let index = 1; index < sequences.length; index += 1) {
    expect(sequences[index]).toBe((sequences[index - 1] as number) + 1);
  }
  expectContractTrace("pi", requests);
});

async function startDroppedFirstResponseServer(name: string) {
  const directory = await createAssetScratchDir(name);
  activeScratchDirs.push(directory);
  const recordingSocketPath = join(directory, "s.sock");
  socketPath = recordingSocketPath;
  await rm(recordingSocketPath, { force: true });

  let connectionCount = 0;
  let droppedStateResponse = false;
  const attemptedRequests: unknown[] = [];
  const deliveredRequests: unknown[] = [];
  const recordingServer = createServer((socket) => {
    connectionCount += 1;
    let input = "";
    socket.setEncoding("utf8");
    socket.on("data", (chunk) => {
      input += chunk;
      const newline = input.indexOf("\n");
      if (newline === -1) {
        return;
      }
      const request = JSON.parse(input.slice(0, newline));
      attemptedRequests.push(request);
      signalProgress();
      if (
        !droppedStateResponse &&
        isRecord(request) &&
        request.method === "pane.report_agent"
      ) {
        droppedStateResponse = true;
        return;
      }
      deliveredRequests.push(request);
      signalProgress();
      socket.end(successReply(input));
    });
  });
  server = recordingServer;
  await new Promise<void>((resolve, reject) => {
    recordingServer.once("error", reject);
    recordingServer.listen(recordingSocketPath, resolve);
  });

  configureIntegrationEnvironment(recordingSocketPath);
  return {
    attemptedRequests,
    deliveredRequests,
    connectionCount: () => connectionCount,
  };
}

test("Oh My Pi retries working before a queued idle state", async () => {
  jest.useFakeTimers();
  const { attemptedRequests } = await startDroppedFirstResponseServer("omp-retry");
  const { handlers, pi } = createExtensionHarness();

  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi, { idleDebounceMs: 0 });

  const context = {
    hasUI: true,
    isIdle: () => false,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => "omp-retry-session",
    },
  };
  handlers.get("session_start")?.({ reason: "startup" }, context);
  handlers.get("agent_end")?.({ messages: [] }, context);

  const stateAttempts = () => attemptedRequests.filter(
    (request) => isRecord(request) && request.method === "pane.report_agent",
  );
  await waitFor(() => stateAttempts().length === 1);
  jest.advanceTimersByTime(SOCKET_WAIT_MS);
  await waitFor(() => stateAttempts().length === 2);
  await waitFor(() => stateAttempts().length === 3);

  expect(requestStates(stateAttempts())).toEqual(["working", "working", "idle"]);
  expect(stateAttempts()[1]).toEqual(stateAttempts()[0]);
});

test("Oh My Pi keeps working when a turn ends with a scheduled continuation", async () => {
  const requests = await startRecordingServer("omp-will-continue");
  const { handlers, pi } = createExtensionHarness();

  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi, { idleDebounceMs: 0 });

  let idle = true;
  const context = {
    hasUI: true,
    isIdle: () => idle,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => "omp-continuation-session",
    },
  };

  handlers.get("session_start")?.({ reason: "startup" }, context);
  await waitFor(() => requestStates(requests).length === 1);

  idle = false;
  handlers.get("agent_start")?.({}, context);
  await waitFor(() => requestStates(requests).length === 2);
  expect(requestStates(requests)).toEqual(["idle", "working"]);

  // OMP already scheduled an automatic continuation, so this loop end is not a
  // user-visible settle and must not publish idle.
  await assertNoNewRequests(requests, () => handlers.get("agent_end")?.({ messages: [], willContinue: true }, context));
  expect(requestStates(requests)).toEqual(["idle", "working"]);

  // The real terminal end still settles the pane.
  idle = true;
  handlers.get("agent_end")?.({ messages: [] }, context);
  await waitFor(() => requestStates(requests).length === 3);
  expect(requestStates(requests)).toEqual(["idle", "working", "idle"]);
});

test("Oh My Pi does not report state without a session reference", async () => {
  const requests = await startRecordingServer("omp-sessionless-state");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi);

  const context = {
    hasUI: true,
    isIdle: () => false,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => undefined,
    },
  };
  await assertNoNewRequests(requests, () => {
    handlers.get("session_start")?.({ reason: "startup" }, context);
    handlers.get("agent_start")?.({}, context);
  });
});

test("Oh My Pi reports session-bound state", async () => {
  const requests = await startRecordingServer("omp-contract");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi, { idleDebounceMs: 0 });

  handlers.get("session_start")?.(
    { reason: "startup" },
    {
      hasUI: true,
      isIdle: () => false,
      sessionManager: {
        getSessionFile: () => undefined,
        getSessionId: () => "omp-contract-session",
      },
    },
  );
  await waitFor(() => requests.length >= 2);
  expect(requestStates(requests)).toEqual(["working"]);
  expectContractTrace("omp", requests);
});

test("Oh My Pi does not refresh the session on each agent start", async () => {
  const requests = await startRecordingServer("omp-agent-start-refresh");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi, { idleDebounceMs: 0 });

  let idle = true;
  const context = {
    hasUI: true,
    isIdle: () => idle,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => "omp-agent-start-refresh",
    },
  };
  handlers.get("session_start")?.({ reason: "startup" }, context);
  await waitFor(() => requestStates(requests).length === 1);

  idle = false;
  handlers.get("agent_start")?.({}, context);
  await waitFor(() => requestStates(requests).length === 2);
  expect(
    requests.filter(
      (request) => isRecord(request) && request.method === "pane.report_agent_session",
    ),
  ).toHaveLength(1);
});

test("Oh My Pi marks its first agent-start fallback as startup", async () => {
  const requests = await startRecordingServer("omp-agent-start-fallback");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi, { idleDebounceMs: 0 });

  handlers.get("agent_start")?.(
    {},
    {
      hasUI: true,
      isIdle: () => false,
      sessionManager: {
        getSessionFile: () => undefined,
        getSessionId: () => "omp-agent-start-fallback",
      },
    },
  );
  await waitFor(() =>
    requests.some(
      (request) => isRecord(request) && request.method === "pane.report_agent_session",
    ),
  );

  const sessionReport = requests.find(
    (request) => isRecord(request) && request.method === "pane.report_agent_session",
  );
  expect(
    isRecord(sessionReport) && isRecord(sessionReport.params)
      ? sessionReport.params.session_start_source
      : undefined,
  ).toBe("startup");
});

test("Oh My Pi forwards the session-start reason when the agent supplies it", async () => {
  const requests = await startRecordingServer("omp-session-start-reason");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi);

  handlers.get("session_start")?.(
    { reason: "fork" },
    {
      hasUI: true,
      isIdle: () => false,
      sessionManager: {
        getSessionFile: () => undefined,
        getSessionId: () => "omp-fork-session",
      },
    },
  );
  await waitFor(() => requests.length >= 1);

  const first = requests[0];
  expect(isRecord(first) && isRecord(first.params) ? first.params.session_start_source : null).toBe(
    "fork",
  );
});

test("Oh My Pi deduplicates blocked state when prompt labels change", async () => {
  const requests = await startRecordingServer("omp-blocked-dedup");
  const { handlers, pi } = createExtensionHarness();
  const { default: install } = await importFresh("./omp/shepr-agent-state.ts");
  install(pi);

  const context = {
    hasUI: true,
    isIdle: () => false,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => "omp-blocked-session",
    },
  };
  handlers.get("session_start")?.({ reason: "startup" }, context);
  await waitFor(() => requestStates(requests).length === 1);

  handlers.get("tool_approval_requested")?.({ reason: "first approval" }, context);
  await waitFor(() => requestStates(requests).length === 2);
  await assertNoNewRequests(requests, () =>
    handlers.get("tool_approval_requested")?.({ reason: "second approval" }, context));
  expect(requestStates(requests)).toEqual(["working", "blocked"]);

  await assertNoNewRequests(requests, () => handlers.get("tool_approval_resolved")?.({}, context));
  expect(requestStates(requests)).toEqual(["working", "blocked"]);
  handlers.get("tool_approval_resolved")?.({}, context);
  await waitFor(() => requestStates(requests).length === 3);
  expect(requestStates(requests)).toEqual(["working", "blocked", "working"]);
});

test("Pi retries working state after an unanswered socket attempt", async () => {
  jest.useFakeTimers();
  const { attemptedRequests, deliveredRequests, connectionCount } =
    await startDroppedFirstResponseServer("pi-retry");
  const { handlers, pi } = createExtensionHarness();

  const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
  install(pi);

  const sessionStart = handlers.get("session_start");
  expect(sessionStart).toBeDefined();
  await sessionStart?.(
    { reason: "startup" },
    {
      hasUI: true,
      mode: "tui",
      isIdle: () => false,
      sessionManager: {
        getSessionFile: () => undefined,
        getSessionId: () => "pi-retry-session",
      },
    },
  );

  const reportedWorking = () =>
    deliveredRequests.some((request) => {
      if (!isRecord(request) || request.method !== "pane.report_agent") {
        return false;
      }
      const params = request.params;
      return isRecord(params) && params.state === "working";
    });

  const stateAttempts = () => attemptedRequests.filter(
    (request) => isRecord(request) && request.method === "pane.report_agent",
  );
  await waitFor(() => stateAttempts().length === 1);
  jest.advanceTimersByTime(SOCKET_WAIT_MS);
  await waitFor(() => reportedWorking());

  expect(connectionCount()).toBeGreaterThanOrEqual(2);
  expect(stateAttempts().length).toBeGreaterThanOrEqual(2);
  expect(stateAttempts()[1]).toEqual(stateAttempts()[0]);
  expect(reportedWorking()).toBe(true);
});

function completionHandlers(handlers: Map<string, Handler>): string[] {
  return ["agent_end", "agent_settled"].filter((event) => handlers.has(event));
}

function piContext(isIdle: () => boolean) {
  return {
    hasUI: true,
    mode: "tui",
    isIdle,
    sessionManager: {
      getSessionFile: () => undefined,
      getSessionId: () => "pi-test-session",
    },
  };
}

function requestStates(requests: unknown[]): unknown[] {
  return requests
    .filter((request) => isRecord(request) && request.method === "pane.report_agent")
    .map(requestState);
}

async function waitFor(predicate: () => boolean): Promise<void> {
  while (!predicate()) {
    await new Promise<void>((resolve) => progressWaiters.push(resolve));
  }
  expect(predicate()).toBe(true);
}

async function assertNoNewRequests(requests: unknown[], action: () => unknown): Promise<void> {
  const count = requests.length;
  jest.useFakeTimers();
  try {
    await action();
    await flushMicrotasks();
    jest.runAllTimers();
    await flushMicrotasks();
  } finally {
    jest.useRealTimers();
  }
  await nextEventLoopTurn();
  expect(requests).toHaveLength(count);
}

function requestState(request: unknown): unknown {
  if (!isRecord(request) || !isRecord(request.params)) {
    return undefined;
  }
  return request.params.state;
}

function requestSeq(request: unknown): unknown {
  if (!isRecord(request) || !isRecord(request.params)) {
    return undefined;
  }
  return request.params.seq;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

for (const integration of integrations) {
  for (const profile of ["dev", "unknown", undefined]) {
    test(`${integration.name} rejects ${profile ?? "missing"} pane profile`, async () => {
      configureIntegrationEnvironment("unused.sock");
      if (profile === undefined) delete process.env.SHEPR_BUILD_PROFILE;
      else process.env.SHEPR_BUILD_PROFILE = profile;
      const { handlers, pi } = createExtensionHarness();
      const { default: install } = await importFresh(integration.modulePath);
      install(pi);
      expect(handlers.size).toBe(0);
    });
  }
}

for (const reason of ["startup", "reload"]) {
  test(`Pi drops a queued old state across ${reason} while a write stalls`, async () => {
    jest.useFakeTimers();
    const { attemptedRequests, deliveredRequests } = await startDroppedFirstResponseServer("pi-switch");
    const { handlers, pi } = createExtensionHarness();
    const { default: install } = await importFresh("./pi/shepr-agent-state.ts");
    install(pi);
    const start = handlers.get("session_start");
    await start?.({ reason: "startup" }, piContext(() => true));
    await waitFor(() => requestStates(attemptedRequests).length === 1);
    handlers.get("agent_start")?.({}, piContext(() => false));
    const next = piContext(() => true);
    next.sessionManager.getSessionId = () => "second";
    const switched = start?.({ reason }, next);
    jest.advanceTimersByTime(SOCKET_WAIT_MS);
    await switched;
    await waitFor(() => requestStates(deliveredRequests).length >= 2);
    expect(requestStates(deliveredRequests)).toEqual(["idle", "idle"]);
    const last = deliveredRequests.at(-1);
    expect(isRecord(last) && isRecord(last.params) && last.params.agent_session_id).toBe("second");
  });
}
