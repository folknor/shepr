// The server binds a view to one connection and one runtime. A new socket,
// selecting another pane, and hiding the page all release takeover.
const capacity = __INPUT_LIMIT__;
const namedKeys = new Set(__NAMED_KEYS__);
const scalar = value => typeof value === 'string' && /^[^\p{Cc}\p{Cs}]$/u.test(value);

export function fleet(root, send, record, cancel, review, check) {
  let machines = [], visible = false, blocked = false, serial = 0;
  let unavailable = "";
  let view = null, active = false, edits = 0;
  const pending = new Map();
  const drafts = new Map();
  const post = (op, fields = {}, reject) =>
    send({ type: 'fleet', op, view: view?.id, ...fields }, reject);
  const el = (tag, text = '', cls = '') => {
    const node = document.createElement(tag);
    node.textContent = text;
    node.className = cls;
    return node;
  };
  function button(text, fn, cls) {
    const node = el('button', text, cls);
    node.type = 'button';
    node.onclick = fn;
    return node;
  }

  const browser = el('div', '', 'fleet-browser');
  const filter = button('Blocked', () => {
    blocked = !blocked;
    renderList();
  }, 'fleet-filter');
  const totals = el('span');
  const filters = el('div', '', 'fleet-filters');
  filters.append(totals, filter);
  const list = el('div');
  const warning = el('p', '', 'fleet-warning');
  warning.role = 'status';
  browser.append(filters, warning, list);

  function renderList() {
    const panes = machines.flatMap(m => m.panes);
    const count = panes.filter(p => p.state?.blocked).length;
    totals.textContent = machines.length ? panes.length + (panes.length === 1 ? ' pane' : ' panes') : unavailable || 'Connecting...';
    filter.textContent = 'Blocked (' + count + ')';
    filter.setAttribute('aria-pressed', String(blocked));
    list.replaceChildren();
    if (blocked && !count) list.append(el('p', 'No blocked agents.'));
    for (const m of machines) {
      const rows = m.panes.filter(p => !blocked || p.state?.blocked);
      if (!rows.length && blocked) continue;
      const group = el('section', '', 'fleet-host');
      const title = el('h2', m.label);
      title.append(el('span', m.boot ? String(rows.length) : m.status || 'Unavailable'));
      group.append(title);
      if (m.boot && !rows.length) group.append(el('p', 'No panes'));
      for (const p of rows) {
        const row = button('', () => inspect(m, p.id), 'fleet-row');
        const info = el('span');
        const name = p.workspace;
        info.append(el('b', p.label && p.label !== name ? name + ' / ' + p.label : name),
          el('small', (p.agent || 'Terminal') + '   ' + p.id));
        row.append(info);
        if (p.state) row.append(el('span', p.state.label, 'fleet-badge ' + p.state.kind));
        row.append(el('span', '', 'fleet-chevron'));
        group.append(row);
      }
      list.append(group);
    }
  }

  const pane = el('div', '', 'fleet-pane');
  const bar = el('div', '', 'fleet-bar');
  const caption = el('div');
  const take = button('Take over', () => {
    if (active) release();
    else if (post('take', {on:true, intent:++view.take})) {
      take.disabled = true;
      view.requested = true;
      view.takeTimer = deadline('Takeover');
    } else notice.textContent = 'Takeover request not sent.';
  });
  bar.append(button('Back', close), caption, take);
  const screen = el('pre', '', 'fleet-screen');
  screen.setAttribute('aria-label', 'Terminal');
  screen.tabIndex = 0;
  const notice = el('div', '', 'fleet-warning');
  notice.role = 'status';
  const controls = el('div', '', 'fleet-controls');
  const keys = el('div', '', 'fleet-keys');
  const editor = el('textarea');
  editor.rows = 2;
  editor.autocapitalize = 'off';
  editor.spellcheck = false;
  editor.placeholder = 'Text to paste';
  editor.setAttribute('aria-label', 'Pane draft');
  const paste = button('Paste', () => input('paste', {text: editor.value}), 'fleet-paste');
  const microphone = button('Record', () => record(microphone, target, dictate, fields => post('names', fields)), 'fleet-record');
  const ctrl = button('Ctrl', () => {
    const next = ctrl.getAttribute('aria-pressed') !== 'true';
    ctrl.setAttribute('aria-pressed', String(next));
    if (next) editor.focus();
  });
  const ctrlPressed = () => ctrl.getAttribute('aria-pressed') === 'true';
  function key(name, mods = {}) {
    input('key', {key:name, ...mods, ctrl:mods.ctrl || ctrlPressed()});
    ctrl.setAttribute('aria-pressed', 'false');
  }
  keys.append(ctrl);
  for (const [label, name] of [['Esc','Escape'], ['Tab','Tab'], ['\u2190','ArrowLeft'],
    ['\u2191','ArrowUp'], ['\u2193','ArrowDown'], ['\u2192','ArrowRight'], ['Backspace','Backspace'], ['Enter','Enter']]) {
    const b = button(label, () => key(name));
    if (name.startsWith('Arrow') || name === 'Backspace') b.setAttribute('aria-label', name);
    keys.append(b);
  }
  editor.addEventListener('beforeinput', event => {
    if (ctrlPressed() && scalar(event.data) && event.cancelable) {
      event.preventDefault();
      key(event.data);
    }
  });
  screen.onkeydown = event => {
    if (!active || event.metaKey || event.isComposing ||
        (!namedKeys.has(event.key) && !scalar(event.key))) return;
    event.preventDefault();
    key(event.key, {shift:event.shiftKey, ctrl:event.ctrlKey, alt:event.altKey});
  };
  editor.oninput = event => {
    edits++;
    check();
    if (event && view) view.pasteFailed = false;
    refresh();
  };
  // An input receipt that leaves the draft alone is not an edit. Counting it
  // would end a recording begun before the receipt arrived.
  function refresh() {
    editor.readOnly = [...pending.values()].some(x => x.kind === 'paste');
    paste.disabled = !editor.value || editor.readOnly;
    if (view?.draft) {
      if (editor.value) {
        if (!drafts.has(view.draft) && drafts.size >= 20) {
          const oldest = drafts.keys().next().value;
          recoverDrafts((machine, pane, id) => id === oldest);
        }
        drafts.set(view.draft, editor.value);
      }
      else drafts.delete(view.draft);
    }
  }
  const compose = el('div', '', 'fleet-compose');
  compose.append(editor, paste, microphone);
  controls.append(keys, compose);
  pane.append(bar, screen, notice, controls);
  root.replaceChildren(browser, pane);
  pane.hidden = controls.hidden = true;

  function target() {
    return active && view ? 'pane-' + view.id + '-' + view.take + '-' + edits + '-' + editor.value : '';
  }
  function retain(sent, status) {
    if (sent.kind !== 'dictation') return;
    reviewCard(view.machine, view.pane, status, sent.text);
  }
  function reviewCard(machine, pane, status, text) {
    const card = el('section');
    card.append(el('b', machine + ' / ' + pane + ' / ' + status),
      el('pre', text), button('Discard', () => card.remove()));
    document.getElementById('pane-review').append(card);
  }
  function recoverDrafts(matches) {
    for (const [id, text] of drafts) {
      const [machine, boot, pane, runtime] = JSON.parse(id);
      if (matches(machine, pane, id)) {
        reviewCard(machine, pane, 'Old draft / ' + boot + ' / runtime ' + runtime, text);
        drafts.delete(id);
      }
    }
  }
  function abandonInputs() {
    const unknown = pending.size > 0;
    for (const sent of pending.values()) {
      clearTimeout(sent.timer);
      retain(sent, 'Delivery unknown. Check before repeating.');
    }
    pending.clear();
    editor.readOnly = false;
    return unknown;
  }
  function input(kind, fields) {
    // A rejection can arrive between the two taps. Editing the draft or
    // retrying Paste starts a fresh attempt.
    const enter = kind === 'key' && fields.key === 'Enter';
    if (enter && view?.pasteFailed) return;
    let used = pending.size;
    for (const sent of pending.values()) used += sent.held.length;
    if (used >= capacity) {
      if (kind === 'paste' && view) view.pasteFailed = true;
      if (kind === 'dictation') review(fields.text);
      notice.textContent = 'Input queue full. Input not sent.';
      return;
    }
    if (kind === 'paste' && view) view.pasteFailed = false;
    // Hold Enter until its Paste has reached the queue. Disabling the key
    // instead would lose the common quick Paste, Enter. Keys after a held
    // Enter wait behind it, and an impatient second Enter is the same one.
    const batch = kind === 'key' && [...pending.values()].find(sent => sent.kind === 'paste');
    if (batch && (enter || batch.held.length)) {
      if (!enter || batch.held.at(-1)?.key !== 'Enter') batch.held.push(fields);
      return;
    }
    const id = ++serial;
    let failure = 'Pane unavailable. Input not sent.';
    if (!active || !view || !post('input', {id, kind, ...fields}, reason => { failure = reason; })) {
      if (kind === 'paste' && view) view.pasteFailed = true;
      if (kind === 'dictation') review(fields.text);
      notice.textContent = failure;
      return;
    }
    const sent = {kind, text:fields.text, take:view.take, held:[]};
    pending.set(id, sent);
    if (kind === 'paste') refresh();
    sent.timer = setTimeout(() => {
      abandonInputs();
      view.failed = true;
      post('close');
      release();
      take.disabled = true;
      notice.textContent = 'Input delivery unknown. Check the pane before repeating.';
    }, 10000);
  }
  function dictate(words) {
    if (!active || editor.readOnly) return review(words);
    if (editor.value) {
      editor.value += ' ' + words;
      editor.oninput();
    } else input('dictation', {text:words});
  }
  function release() {
    clearTimeout(view?.takeTimer);
    if (view && active) {
      if (!view.failed) {
        take.disabled = true;
        if (post('take', {on:false, intent:++view.take})) {
          view.requested = false;
          view.takeTimer = deadline('Release');
        } else {
          view.failed = true;
          notice.textContent = 'Release not sent. Open the pane again.';
        }
      }
      cancel('Pane released. Nothing sent.');
    }
    if (view) view.pasteFailed = false;
    active = false;
    ctrl.setAttribute('aria-pressed','false');
    controls.hidden = true;
    take.textContent = 'Take over';
  }
  function deadline(request) {
    const id = view.id;
    return setTimeout(() => {
      if (view?.id !== id || view.failed) return;
      post('close');
      receive({op:'error', view:id, error:request + ' unanswered. Open the pane again.'});
    }, 10000);
  }
  function close() {
    clearTimeout(view?.openTimer);
    if (view) view.failed = true;
    release();
    if (view) post('close');
    if (abandonInputs()) warning.textContent = 'Pane input delivery unknown. Check before repeating.';
    view = null;
    pane.hidden = true;
    browser.hidden = false;
    deferredText = null;
    screen.textContent = '';
  }
  // Only a live owner submission can initiate this handoff. The endpoint
  // checks the report evidence against drive state before returning the
  // first frame. A start may precede the first snapshot containing it.
  const machineKey = label => label.replace(/[A-Z]/g, c => c.toLowerCase());
  async function open(machine, pane_id, link, current, ready, original) {
    // Let the transcript finish appending this batch and restore its scroll
    // position before testing whether the owner is still at the latest turn.
    await Promise.resolve();
    if (!original?.boot || !link || !current || visible) return null;
    const deadline = performance.now() + 5000;
    const initial = serial;
    const connected = () => {
      const m = machines.find(m => machineKey(m.label) === machineKey(machine));
      return m?.boot === original.boot && m.connection === original.connection ? m : null;
    };
    let opening;
    while (performance.now() < deadline && !document.hidden && !visible && current()) {
      const m = connected();
      if (!m) break;
      if (!opening) {
        if (serial !== initial) break;
        if (m.panes.some(p => p.id === pane_id)) {
          if (!inspect(m, pane_id, link)) break;
          opening = view;
        }
      }
      if (opening) {
        if (view !== opening || opening.failed) break;
        // A matching runtime frame can arrive while selection holds the DOM
        // still. Takeover also disables the button independently of delivery.
        if (opening.hasText && ready() && view === opening && !opening.failed) {
          // A queued microtask can replace the view before the caller resumes.
          // Only commit the exact frame's view at the point of navigation.
          return () => {
            if (view !== opening || opening.failed || visible || document.hidden) return false;
            if (!connected()) {
              close();
              return false;
            }
            opening.verified = true;
            return true;
          };
        }
      }
      await new Promise(done => setTimeout(done, 50));
    }
    if (opening && view === opening) close();
    return null;
  }
  function inspect(m, pane_id, link) {
    close();
    const machine = m.label;
    if (!m?.boot || !m.panes.some(p => p.id === pane_id)) {
      warning.textContent = 'Pane unavailable. Check the fleet.';
      return false;
    }
    view = {id:++serial, machine, pane:pane_id, take:0, verified:!link, boot:m.boot};
    caption.replaceChildren(el('b',machine), el('small',pane_id));
    editor.value = '';
    editor.oninput();
    atEnd = true;
    view.openTimer = deadline('Pane request');
    screen.textContent = 'Loading pane...';
    take.disabled = true;
    notice.textContent = '';
    pane.hidden = false;
    browser.hidden = true;
    if (!post('open', {machine, boot:m.boot, connection:m.connection, pane:pane_id, link})) {
      close();
      warning.textContent = 'Fleet disconnected.';
      return false;
    }
    return true;
  }
  let deferredText = null, atEnd = true, height = 0;
  screen.addEventListener('scroll', () => {
    if (height !== screen.clientHeight) return;
    atEnd = screen.scrollHeight - screen.scrollTop - screen.clientHeight < 24;
  });
  // Keep the prompt in sight during orientation changes and keyboard
  // animation, without pulling somebody reading older lines to the end.
  new ResizeObserver(() => {
    height = screen.clientHeight;
    if (atEnd) screen.scrollTop = screen.scrollHeight;
  }).observe(screen);
  function displayText(text) {
    if (window.getSelection()?.containsNode(screen, true)) {
      deferredText = text;
      return;
    }
    deferredText = null;
    if (screen.textContent !== text) {
      screen.textContent = text;
      if (atEnd || take.disabled) screen.scrollTop = screen.scrollHeight;
    }
  }
  document.addEventListener('selectionchange', () => {
    if (view && deferredText !== null) displayText(deferredText);
  });
  function receive(msg) {
    if (msg.op === 'list') {
      machines = msg.machines;
      if (visible) renderList();
      return;
    }
    if (msg.op === 'unavailable') {
      unavailable = msg.error;
      renderList();
      return;
    }
    if (msg.op === 'error' && !msg.view) {
      warning.textContent = msg.error;
      return;
    }
    if (!view || msg.view !== view.id || view.failed) return;
    switch (msg.op) {
      case 'error':
        clearTimeout(view.openTimer);
        view.failed = true;
        release();
        take.disabled = true;
        notice.textContent = msg.error + (abandonInputs() ? ' Input delivery unknown.' : '');
        break;
      case 'take':
        if (!view.takeTimer || msg.intent !== view.take || msg.on !== view.requested) return;
        clearTimeout(view.takeTimer);
        view.takeTimer = null;
        take.disabled = false;
        if (!msg.on || !visible || document.hidden) {
          release();
          return;
        }
        active = true;
        controls.hidden = false;
        take.textContent = 'Release';
        screen.scrollTop = screen.scrollHeight;
        break;
      case 'text': {
        if (!msg.runtime) return;
        clearTimeout(view.openTimer);
        const key = JSON.stringify([view.machine, view.boot, view.pane, msg.runtime]);
        if (!view.hasText) {
          recoverDrafts((machine, pane, id) => machine === view.machine && pane === view.pane && id !== key);
          view.draft = key;
          editor.value = drafts.get(key) || '';
          editor.oninput();
        } else if (view.draft !== key) {
          close();
          warning.textContent = 'Pane restarted. Open it again.';
          return;
        }
        view.hasText = true;
        displayText(msg.text);
        if (!view.takeTimer) take.disabled = false;
        break;
      }
      case 'input': {
        const sent = pending.get(msg.id);
        if (!sent) break;
        pending.delete(msg.id);
        clearTimeout(sent.timer);
        if (msg.error) {
          notice.textContent = msg.error;
          if (sent.kind === 'paste') view.pasteFailed = true;
          retain(sent, msg.error);
        } else if (sent.kind === 'paste') {
          editor.value = '';
          if (active && sent.take === view.take && visible && !document.hidden)
            for (const fields of sent.held) input('key', fields);
          editor.oninput();
          break;
        }
        refresh();
        break;
      }
    }
  }
  document.addEventListener('visibilitychange', () => {
    if (document.hidden && view) close();
  });
  return {
    receive, open,
    recover: () => recoverDrafts(() => true),
    connections() {
      const saved = new Map(machines.map(m => [machineKey(m.label), {boot:m.boot, connection:m.connection}]));
      return label => saved.get(machineKey(label));
    },
    show() { if (view && !view.verified) close(); visible = true; renderList(); },
    hide() { visible = false; close(); },
    offline() { unavailable = ""; serial++; close(); machines = []; renderList(); }
  };
}
