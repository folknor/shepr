# `USAGE-CHECK`

- The default Claude Code login file on plantasjen was last modified
  2026-07-22. Its OAuth expiry was zero on 2026-12-26. Even with profile
  access this is expired by shepr's millisecond comparison. Sign in again
  in Claude Code on plantasjen with the intended subscription. No live
  provider requests or changes to either login. Checked file metadata,
  expected field names and expiry only. The old UI did show expired
  logins but suppressed signed-out and unsupported ones. A login without
  profile access takes the unsupported path before the expiry check.
  The metadata alone cannot distinguish those earlier exits.
- Both clients show host-specific reasons, including profile access,
  and a missing file once per absent provider. An empty default directory
  alongside an override does not create a second account. Keep Claude and Codex
  read-only and keep provider text, paths and login data off the wire.
  A failed host of a shared account gets its own TUI lines when its
  failure differs from the selected reading. The newest whole sample
  still wins. A question mark and number are local display positions.
- The agy probe follows t3code's private home and active unified marker,
  CLI quota and auth log lookup. Only a digest crosses the wire. Never
  copy a private renewal back. This assumes reusable Google OAuth grants.
- Saw synthetic expired Claude, missing Codex and Gemini 5h at 51 percent
  in both Xvfb captures. Replayed the two login errors on a private PTY
  with debug binaries from 87d4b507. A stand-in agy exchanged a synthetic
  grant with a loopback server and renewed only the private copy. Saw
  Gemini 5h at 50 percent. A switch to legacy during renewal discarded
  that result and the retry showed the replacement's weekly 67 percent.
  Checked source contents, selection and disposable directory removal.
  No live agy login, rotating grant or real provider renewal tested.
- t3code asks the Claude SDK and Codex app server for usage. Separately
  its managed Codex login exchanges and saves rotating credentials under
  a lease. Keep that out of these read-only Claude and Codex meters.
