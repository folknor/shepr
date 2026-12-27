# Window speech key and Master rendering

Based on master e8a27cb7. Changes are uncommitted.

The first configured speech shortcut wins. If only toggle_speech is bound,
the hint says Tap. With both empty it disappears. The hint is part of the
empty tab area, so double-clicking it still opens the new workspace dialog.

The Master renderer keeps heading levels and paints strikethrough. A short
code block leaves one final newline out of layout. The Copy button keeps
the code bytes. Selection keeps the tildes for a whole struck phrase.
Existing selection behavior for other formatting is unchanged. For example,
selecting a link copies its label.

## Window checks

The local scenario at `.reports/gui/speech.toml` reproduces the visible
Markdown sample with mock Claude, Codex and three agy windows. The link
uses example.org. The mock service reports 5h for Claude and Codex.
The owner's picture stays private.

Before pictures in `target/dev-window/bcefrjlf/` and after pictures in
`target/dev-window/bduvjn87/` have matching names.

- `master-wide.png` and `tabs-wide.png` at 1398x974
- `master-narrow.png` and `tabs-narrow.png` at 600x840
- `short.png` and `final.png` at 600x214 before and after scrolling limits

The default sidebar measures the wrapped limits. It keeps 68 px of
scrollable list above them for access to machines and workspaces.
Custom layouts still control the size of their usage widget.

Under `target/dev-window/`, see `cxzrx48x/tabs.png` for toggle only,
`essk8qcq/tabs.png` for a custom hold key and `6cwfvdao/tabs.png` for
neither binding. Double-clicking the hint opened the workspace dialog
in `cxzrx48x/double.png`.

## Copy checks

The reply button reads all cached blocks on click. It is attached only
to finished answers. It uses tabs between cells and indentation for
nested lists. Only web links open. The small buttons copy even targets
the window cannot open. The layout reserves two nonbreaking spaces
after a link and maps pointer positions back to the original text.

The local test `.reports/gui/test-copy.py` drove `.reports/gui/copy.toml`,
clicked each named button, pasted into an empty Master draft and compared
the draft with the expected text. All seven matched. See these pictures
under `target/dev-window/`.

- `t_nz91ax/paste0.png` through `paste6.png` show the reply, a labelled
  URL with query, a bare URL, a file URL with line number, a bare path,
  a relative path with line number and a relative Markdown target.
- `lt7t4h2j/pasted.png` shows the temporary Copied state.
- `6ghzwtdo/bottom.png` and `6ghzwtdo/final.png` show the small window.
  The pasted draft contained the heading and nested list above the view.
- `49i5ic3y/final.png` shows a drag across two links copied without
  buttons, extra spaces or expanded destinations.

- `ay9s9xq6/final.png` shows a wrapped label and a wrapped bare URL.
  The file target with #L29 pasted as /home/demo/main.rs:29.

## Other observations

The mock accounts stayed at Checking for several seconds after the
answer settled. Wait for real rows before comparing heights. In a short
window the limits heading scrolls out of view with the rows. No changes
to account refresh or scroll behavior.

## Shared tree checks

`brokkr test -p shepr-gui master::` and `git diff --check` passed.
The 1400 ms copy notice is now in limits.rs. Repeated `brokkr check`
stopped at the shepr-gui-layer rule for the editor's unicode-segmentation
dependency. `brokkr clippy -p shepr-gui` reported clone_on_ref_ptr in
master/editor.rs. Left these and the editor hookup to the editor task.
My work in master/view.rs is finished. The editor can take it now.
