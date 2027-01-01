# Driving the mobile client locally

Use Python 3.11+, Bubblewrap with unprivileged user namespaces, Node.js,
Playwright, Bash, Nano and the usual shepr build prerequisites. Use a
standalone Firefox application directory or a browser from Playwright's
cache. The harness finds Playwright through the cache's .links directory. Set
PLAYWRIGHT_BROWSERS_PATH for a nonstandard cache. It never installs software.

Each run has an isolated home, browser context, network and PID namespace.
The private hostname is speilegg so the mock-backed Master can run. Only
loopback exists. No real machine connection, login, microphone, Tailscale
setup or X server is needed. Run only trusted scenarios and binaries.

```sh
scripts/web.py run --device android --firefox-dir ~/.local/bin/firefox --scenario long
scripts/web.py run --scenario everything tap:Usage 'text:37%' shot:usage
python3 scripts/web/test.py --firefox-dir ~/.local/bin/firefox --audio
scripts/web.py run --scenario approval --device iphone
scripts/web.py run --scenario many --device android tap:Fleet tree
scripts/web.py run --scenario long --landscape scroll:360
scripts/web.py run --size 320x640 --scenario approval tap:Deny

w=$(scripts/web.py start --scenario approval --idle 900)
scripts/web.py list
scripts/web.py tree "$w"
scripts/web.py do "$w" until:Approve shot:before tap:Deny still shot:after
scripts/web.py shot "$w"
scripts/web.py logs "$w"
scripts/web.py stop "$w"
python3 scripts/web/test.py
```

For Firefox on Android, start with the first two commands. Pass the
directory containing the Mozilla executable and libxul.so. The harness
mounts it read-only and uses Playwright's moz-firefox channel with a
disposable profile. The desktop Firefox engine keeps its own user agent
at the Android viewport size. Playwright BiDi uses clicks for tap steps.
The virtual audio device provides the clock for the injected microphone.

With cached Playwright browsers, the Android preset defaults to Chromium
and the iPhone preset to WebKit. Override with `--browser firefox`,
`--browser chromium` or `--browser webkit`. Use Chromium for touch tests.
The browser sees system fonts and shepr's bundled emoji font. Add missing
coverage with `--font FILE` per test font. Confirm actual microphone access,
touch input, keyboard behaviour and app suspension in Firefox on Android.

The window harness provides the build cache, private namespaces, mock
agents and control socket. A cache miss invokes `brokkr run web-build`.
Use `--bin DIR` with matching debug builds of shepr, shepr-server,
shepr-layout and shepr-web to skip the build. The private server starts
after the build lock is released. `start --hold` works in containers
that destroy detached processes. Save the printed instance name for
subsequent calls. Unused instances expire after 600 seconds by default.

Inspect screenshots in .local/dev-web/NAME. A one-shot run adds a settled
final picture. Failed steps try to save a failure picture, and an interactive
session stays available. Logs include browser console and network errors,
server output and mock calls. Remove your own reports when finished.
Never commit test pictures or logs.

## Browser steps

Quote steps containing spaces. Controls use exact accessible names.
The default role for tap and until is button.

- `check-deploy` runs the deployment hook against an isolated fake
  systemctl and checks the running web build. `deny-elsewhere` answers
  the current approval through the private server as another client.
- `tree` prints the accessibility snapshot. `tap:Record`,
  `tap:textbox=Message` and `tap:120,350` send touch input.
- `fill:TEXT` replaces the Message draft. `type:TEXT` inserts text at
  the focus. `key:Enter` sends a Playwright key.
- `until:Approve` waits for a visible control. `text:PART` waits for a
  substring in the page text. `turns:1` checks the exact number of calls
  received by the mock Master so far.
- `size:390,844` changes the CSS viewport. `scroll:400` sends a wheel
  event at its centre, with negative distances scrolling up.
- `offline` drops open WebSockets and sets the browser context offline.
  `online` restores connectivity. `reload` refreshes the page.
  `drop:accepted` closes the socket when the next accepted response arrives
  and hides that response from the page. `dropped` waits for the drop.
- `wait:0.5` waits in seconds. `still` compares consecutive screenshots.
  `shot:LABEL` saves a PNG. Visibility and settling checks time out
  after 12 seconds.

## Scenarios and dictation

Pass a [window scenario](../window/README.md) or a TOML path. `web_steps`
runs after opening the page. Desktop `steps` are ignored. The harness
restores a workspace per entry in `panes` and runs each fixture command
at shell startup. Use `turns` to specify the mock Master's responses.

With `--scenario audio` the harness uses the local sibling rost checkout's
Norwegian npsc-short.wav and mounts its models/stt and models/vad read-only.
A custom TOML can set `wav` and `models` relative to that file. A browser
MediaStream plays the recording from the beginning on each microphone
request, then supplies silence. The page's audio worklet, WebSocket and
local speech engine all run normally. Without a clip the test denies
microphone access. Use `python3 scripts/web/test.py --audio` to test speech
and dropped final responses with the local pinned models.

```sh
scripts/web.py run --scenario audio tap:Record until:Stop wait:5 shot:preview tap:Stop text:Ready. turns:1
scripts/web.py run --scenario audio tap:Record until:Stop wait:1 tap:Cancel wait:1 turns:0
scripts/web.py run --scenario audio tap:Record until:Stop offline wait:1 online wait:3 turns:0
```
