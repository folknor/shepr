# Claude login

The old plantasjen check saw only a saved file. Its zero expiry says
nothing about the external login. Both plantasjen and bygg have a global
hrafnar token command. No second setting to copy or keep in step.

## Launch

Hrafnar starts fresh runs on the normal login. It retries once on clear
authentication failure before any work, without explicit credentials.
For a continuation known to have used the helper it fetches up front.
It reads the global host override or default and passes the trimmed
stdout through CLAUDE_CODE_OAUTH_TOKEN to Claude only.

shepr has interactive launches and no safe proof of non-delivery. Choose
before exec. Keep inherited OAuth or API key, then an unexpired saved
login, then try the same global helper. A revoked login that still looks
current can therefore fail. No retry. The helper has four seconds inside
the usage reader's five second deadline. The helper can run once per
Claude launch (including Master warmup) and per active credential read.
Keep it noninteractive. Its stderr is discarded.

The daemon's private exec path runs outside the event loop. It changes
neither the pane PID nor the session arguments. Restores type only the
launcher and ordinary arguments. A manually entered shell command still
uses the shell's environment. Keep helper output out of server environment,
pane plans, snapshots, arguments, shell history and diagnostics. A dev
server does not install resume hooks.

## Limits

The worker tries an external token at /api/oauth/usage directly. Profile
lookup could itself require a scope that token lacks. Without a verified
identity the reading stays separate by host. An HTTP 401 or 403 stops
polling that generation and both clients say "limits denied for token".
A helper failure has its own message. Neither diagnoses a saved login.

t3code's ClaudeProvider requests the SDK's experimental usage operation
(get_usage) and reads rate_limits_available and rate_limits. Its separate
reset credit code uses the OAuth usage endpoint. The installed Claude CLI
contains that endpoint too. In a disposable home with a synthetic OAuth
token and loopback provider, get_usage completed without rate limits.
It did not request usage from the loopback server. No evidence of an
independent source of complete limits from that interface.

## Checks

Stand-in worker transport for success and both refusals. The private
dev server with a synthetic command and stand-in Claude verified Master
replay and reply, a drive start in an isolated project and the resume
launcher. Only the standard system PATH was available. The stand-in
checked its environment and arguments. No real pane sends, desktop
trial changes, release server changes or sync.

Saw the failed helper message over a private PTY and in the Xvfb Bash
and Nano captures under `.reports/gui/CLAUDE-LOGIN/local/`. Use matching
siblings. The live checks on bygg used a private build calling the Master
process once and an isolated worker with only the Claude source. Master
failed. Usage was unconfirmed. No repeat and no diagnosis of the owner's
token from these results. Real operation on plantasjen remains untested.

[Claude Code issue 81015](https://github.com/anthropics/claude-code/issues/81015)
reports a 403 for inference-only setup tokens because usage requires
user:profile. The [Claude Code status line](https://code.claude.com/docs/en/statusline)
can receive rate_limits after a model response for eligible accounts.
Each window can be absent. That is not an on-demand query for idle hosts.
