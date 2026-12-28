"""Run inside the private Bubblewrap instance with only loopback available."""

import http.client
import json
import os
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, "/tools")
import mocks
from controller import output, scenario, serve, until

ORIGIN = "http://127.0.0.1:9060"
children = []


def alive():
    return all(child.poll() is None for child in children)


def healthy():
    if not alive():
        raise RuntimeError("server exited")
    connection = http.client.HTTPConnection("127.0.0.1", 9060, timeout=1)
    try:
        connection.request("GET", "/health")
        return connection.getresponse().status == 200
    except ConnectionRefusedError:
        return False
    finally:
        connection.close()


def initialize():
    global driver
    mocks.setup(scenario)
    if scenario.get("panes"):
        mocks.restore_fixture(scenario["panes"])
    mocks.write(".config/shepr-web/deploy.toml", f'listen = "127.0.0.1:9060"\norigin = "{ORIGIN}"\n')
    children.append(subprocess.Popen(["shepr-server"]))
    until(lambda: Path("shepr-dev/shepr.sock").exists(), "server unavailable")
    children.append(subprocess.Popen(["shepr-web", "serve"]))
    until(healthy, "web service unavailable")
    driver = subprocess.Popen(
        ["node", "/tools/browser.cjs", ORIGIN],
        env=dict(os.environ, PLAYWRIGHT_BROWSERS_PATH="/browsers"),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
    )
    children.append(driver)
    step("open")


def deploy_check():
    # This runs in the private namespace. Only the service manager is fake.
    mock = Path("mock/systemctl")
    mock.write_text("#!/bin/bash\nprintf '%s\\n' \"$@\" > /work/restart\n")
    mock.chmod(0o700)
    config = Path(".config/shepr-web/deploy.toml")
    original = config.read_text()
    marker = Path("restart")
    env = {"HOME": "/work", "PATH": "/work/mock:/app"}
    command = ["shepr-web", "deploy"]
    config.unlink()
    try:
        subprocess.run(command, env=env, timeout=5, check=True)
        config.write_text("listen='invalid'")
        if not subprocess.run(command, env=env, timeout=5, capture_output=True).returncode:
            raise ValueError("accepted invalid web declaration")
        if marker.exists():
            raise ValueError("restarted undeclared service")
    finally:
        config.write_text(original)
    subprocess.run(command, env=env, timeout=5, check=True)
    if marker.read_text().splitlines() != ["--user", "restart", "shepr-web.service"]:
        raise ValueError("unexpected restart command")


def step(spec):
    if spec == "check-deploy":
        deploy_check()
        return
    if spec == "deny-elsewhere":
        chat = mocks.api("master", op="status")["conversation"]
        mocks.api("master", op="decide", id=chat["id"], revision=chat["revision"], approve=False)
        return
    if spec == "isolation":
        mocks.isolation(scenario)
        return
    if spec.startswith("turns:"):
        turns = Path("turns")
        expected = int(spec.split(":", 1)[1])
        actual = len(turns.read_text()) if turns.exists() else 0
        if expected != actual:
            raise ValueError(f"expected {expected} Master calls, saw {actual}")
        return
    print(json.dumps(spec), file=driver.stdin, flush=True)
    reply = driver.stdout.readline()
    if not reply:
        raise RuntimeError("Playwright exited")
    result = json.loads(reply)
    if "error" in result:
        raise RuntimeError(result["error"])
    if result.get("output"):
        output.append(result["output"])


serve(initialize, step, lambda name: step("shot:" + name), alive, scenario.get("web_steps", ()))
