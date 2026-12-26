# Remote connection hardening

- Preserve the final TUI preflight refusal through the first automatic
  attach. Publishing it to the supervisor must not run another ssh. The
  terminal still has a batch check and one foreground login at startup.
  Both interactive modes allow one password prompt per OpenSSH method.
  Keep the end of bounded diagnostics, including the final refusal. Do
  not infer authentication from remote command text or a lost connection.
- Force VerifyHostKeyDNS and UpdateHostKeys off even when enabled by user
  config. Batch and terminal use strict checking. Only the window may ask.
  A changed key still needs repair outside shepr. The TUI checks again
  after 30 seconds, before credentials. The window waits for a click.
- Login setup, private socket creation, child lifetime and cleanup run on
  a blocking worker with its own IO driver. Only the session loop publishes
  dialogs. Closing the question channel cancels the child even during a
  partial askpass exchange. An OS call already in progress can still delay
  that worker. Keep the config alive until the child is reaped.
- Live trials used private dev homes, Xvfb, a TUI PTY and disposable
  AsyncSSH listeners on loopback. A wrapper selected only the test SSH
  config in place of the managed includes. OpenSSH still handled checking,
  authentication and multiplexing. See `.reports/gui/REMOTE-HARDEN`.
- Two live aliases to a private server and eight closed loopback ports
  showed Online and Offline in both clients within two seconds. A relay
  swallowed traffic in both directions without closing. Both showed
  Offline by 16 seconds, the selected GUI retaining its image and pausing
  input. After restoring traffic both reattached in about 26 seconds as
  stale multiplexed connections expired. New connections reached the
  second loopback address. Freezing both clients for 18 seconds and
  dropping connections gave Connecting then online within seven seconds
  of resume, including 80 ms per relay read and periodic 400 ms delays.
  A clean stop gave Connect within four seconds and an external start
  restored both within two. An older dev server gave Restart in 7 to 15
  seconds after replacement during backoff. Declining left it running.
- No actual system suspend, physical network switch, kernel packet loss,
  real DNS or days-long soak. The relay models retransmission delay.
- In 38 seconds with a password-only server and a separate key refusal,
  counted one batch and one startup foreground SSH per TUI target, no
  subsequent attach. Previously both had a third connection. The GUI made
  one batch attempt per target, then only explicit clicks. Known hosts
  stayed byte-identical across changed and unknown keys, Enter and Escape.
  Neither server saw authentication on a bad key. With umask 000 the
  prompt socket was 0600. Closing during a password prompt removed the
  socket and exited in 20 ms in the isolated build.
- Pending main.rs edit while owned by other agents. Keep Close and voice
  cancellation on release, send the worker handle through a channel and
  join after the GPUI loop returns. Tested this in the isolated build.
  See join.patch beside the trial logs.
