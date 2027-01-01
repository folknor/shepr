// Playwright runs inside the same private network namespace as shepr-web.
// stdout is a line protocol to the Python controller. Send logs to stderr.
const fs = require("node:fs");
const readline = require("node:readline");
const playwright = require("/playwright");
const { scenario, report } = JSON.parse(fs.readFileSync("scenario"));
const { device, landscape, size, engine, firefox } = scenario.browser;
const timeout = 12000;
let page;

// Real capture and resampling in the client. Only the source is synthetic.
// Each press starts the clip from the beginning, followed by silence.
function simulate(wav) {
    if (location.protocol !== "http:") return;
    const sockets = new Set();
    const RealSocket = window.WebSocket;
    window.WebSocket = class extends RealSocket {
        constructor(...args) {
            super(...args);
            sockets.add(this);
            // Drop one response after the server has acted. Deliver only the
            // close event or leave the socket healthy for the watchdog.
            this.addEventListener("message", event => {
                if (window.dropReply && typeof event.data === "string" &&
                    JSON.parse(event.data).type === window.dropReply) {
                    event.stopImmediatePropagation();
                    window.dropReply = null;
                    if (!window.silentDrop) this.close();
                }
            });
            this.addEventListener("close", () => sockets.delete(this));
        }
    };
    window.disconnectTestSockets = () => sockets.forEach(socket => socket.close());
    const RealNode = window.AudioWorkletNode;
    window.AudioWorkletNode = class extends RealNode {
        constructor(...args) {
            super(...args);
            const post = this.port.postMessage.bind(this.port);
            this.port.postMessage = message => {
                post(message);
                if (message === "stop" && window.loss === "drain")
                    queueMicrotask(() => window.testTrack.dispatchEvent(new Event("mute")));
            };
        }
    };
    const connect = MediaStreamAudioSourceNode.prototype.connect;
    MediaStreamAudioSourceNode.prototype.connect = function(node, ...args) {
        window.captureSource = this;
        window.captureNode = node;
        return connect.call(this, node, ...args);
    };
    navigator.mediaDevices.getUserMedia = async () => {
        if (!wav) throw new DOMException("Test microphone denied", "NotAllowedError");
        const context = new AudioContext();
        const destination = context.createMediaStreamDestination();
        const track = destination.stream.getAudioTracks()[0];
        window.testTrack = track;
        if (window.loss === "muted") Object.defineProperty(track, "muted", {value:true});
        const stop = track.stop.bind(track);
        track.stop = () => {
            stop();
            context.close();
        };
        const bytes = Uint8Array.from(atob(wav), char => char.charCodeAt(0));
        const source = context.createBufferSource();
        source.buffer = await context.decodeAudioData(bytes.buffer);
        source.connect(destination);
        await context.resume();
        source.start(context.currentTime + 0.35);
        return destination.stream;
    };
}

async function open() {
    // No audio hardware or session bus is mounted. Firefox needs a
    // clock for its AudioContexts even with an injected MediaStream.
    const launch = engine === "firefox" ? { firefoxUserPrefs: { "media.cubeb.force_mock_context": true } } : {};
    if (firefox) Object.assign(launch, { channel: "moz-firefox", executablePath: "/firefox/firefox" });
    const browser = await playwright[engine].launch(launch);
    const preset = playwright.devices[device === "iphone" ? "iPhone 13" : "Pixel 7"];
    const viewport = { ...(size || preset.viewport) };
    if (landscape && viewport.width < viewport.height) {
        [viewport.width, viewport.height] = [viewport.height, viewport.width];
    }
    // Keep Firefox's real engine identity instead of the device preset's
    // Chrome or Safari user agent. BiDi does not implement touchscreen.tap.
    const options = engine === "firefox" ? { hasTouch: !firefox } : preset;
    page = await browser.newPage({ ...options, viewport, screen: viewport });
    page.setDefaultTimeout(timeout);
    page.on("console", message => console.error(message.type(), message.text()));
    page.on("pageerror", error => console.error(error));
    page.on("requestfailed", request => console.error(request.url(), request.failure()));
    page.on("response", response => {
        if (response.status() >= 400) console.error(response.status(), response.url());
    });
    page.on("websocket", socket => socket.on("socketerror", error => console.error(error)));
    await page.addInitScript(simulate, scenario.wav ? fs.readFileSync("input.wav", "base64") : null);
    await page.goto(process.argv[2]);
    await control("Master").waitFor();
    if (!await page.evaluate(() => !!window.disconnectTestSockets))
        throw new Error("browser simulation did not load");
}

const capture = () => page.screenshot({ animations: "disabled", caret: "hide", scale: "css" });

async function still() {
    const end = Date.now() + timeout;
    let last = await capture();
    do {
        await page.waitForTimeout(150);
        const current = await capture();
        if (last.equals(current)) return;
        last = current;
    } while (Date.now() < end);
    throw new Error("page did not settle");
}

function control(arg) {
    const [role, name] = arg.includes("=") ? arg.split(/=(.*)/) : ["button", arg];
    return page.getByRole(role, { name, exact: true });
}

async function step(spec) {
    const [op, arg] = spec.split(/:([\s\S]*)/);
    switch (op) {
        case "open": return open();
        case "tap":
            if (/^\d+,\d+$/.test(arg)) {
                const [x, y] = arg.split(",").map(Number);
                return firefox ? page.mouse.click(x, y) : page.touchscreen.tap(x, y);
            }
            return firefox ? control(arg).click() : control(arg).tap();
        case "fill": return control("textbox=Message").fill(arg);
        case "type": return page.keyboard.insertText(arg);
        case "key": return page.keyboard.press(arg);
        case "until": return control(arg).waitFor();
        case "text":
            await page.waitForFunction(text => document.body.innerText.includes(text), arg);
            return;
        case "scroll":
            await page.mouse.move(page.viewportSize().width / 2, page.viewportSize().height / 2);
            return page.mouse.wheel(0, Number(arg));
        case "size": {
            const [width, height] = arg.split(",").map(Number);
            return page.setViewportSize({ width, height });
        }
        case "wait": return page.waitForTimeout(Number(arg) * 1000);
        case "tree": return page.locator("body").ariaSnapshot();
        case "still": return still();
        case "loss":
            return page.evaluate(kind => {
                window.loss = kind;
                if (kind === "gap") {
                    const source = window.captureSource;
                    const node = window.captureNode;
                    source.disconnect();
                    setTimeout(() => source.connect(node), 150);
                }
            }, arg);
        case "hold-frame":
            return page.evaluate(() => {
                const dispatch = WebSocket.prototype.dispatchEvent;
                const send = WebSocket.prototype.send;
                WebSocket.prototype.send = function(data) {
                    const msg = JSON.parse(data);
                    if (msg.op === "open") {
                        WebSocket.prototype.send = send;
                        window.frame = () => dispatch.call(this, new MessageEvent("message", {
                            data: JSON.stringify({type:"fleet", op:"text", runtime:"1", view:msg.view, text:"Delayed pane"})
                        }));
                        return;
                    }
                    send.call(this, data);
                };
            });
        case "late-frame":
            // Master stays Working while it waits for the stand-in's receipt,
            // so wait only for the pane to be asked for.
            await page.waitForFunction(() => window.frame);
            await page.evaluate(() => {
                const draft = document.getElementById("draft");
                draft.value = "Next order";
                draft.dispatchEvent(new Event("input"));
                window.frame();
            });
            await page.waitForTimeout(250);
            return control("textbox=Message").waitFor();
        case "pane-transcripts": {
            // Run the served processor with deterministic source clocks. The
            // byte vector is also decoded by capture_golden_tail in audio.rs.
            const processorSource = await page.evaluate(async () => {
                const build = new URL(document.querySelector("script[type=module]").src).search;
                return (await fetch("/pcm.js" + build)).text();
            });
            for (const sampleRate of [44100, 48000]) {
                const messages = [];
                let Capture;
                require("node:vm").runInNewContext(processorSource, {
                    sampleRate,
                    AudioWorkletProcessor: class {
                        port = {postMessage:data => messages.push(data)};
                    },
                    registerProcessor(name, ctor) { Capture = ctor; },
                });
                const capture = new Capture({processorOptions:{rate:16000, packet:800}});
                capture.process([[new Float32Array(sampleRate / 20)]]);
                capture.process([[Float32Array.of(-1, -1, -1, 1)]]);
                capture.port.onmessage({data:"other"});
                if (messages.length !== 1 || messages[0].length !== 800) throw Error("Bad packet");
                capture.port.onmessage({data:"stop"});
                if (messages.length !== 3 || messages[2] !== null) throw Error("Bad flush");
                await page.evaluate(async samples => {
                    const build = new URL(document.querySelector("script[type=module]").src).search;
                    const {encode} = await import("/audio.js" + build);
                    const bytes = new Uint8Array(encode(0x01020304, 1, new Int16Array(samples)));
                    if (bytes.join() !== "4,3,2,1,1,0,0,0,0,128,255,127") throw Error("Bad PCM tail");
                }, Array.from(messages[1]));
            }
            return page.evaluate(async cases => {
                const build = new URL(document.querySelector("script[type=module]").src).search;
                const {microphone} = await import("/audio.js" + build);
                const cancel = document.getElementById("cancel");
                const previous = cancel.onclick;
                const context = window.AudioContext, node = window.AudioWorkletNode;
                const media = navigator.mediaDevices;
                const get = media.getUserMedia;
                const button = document.createElement("button");
                document.body.append(button);
                try {
                    let port, request, deliveries = 0;
                    let sampleRate = 8000;
                    window.AudioContext = class {
                        sampleRate = sampleRate;
                        state = "running";
                        audioWorklet = {addModule() {}};
                        resume() {}
                        close() { return Promise.resolve(); }
                        createMediaStreamSource() { return {connect() {}}; }
                    };
                    window.AudioWorkletNode = class {
                        constructor() { this.port = port = {postMessage() {}}; }
                        connect() {}
                        disconnect() {}
                    };
                    const track = {readyState:"live", muted:false, stop() {}};
                    media.getUserMedia = async () => ({
                        getTracks:() => [track], getAudioTracks:() => [track],
                    });
                    const voice = microphone(msg => { request = msg; return true; }, () => {}, () => {});
                    const tap = () => voice.record(button, () => "pane", () => deliveries++, () => true);
                    await tap();
                    if (port || voice.busy()) throw Error("Low sample rate accepted");
                    sampleRate = 48000;
                    for (const extra of [0, 1]) {
                        await tap();
                        for (let i = 0; i < 2400; i++) await port.onmessage({data:new Int16Array(800)});
                        if (extra) await port.onmessage({data:new Int16Array(1)});
                        else {
                            await tap();
                            await port.onmessage({data:null});
                        }
                        if (extra ? voice.busy() : request.type !== "stop" || request.count !== 2400)
                            throw Error("Wrong recording budget");
                        voice.cancel();
                    }
                    for (const phase of ["capture", "flush", "decode", "names"]) {
                        await tap();
                        const id = request.id;
                        await port.onmessage({data:new Int16Array(800)});
                        if (phase !== "capture") await tap();
                        if (phase === "decode" || phase === "names") await port.onmessage({data:null});
                        const final = {type:"final", id, text:"lost"};
                        if (phase === "names") voice.receive(final);
                        if (!voice.busy()) throw Error("Recording released too soon");
                        voice.cancel();
                        await port.onmessage({data:null});
                        voice.receive(final);
                        voice.correct({op:"pane-names", id, text:"late"});
                        if (deliveries || voice.busy()) throw Error("Cancelled recording delivered");
                    }
                    for (const [text, decision] of cases) {
                        for (const corrected of [false, true]) {
                            let result;
                            const finish = (...args) => { result = args; };
                            const record = () => voice.record(document.getElementById("record"),
                                () => "master", finish, () => corrected);
                            await record();
                            const id = request.id;
                            await port.onmessage({data:new Int16Array(800)});
                            await record();
                            await port.onmessage({data:null});
                            voice.receive({type:"final", id, text, decision});
                            if (corrected) voice.correct({op:"names", id, text:"yes"});
                            if (!result || result[0] !== (corrected ? "yes" : text) ||
                                result[1] !== text || result[2] !== decision)
                                throw Error("Correction changed a decision");
                        }
                    }
                } finally {
                    button.remove();
                    cancel.onclick = previous;
                    window.AudioContext = context;
                    window.AudioWorkletNode = node;
                    media.getUserMedia = get;
                }
                const {fleet} = await import("/fleet.js" + new URL(document.querySelector("script[type=module]").src).search);
                const root = document.createElement("div");
                let request, pinned, targetNow;
                const client = fleet(root, msg => {
                    request = msg;
                    return true;
                }, (button, target, deliver) => {
                    targetNow = target;
                    pinned = target();
                    deliver("spoken words");
                }, () => {}, () => {}, () => {});
                client.show();
                client.receive({op:"list", machines:[{label:"host", boot:"boot", panes:[{id:"w2:p1"}]}]});
                root.querySelector(".fleet-row").click();
                const view = request.view;
                client.receive({op:"text", runtime:"1", view, text:"ready"});
                [...root.querySelectorAll("button")].find(b => b.textContent === "Take over").click();
                client.receive({...request});
                const editor = root.querySelector("textarea");
                const record = root.querySelector(".fleet-record");
                const dictate = () => {
                    record.click();
                    if (request.kind !== "dictation") throw Error("Missing pane dictation");
                };
                dictate();
                editor.value = "temporary";
                editor.oninput();
                editor.value = "";
                editor.oninput();
                if (pinned === targetNow()) throw Error("Restored draft revived dictation");
                editor.value = "new words";
                editor.oninput();
                pinned = targetNow();
                client.receive({...request, error:"Input not queued"});
                if (pinned !== targetNow()) throw Error("Input receipt counted as an edit");
                if (editor.value !== "new words") throw Error("Draft overwritten");
                editor.value = "";
                editor.oninput();
                dictate();
                client.offline();
                const cards = document.querySelectorAll("#pane-review section");
                if (cards.length !== 2 || !cards[0].textContent.includes("Input not queued") ||
                    !cards[1].textContent.includes("Delivery unknown") ||
                    ![...cards].every(card => card.textContent.includes("spoken words")))
                    throw Error("Lost pane transcript or delivery status");
            }, arg ? JSON.parse(arg) : []);
        }
        case "build-binding":
            return page.evaluate(async () => {
                const build = new URL(document.querySelector("script[type=module]").src).search;
                const other = build === "?1111111111111111" ? "?2222222222222222" : "?1111111111111111";
                for (const path of ["/app.js", "/fleet.js", "/pcm.js"]) {
                    if (!(await fetch(path + build)).ok || (await fetch(path + other)).status !== 409)
                        throw Error("Mixed module builds at " + path);
                }
                const code = await new Promise(resolve => {
                    const ws = new WebSocket(location.origin.replace(/^http/, "ws") + "/ws" + other);
                    ws.onmessage = () => resolve("received application data");
                    ws.onclose = event => resolve(event.code);
                });
                if (code !== 4001) throw Error("Wrong stale page response " + code);
            });
        case "proposal-visibility":
            await page.waitForFunction(() => !document.querySelector("button[data-revision]").disabled);
            await page.evaluate(() => {
                const history = document.getElementById("history");
                history.style.flex = "0 0 0px";
                history.style.padding = "0";
                history.dispatchEvent(new Event("scroll"));
                if (!document.querySelector("button[data-revision]").disabled) throw Error("Invisible approval");
                history.removeAttribute("style");
                history.scrollTop = history.scrollHeight;
            });
            await control("Usage").click();
            await control("Master").click();
            return page.waitForFunction(() => !document.querySelector("button[data-revision]").disabled).then(() => {});
        case "turn-press":
            await page.waitForFunction(() => !document.getElementById("send").disabled);
            await page.evaluate(() => {
                const send = WebSocket.prototype.send;
                WebSocket.prototype.send = function(data) {
                    const msg = JSON.parse(data);
                    if (msg.op !== "poll") return send.call(this, data);
                    window.answerPoll = (state, expired) => this.dispatchEvent(new MessageEvent("message", {
                        data: JSON.stringify({...msg, type:"poll", reset:true, start:0, events:[], expired,
                            conversation:{id:crypto.randomUUID(), revision:0, state}})
                    }));
                    window.resumePoll?.();
                };
                window.showTurn = async name => {
                    if (!window.answerPoll) {
                        const poll = new Promise(resolve => { window.resumePoll = resolve; });
                        document.dispatchEvent(new Event("visibilitychange"));
                        await poll;
                    }
                    const state = name === "interrupt" ? "working" : "idle";
                    window.answerPoll(state, name === "continue");
                    delete window.answerPoll;
                    delete window.resumePoll;
                };
            });
            for (const id of ["send", "session", "interrupt", "continue", "record"]) {
                const button = page.locator("#" + id);
                await page.evaluate(name => window.showTurn(name), id);
                await page.waitForFunction(name => !document.getElementById(name).disabled, id);
                await button.scrollIntoViewIfNeeded();
                const box = await button.boundingBox();
                await page.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
                await page.mouse.down();
                await page.evaluate(name => window.showTurn(name), id);
                await page.mouse.up();
                await page.waitForFunction(() => document.getElementById("warning").textContent.includes("Master changed"));
                await page.evaluate(() => { document.getElementById("warning").textContent = ""; });
            }
            return;
        case "pane-opening":
            return page.evaluate(async () => {
                const {fleet} = await import("/fleet.js" + new URL(document.querySelector("script[type=module]").src).search);
                const root = document.createElement("div");
                document.body.append(root);
                const selection = window.getSelection();
                try {
                    const host = {label:"host", boot:"boot", connection:1, panes:[{id:"w2:p1"}]};
                    let request;
                    const noop = () => {};
                    const client = fleet(root, msg => {
                        request = msg;
                        return true;
                    }, noop, noop, noop, noop);
                    client.show();
                    client.receive({op:"list", machines:[
                        {label:"old", status:"Different build", panes:[]},
                        {label:"unknown", panes:[]},
                        {label:"desk", boot:"boot", panes:[
                            {id:"opaque", workspace:"work", state:{label:"Waiting", kind:"blocked", blocked:true}},
                            {id:"other", workspace:"other", state:{label:"blocked", kind:"future", blocked:false}}
                        ]}
                    ]});
                    if (!root.textContent.includes("Different build") || !root.textContent.includes("Unavailable"))
                        throw Error("Missing machine status");
                    const filter = root.querySelector(".fleet-filter");
                    filter.click();
                    if (root.querySelectorAll(".fleet-row").length !== 1 ||
                        root.querySelector(".fleet-badge.blocked")?.textContent !== "Waiting" ||
                        root.querySelector(".fleet-row b")?.textContent !== "work")
                        throw Error("Fleet filter depends on display text");
                    filter.click();
                    client.hide();
                    client.receive({op:"list", machines:[host]});
                    const open = () => client.open("HOST", "w2:p1", 1, () => true, () => true, client.connections()("HOST"));
                    const first = open();
                    await Promise.resolve();
                    const screen = root.querySelector(".fleet-screen");
                    selection.selectAllChildren(screen);
                    client.receive({op:"text", runtime:"1", view:request.view, text:"ready"});
                    if (!(await first)?.() || screen.textContent === "ready") throw Error("Expected deferred frame");
                    client.show();
                    selection.removeAllRanges();
                    document.dispatchEvent(new Event("selectionchange"));
                    if (screen.textContent !== "ready") throw Error("Lost frame");
                    client.hide();
                    const second = open();
                    await Promise.resolve();
                    const old = request.view;
                    client.show();
                    root.querySelector(".fleet-row").click();
                    client.receive({op:"text", runtime:"1", view:old, text:"obsolete"});
                    if (await second || screen.textContent === "obsolete") throw Error("Replaced manual view");
                    client.hide();
                    const third = open();
                    await Promise.resolve();
                    client.receive({op:"text", runtime:"1", view:request.view, text:"ready"});
                    const commit = await third;
                    const replacement = open();
                    await Promise.resolve();
                    client.receive({op:"text", runtime:"2", view:request.view, text:"new"});
                    if (commit()) throw Error("Committed a replaced pane");
                    const next = await replacement;
                    client.receive({op:"list", machines:[{...host, connection:2}]});
                    if (next()) throw Error("Committed after a reconnect");
                    client.hide();
                } finally {
                    selection.removeAllRanges();
                    root.remove();
                }
            });
        case "paste-order":
            return page.evaluate(async () => {
                const {fleet} = await import("/fleet.js" + new URL(document.querySelector("script[type=module]").src).search);
                const root = document.createElement("div");
                const sent = [];
                const client = fleet(root, msg => {
                    sent.push(msg);
                    return true;
                }, () => {}, () => {}, () => {}, () => {});
                client.show();
                client.receive({op:"list", machines:[{label:"host", boot:"boot", panes:[{id:"w2:p1"}]}]});
                root.querySelector(".fleet-row").click();
                client.receive({op:"text", runtime:"1", view:sent.at(-1).view, text:"ready"});
                const take = [...root.querySelectorAll("button")].find(b => b.textContent === "Take over");
                take.click();
                const first = sent.at(-1);
                client.receive(first);
                take.click();
                const off = sent.at(-1);
                client.receive(first);
                if (!take.disabled || take.textContent !== "Take over") throw Error("Stale takeover");
                client.receive(off);
                take.click();
                const second = sent.at(-1);
                client.receive(first);
                if (!take.disabled) throw Error("Old intent acknowledged a new takeover");
                client.receive(second);
                client.receive(off);
                if (take.textContent !== "Release") throw Error("Stale release");
                const editor = root.querySelector("textarea");
                const screen = root.querySelector(".fleet-screen");
                for (const key of ["F7", "Dead", "Enter", "Delete", "Backspace", "𐐀"]) {
                    const event = new KeyboardEvent("keydown", {key, cancelable:true});
                    screen.dispatchEvent(event);
                    if (event.defaultPrevented !== !["F7", "Dead"].includes(key)) throw Error(key);
                }
                for (const msg of sent.slice()) if (msg.op === "input") client.receive(msg);
                editor.value = "words";
                editor.oninput();
                sent.length = 0;
                root.querySelector(".fleet-paste").click();
                const tap = name => [...root.querySelectorAll(".fleet-keys button")]
                    .find(button => button.textContent === name).click();
                for (const name of ["Enter", "Enter", "Tab"]) tap(name);
                if (sent.length !== 1) throw Error("A key overtook its paste");
                client.receive({...sent[0]});
                const order = sent.map(msg => msg.key ?? msg.kind).join();
                if (order !== "paste,Enter,Tab") throw Error("Wrong input order: " + order);
                for (let i = 0; i < 100; i++) tap("Tab");
                if (sent.length !== 21) throw Error("Pane input exceeded capacity");
                client.offline();
                if (!root.textContent.includes("delivery unknown") || !root.querySelector(".fleet-pane").hidden ||
                    root.querySelector(".fleet-row")) throw Error("Offline pane still live or pending keys lost");

                client.receive({op:"list", machines:[{label:"host", boot:"boot", panes:[{id:"w2:p1"}]}]});
                root.querySelector(".fleet-row").click();
                client.receive({op:"text", runtime:"1", view:sent.at(-1).view, text:"ready"});
                if (editor.value) throw Error("Accepted paste restored");
                editor.value = "old runtime words";
                editor.oninput();
                [...root.querySelectorAll("button")].find(b => b.textContent === "Back").click();
                root.querySelector(".fleet-row").click();
                if (editor.value) throw Error("Unverified draft");
                client.receive({op:"text", runtime:"2", view:sent.at(-1).view, text:"replacement"});
                if (editor.value || !document.getElementById("pane-review").textContent.includes("old runtime words"))
                    throw Error("Replacement inherited or lost the draft");
                for (let i = 0; i < 25; i++) {
                    editor.value = "retained words " + i;
                    editor.oninput();
                    [...root.querySelectorAll("button")].find(b => b.textContent === "Back").click();
                    client.receive({op:"list", machines:[{label:"host", boot:"boot", panes:[{id:"w2:p"+(i+2)}]}]});
                    root.querySelector(".fleet-row").click();
                    client.receive({op:"text", runtime:"1", view:sent.at(-1).view, text:"ready"});
                }
                if (!document.getElementById("pane-review").textContent.includes("retained words 0"))
                    throw Error("Displaced draft missing");
                const original = window.setTimeout;
                try {
                    let expire;
                    window.setTimeout = callback => { expire = callback; };
                    take.click();
                    expire();
                    if (!take.disabled || !root.textContent.includes("Takeover unanswered"))
                        throw Error("Missing takeover reply left the pane live");
                } finally {
                    window.setTimeout = original;
                }
                client.offline();
            });
        case "reject-paste":
            return page.evaluate(() => {
                const send = WebSocket.prototype.send;
                WebSocket.prototype.send = function(data) {
                    const msg = JSON.parse(data);
                    if (msg.op !== "input") return send.call(this, data);
                    if (msg.kind === "key") window.earlyKey = true;
                    if (msg.kind === "paste") window.rejectPaste = () => {
                        this.dispatchEvent(new MessageEvent("message", {
                            data: JSON.stringify({...msg, error:"Input not queued"})
                        }));
                        WebSocket.prototype.send = send;
                        if (window.earlyKey) throw Error("Enter preceded paste acknowledgement");
                    };
                };
            });
        case "large-paste":
            return page.evaluate(() => {
                const editor = document.querySelector('[aria-label="Pane draft"]');
                const send = WebSocket.prototype.send;
                WebSocket.prototype.send = function(data) {
                    if (JSON.parse(data).op === "input") window.unexpectedInput = true;
                    else send.call(this, data);
                };
                try {
                    for (const text of ["a".repeat(133120), '"'.repeat(66000), "å".repeat(66000)]) {
                        editor.value = text;
                        editor.dispatchEvent(new Event("input"));
                        document.querySelector(".fleet-paste").click();
                        if (window.unexpectedInput || editor.value !== text || editor.readOnly ||
                            !document.querySelector("div.fleet-warning").textContent.includes("128 KiB"))
                            throw Error("Oversize paste escaped or lost its draft");
                    }
                } finally {
                    WebSocket.prototype.send = send;
                    editor.value = "";
                    editor.dispatchEvent(new Event("input"));
                }
            });
        case "reject-now":
            return page.evaluate(() => window.rejectPaste());
        case "master-errors":
            await page.waitForFunction(() => !document.getElementById("send").disabled);
            return page.evaluate(async () => {
                const status = document.getElementById("status");
                const html = await (await fetch("/")).text();
                const startup = new DOMParser().parseFromString(html, "text/html").getElementById("status");
                const host = status.dataset.host;
                if (!host || host.includes("__") || !startup.textContent.includes(host) ||
                    !status.textContent.includes(host)) throw Error("Wrong Master host");
                const original = WebSocket.prototype.send;
                const send = document.getElementById("send");
                const warning = document.getElementById("warning");
                try {
                    for (const [type, expected] of [
                        ["offline", "Nothing sent"], ["busy", "Master busy"],
                        ["invalid", "Invalid request"], ["error", "Proposal expired"],
                        ["unknown", "Delivery unknown"]
                    ]) {
                        WebSocket.prototype.send = function(data) {
                            const msg = JSON.parse(data);
                            if (msg.op !== "say") return original.call(this, data);
                            queueMicrotask(() => this.dispatchEvent(new MessageEvent("message", {
                                data:JSON.stringify({type, op:msg.op, serial:msg.serial,
                                    error:type === "error" ? "Proposal expired" : undefined})
                            })));
                        };
                        send.click();
                        await Promise.resolve();
                        const banner = type === "unknown" ? document.getElementById("uncertain") : warning;
                        if (banner.hidden || !banner.textContent.includes(expected))
                            throw Error("Missing warning for " + type);
                        if (type === "unknown") {
                            if (!send.disabled) throw Error("Unknown delivery released the draft");
                            break;
                        }
                        if (type === "offline" && !status.textContent.includes(host))
                            throw Error("Missing offline host");
                        const end = performance.now() + 5000;
                        while (send.disabled && performance.now() < end)
                            await new Promise(resolve => setTimeout(resolve, 25));
                        if (send.disabled || banner.hidden || !banner.textContent.includes(expected))
                            throw Error("Poll lost warning for " + type);
                    }
                } finally {
                    WebSocket.prototype.send = original;
                }
            });
        case "read-race":
            await page.waitForFunction(() => !document.getElementById("send").disabled);
            await page.evaluate(mode => {
                const draft = document.getElementById("draft");
                const original = WebSocket.prototype.send;
                WebSocket.prototype.send = function(data) {
                    const msg = JSON.parse(data);
                    if (msg.op === "poll") {
                        window.resumed = true;
                        WebSocket.prototype.send = original;
                    }
                    if (msg.op === "earlier") {
                        // A socket never replies from inside send(): the page
                        // must first record that the read is outstanding.
                        const reply = fields => this.dispatchEvent(new MessageEvent("message", {
                            data: JSON.stringify({...msg, ...fields})
                        }));
                        setTimeout(() => {
                            if (mode === "error") return reply({type:"error", error:"Bad read"});
                            document.getElementById("send").click();
                            reply({type:"offline", error:"Read failed"});
                            window.frozen = draft.readOnly;
                        }, 0);
                        return;
                    }
                    original.call(this, data);
                };
                const older = document.getElementById("older");
                if (mode === "buffer") {
                    Object.defineProperty(WebSocket.prototype, "bufferedAmount",
                        {configurable:true, value:200000});
                    older.click();
                    delete WebSocket.prototype.bufferedAmount;
                } else older.click();
            }, arg);
            await page.waitForFunction(() => window.resumed);
            if (arg === "send") {
                await page.waitForFunction(() => window.frozen && !document.getElementById("draft").value);
            } else {
                await page.waitForFunction(() => !document.getElementById("send").disabled);
            }
            return;
        case "silent":
            return page.evaluate(type => {
                window.silentDrop = true;
                window.dropReply = type;
                const clock = performance.now.bind(performance);
                window.advanceClock = () => { performance.now = () => clock() + 21000; };
            }, arg);
        case "drop":
            return page.evaluate(type => { window.dropReply = type; }, arg);
        case "dropped":
            await page.waitForFunction(() => window.dropReply === null);
            await page.evaluate(() => window.advanceClock?.());
            return;
        case "offline":
            await page.context().setOffline(true);
            return page.evaluate(() => window.disconnectTestSockets());
        case "online": return page.context().setOffline(false);
        case "reload": await page.reload(); return;
        case "shot": {
            const label = arg || "web";
            if (!/^[\w.-]+$/.test(label)) throw new Error("invalid picture name");
            let file = label + ".png";
            if (fs.existsSync("report/" + file)) file = label + Date.now() + ".png";
            fs.writeFileSync("report/" + file, await capture());
            return report + "/" + file;
        }
        default: throw new Error("unknown step " + op);
    }
}

async function main() {
    const lines = readline.createInterface({ input: process.stdin });
    for await (const line of lines) {
        try {
            console.log(JSON.stringify({ output: await step(JSON.parse(line)) }));
        } catch (error) {
            console.log(JSON.stringify({ error: String(error) }));
        }
    }
}
main().catch(error => { console.error(error); process.exit(1); });
