import {render} from './chat.js?__BUILD__';
import {fleet, lookup} from './fleet.js?__BUILD__';
import {microphone} from './audio.js?__BUILD__';

const $ = id => document.getElementById(id);
const history = $('history'), events = $('events'), draft = $('draft');
let socket, timer, reading, pending, summary, first = 0, end = 0, online = false;
let follow, last, navigation = 0, expired, held, correction, sequence = 0;
let proposal;
const voice = microphone(send, warn, controls);
const panes = fleet($('fleet'), send, voice.record, voice.cancel, text => voice.review(text, false));
const bound = () => ({id:summary.id, revision:summary.revision});
const visible = () => !$('master').hidden && !document.hidden;
const latest = () => history.scrollHeight - history.scrollTop - history.clientHeight < 48;
const locked = () => !$('uncertain').hidden || !online || pending || correction || end !== summary?.revision;
function warn(message) {
  $('warning').textContent = message;
  $('warning').hidden = !message;
}
const encoder = new TextEncoder();
const messageBytes = 128 * 1024; // matches the service's message limit, including JSON escaping
const backlogBytes = 128 * 1024;
function send(message, reject = () => {}) {
  const frame = message instanceof ArrayBuffer ? message : JSON.stringify(message);
  const bytes = typeof frame === 'string' ? encoder.encode(frame).length : frame.byteLength;
  if (bytes > messageBytes) {
    reject('Shorten the message. The limit is 128 KiB including JSON and escaping.');
    return false;
  }
  if (socket?.readyState !== WebSocket.OPEN || socket.bufferedAmount + bytes > backlogBytes) return false;
  socket.send(frame);
  return true;
}
function master(op, data, reject) {
  const serial = ++sequence;
  return send({type:'master', serial, op, ...data}, reject) ? {serial, op, deadline:performance.now() + 20000} : null;
}
function read(op, data) {
  if (reading || pending) return;
  clearTimeout(timer);
  reading = master(op, data);
  if (!reading && socket?.readyState === WebSocket.OPEN) schedule(500);
}
function schedule(delay = 0) {
  clearTimeout(timer);
  timer = setTimeout(() => {
    if (reading || pending || document.hidden) return;
    read('poll', {id:summary?.id ?? '', after:end});
  }, delay);
}
function controls() {
  const idle = summary?.state === 'idle', working = summary?.state === 'working';
  const busy = locked() || voice.busy();
  $('session').hidden = working || summary?.state === 'blocked';
  $('session').disabled = !!busy || !idle;
  $('interrupt').hidden = !working;
  $('interrupt').disabled = !!busy;
  $('choice').hidden = !idle || !expired;
  $('continue').disabled = !!busy;
  $('send').disabled = !!busy || !idle || held || !draft.value.trim();
  if (!voice.busy()) $('record').disabled = !!locked() || held || working;
  $('older').hidden = !first;
  $('older').disabled = !!pending || !online;
  draft.readOnly = pending?.op === 'say';
  $('keep').disabled = draft.readOnly;
  for (const button of events.querySelectorAll('button[data-revision]')) {
    button.disabled = !!busy || !canDecide() || button.dataset.revision !== String(end) || summary.state !== 'blocked';
  }
}
function revokeFollow() {
  navigation++;
  follow = null;
}
function act(op, data = {}) {
  if (locked() || !visible() || voice.busy()) return false;
  if (op === 'say' || op === 'interrupt' || (op === 'session' && !held)) revokeFollow();
  if (op === 'say' && encoder.encode(data.text).length > 16384) {
    warn('Shorten the message to 16384 UTF-8 bytes.');
    return false;
  }
  let failure = 'Disconnected. Nothing sent.';
  const request = master(op, {...bound(),...data}, reason => { failure = reason; });
  if (!request) {
    warn(failure);
    return false;
  }
  warn('');
  pending = {...request, navigation, connections:op === 'say' ? panes.connections() : null};
  clearTimeout(timer);
  controls();
  return true;
}
function node(tag, text) {
  const n = document.createElement(tag);
  n.textContent = text;
  return n;
}
function entry(event, time, revision) {
  const {kind, action, output} = event;
  const card = document.createElement('article');
  card.className = kind;
  const titles = {owner:'You', answer:'Master', approval:'Approval required', held:'Waiting for session choice',
    running:'Attempt', report:'Result', new_session:'New session', continued:'Session continued', denied:'Denied',
    advisory:'Notice', fault:'Error', recovered:'Recovered', compacted:'Conversation compacted'};
  const when = time ? new Date(time*1000).toLocaleTimeString([], {hour:'2-digit',minute:'2-digit'}) : '';
  card.append(node('small', [titles[kind] || kind, when].filter(Boolean).join('  /  ')));
  if (action || output != null) {
    const title = action ? event.description
      : [output.machine, output.pane_id, output.outcome || output.error || 'View report'].filter(Boolean).join(' / ');
    const detail = node('pre', action ? event.task : JSON.stringify(output, null, 2));
    if (kind === 'approval') {
      card.append(node('b',title));
      if (event.task != null) card.append(detail);
      if (revision === summary.revision && summary.state === 'blocked') {
        const marker = node('div', 'End of proposal');
        card.append(marker);
        proposal = {marker, revision};
        for (const approve of [false,true]) {
          const b = node('button', approve ? 'Approve' : 'Deny');
          b.dataset.revision = revision;
          b.disabled = true;
          onTurn(b, () => {
            if (canDecide() && revision === summary.revision && summary.state === 'blocked') act('decide',{approve});
          });
          card.append(b);
        }
      }
    } else {
      const details = document.createElement('details');
      details.append(node('summary', title),detail);
      if (output?.submission) card.append(node('div', 'Submission ' + output.submission));
      card.append(action && event.task == null ? node('b',title) : details);
    }
  } else if (event.document) card.append(render(event.document, true));
  else card.append(event.text ?? event.message ?? '');
  return card;
}
function canDecide() {
  if (!visible() || !proposal || proposal.revision !== summary.revision ||
      end !== summary.revision || summary.state !== 'blocked') return false;
  const rect = proposal.marker.getBoundingClientRect();
  const box = history.getBoundingClientRect();
  const viewport = window.visualViewport;
  const top = viewport?.offsetTop ?? 0;
  const bottom = top + (viewport?.height ?? innerHeight);
  if (!history.clientHeight || !rect.height || !rect.width ||
      rect.top < Math.max(box.top, top) || rect.bottom > Math.min(box.bottom, bottom)) return false;
  const x = rect.left + rect.width / 2;
  // Hit testing snaps to device pixels, so sample clear of the marker's edges.
  return [rect.top + 2, rect.bottom - 2].every(y => document.elementFromPoint(x,y) === proposal.marker);
}
new ResizeObserver(position).observe(history);
window.visualViewport?.addEventListener('resize', position);
window.visualViewport?.addEventListener('scroll', position);
function position() {
  $('latest').hidden = !!proposal || latest();
  controls();
}
history.onscroll = () => {
  // Reading a long proposal is part of the order it belongs to. A recording
  // is bound to the navigation count, so only a pending send may advance it.
  if (visible() && !latest() && summary?.state !== 'blocked') {
    if (pending?.op === 'say') revokeFollow();
    else follow = null;
  }
  position();
};
$('latest').onclick = () => { history.scrollTop = history.scrollHeight; };
function followRequest(event,index) {
  if (follow == null || !visible() || index < follow.index) return;
  if (follow.opening) return;
  const a = last?.kind === 'running' && last.action;
  if (event.kind !== 'report' || !(a?.drive === 'show' || (a?.drive === 'start' && a.show))) return;
  const ticket = follow;
  follow = null;
  const link = event.started || event.output;
  if (!link || link.machine !== a.machine || event.output?.error || event.output?.outcome === 'failed') return;
  if (a.drive === 'start' ? !event.started?.submission : link.pane_id !== a.pane_id) return;
  ticket.opening = true;
  follow = ticket;
  const current = () => ticket === follow && visible() && latest();
  const ready = () => current() && !locked() && !held && !voice.busy();
  panes.open(link.machine, link.pane_id, link, current, ready, ticket.connections.get(link.machine)).then(ok => {
    if (!current()) return;
    const canSwitch = ready();
    follow = null;
    if (ok && canSwitch) select('fleet');
    else if (canSwitch) warn('Could not verify the live agent pane.');
  });
}
function update(msg) {
  const tail = latest() || msg.reset;
  if (msg.reset) {
    navigation++;
    events.replaceChildren();
    first = end = msg.start;
    last = follow = null;
  }
  if (msg.start !== end) return schedule();
  if (msg.reset || summary?.id !== msg.conversation.id || summary?.revision !== msg.conversation.revision) {
    proposal?.marker.remove();
    proposal = null;
    events.querySelectorAll('button[data-revision]').forEach(b => b.remove());
  }
  summary = msg.conversation;
  held = msg.held;
  expired = msg.expired;
  if ($('status').dataset.state === 'offline') warn('');
  online = true;
  for (const [i,event] of msg.events.entries()) {
    if ((event.kind === 'owner' && end !== follow?.index) ||
        (['held','new_session'].includes(event.kind) && (follow?.opening || end >= follow?.index))) revokeFollow();
    if (tail) followRequest(event,end);
    else revokeFollow();
    events.append(entry(event, msg.times?.[i], ++end));
    last = event;
  }
  if (end === summary.revision && summary.state === 'idle' && !held && !follow?.opening) follow = null;
  $('welcome').hidden = end > 0;
  $('stream').hidden = !msg.draft;
  if (msg.draft) $('stream').replaceChildren(render(msg.draft));
  $('status').textContent = 'speilegg / ' + ({idle:'Idle',working:'Working',blocked:'Blocked'})[summary.state];
  $('status').dataset.state = summary.state;
  document.title = summary.state === 'blocked' ? 'Approval required | shepr' : 'shepr';
  if (tail && visible() && (!proposal || msg.events.length)) {
    history.scrollTop = history.scrollHeight;
    const approval = events.lastElementChild;
    if (proposal && last?.kind === 'approval' && approval.offsetHeight > history.clientHeight) {
      approval.scrollIntoView({block:'start'});
    }
  }
  voice.check();
  position();
  schedule(end < summary.revision ? 0 : summary.state === 'working' ? 450 : 1500);
}
function showUsage(accounts, reset) {
  $('codex-reset').hidden = !reset;
  $('reset-title').textContent = reset?.title ?? '';
  $('reset-eta').textContent = reset?.when ?? '';
  const list = $('accounts');
  if (!accounts.length) {
    list.textContent = 'No accounts reported by connected machines.';
    return;
  }
  list.replaceChildren(...accounts.map(account => {
    const card = document.createElement('section');
    const heading = document.createElement('div');
    heading.append(node('h2', account.label));
    for (const host of account.hosts) {
      const line = node('div', host.name);
      if (host.message) line.append(node('span', host.message));
      heading.append(line);
    }
    card.append(heading);
    if (account.reason) card.append(node('p', account.reason));
    for (const {label, left, reset, age} of account.windows) {
      const row = document.createElement('div');
      row.className = 'budget';
      const title = node('b', label);
      if (age) title.append(node('small', 'Seen ' + age));
      row.append(title, node('span', reset === '?' ? 'Reset unknown' :
        reset === 'due' ? 'Reset due' : 'Resets in ' + reset));
      row.append(node('strong', left == null ? '?' : left + '%'));
      if (left != null) {
        if (left <= 10) row.classList.add('low');
        const bar = document.createElement('progress');
        bar.max = 100;
        bar.value = left;
        bar.setAttribute('aria-label', account.label + ' ' + label + ' remaining');
        row.append(bar);
      }
      card.append(row);
    }
    return card;
  }));
}
function receive(msg) {
  if (msg.type === 'usage') return showUsage(msg.accounts, msg.codexReset);
  if (msg.type === 'fleet') {
    if (msg.op === 'names' && correction?.id === msg.id) correction.deliver(msg.text);
    else panes.receive(msg);
    return;
  }
  if (['ready','preview','final','voice_error'].includes(msg.type)) return voice.receive(msg);
  if (reading && msg.serial === reading.serial && msg.op === reading.op) {
    reading = null;
    if (msg.type === 'poll' && msg.op === 'poll') return update(msg);
    if (msg.type === 'earlier' && msg.op === 'earlier' && msg.page?.conversation?.id === summary?.id
        && msg.before === first) {
      const height = history.scrollHeight;
      first -= msg.page.events.length;
      events.prepend(...msg.page.events.map((event,i) => entry(event,msg.page.times[i],first+i+1)));
      history.scrollTop += history.scrollHeight - height;
    } else if (msg.type !== 'retry') {
      unavailable(msg.error || 'Master read failed.');
      return schedule(2000);
    }
    controls();
    return schedule();
  }
  if (!pending || msg.serial !== pending.serial || msg.op !== pending.op) return;
  if (msg.type === 'accepted') {
    if (pending.op === 'say') {
      if (pending.navigation === navigation && msg.follow != null)
        follow = {index:msg.follow, connections:pending.connections};
      draft.value = '';
    }
    warn('');
  } else if (msg.type === 'offline') {
    unavailable(msg.error + ' Nothing sent.');
  } else if (msg.type === 'error' && !msg.unknown) {
    $('status').dataset.state = '';
    warn(msg.error);
  } else {
    $('uncertain').hidden = false;
  }
  pending = null;
  online = false;
  controls();
  schedule(msg.type === 'offline' ? 2000 : 0);
}
function abort(reason) {
  revokeFollow();
  voice.cancel(reason);
  if (correction) {
    voice.review(correction.text);
    correction = null;
  }
}
function unavailable(reason) {
  online = false;
  if (!pending && !$('master').hidden) abort(reason);
  $('status').textContent = 'speilegg / Offline';
  $('status').dataset.state = 'offline';
  warn(reason);
  controls();
}
$('reload').onclick = () => location.reload();
function connect() {
  if (!$('stale').hidden) return;
  const ws = socket = new WebSocket(new URL('/ws?__BUILD__',location.href).href.replace(/^http/,'ws'));
  ws.onopen = () => schedule();
  ws.onmessage = e => {
    if (ws !== socket) return;
    const msg = JSON.parse(e.data);
    if (msg.type === 'pong') pongBy = performance.now() + 45000;
    else receive(msg);
  };
  ws.onclose = disconnect;
  function disconnect(event) {
    if (ws !== socket) return;
    clearInterval(watchdog);
    socket = null;
    reading = null;
    if (pending) $('uncertain').hidden = false;
    pending = null;
    if ($('master').hidden) voice.cancel('Disconnected. Nothing sent.');
    unavailable(event.code === 1011 ? 'Fleet unavailable. Reconnecting...' :
      'Disconnected from speilegg. Reconnecting...');
    panes.offline();
    $('codex-reset').hidden = true;
    $('accounts').textContent = 'Waiting for readings...';
    if (event.code === 4001) {
      panes.recover();
      $('stale').hidden = false;
      warn('');
      $('status').textContent = 'Reload required';
      return;
    }
    setTimeout(() => { if (!socket && !document.hidden) connect(); },1500);
  }
  // A pong proves nothing about an individual command. Retire the socket
  // immediately, even if the transport never completes a close handshake.
  const watchdog = setInterval(() => {
    const now = performance.now();
    if (now >= reading?.deadline || now >= pending?.deadline || now >= pongBy) {
      disconnect({code:1006});
      ws.close();
    }
  }, 1000);
  let pongBy = performance.now() + 45000;
}
const tabs = document.querySelectorAll('nav button');
function select(view) {
  if (!$(view).hidden) return;
  abort('View changed. Nothing sent.');
  for (const tab of tabs) {
    const id = tab.getAttribute('aria-controls');
    tab.setAttribute('aria-pressed', String(id === view));
    $(id).hidden = id !== view;
  }
  if (view === 'fleet') panes.show();
  else panes.hide();
  if (view === 'master') position();
}
$('checked').onclick = () => { $('uncertain').hidden = true; controls(); };
for (const tab of tabs) tab.onclick = () => select(tab.getAttribute('aria-controls'));
// Keep a touch that spans a status update bound to the displayed turn.
function onTurn(button, action) {
  let started;
  const turn = () => JSON.stringify([target(), voice.busy(), button.disabled]);
  button.onpointerdown = () => { started = turn(); };
  button.onkeydown = event => {
    if (event.key === 'Enter' || event.key === ' ') started = undefined;
  };
  button.onpointercancel = () => { started = null; };
  button.onclick = event => {
    const accessible = !event.detail && !event.pointerType && started === undefined;
    if (!accessible && started !== turn()) warn('Master changed. Review the current turn.');
    else action();
    started = undefined;
  };
}
onTurn($('session'), () => act('session',{new:true}));
onTurn($('continue'), () => act('session',{new:false}));
onTurn($('interrupt'), () => act('interrupt'));
onTurn($('send'), () => act('say',{text:draft.value}));
$('older').onclick = () => {
  read('earlier',{id:summary.id,before:first});
};
draft.oninput = () => { revokeFollow(); voice.check(); controls(); };
$('discard').onclick = () => { $('heard').value = ''; $('review').hidden = true; };
$('keep').onclick = () => {
  revokeFollow();
  draft.value = [draft.value,$('heard').value].filter(Boolean).join(' ');
  $('discard').click();
  select('master');
  controls();
};
function target() {
  return JSON.stringify([summary?.id,summary?.revision,summary?.state,held,expired,draft.value,visible(),navigation]);
}
onTurn($('record'), () => {
  // The same button stops a recording, whose target includes the navigation
  // count. Only a new recording revokes.
  if (!voice.busy() && summary?.state !== 'blocked') revokeFollow();
  const token = target();
  const decision = canDecide() && last?.kind === 'approval' && last.action.drive !== 'publish';
  voice.record($('record'), target, text => {
    const id = ++sequence;
    function deliver(words) {
      if (correction?.id !== id) return;
      correction = null;
      controls();
      if (token !== target() || locked()) return voice.review(words);
      if (draft.value) {
        draft.value += ' ' + words;
        return controls();
      }
      if (summary.state === 'blocked') {
        // A name match can turn "project yes" into "yes".
        const answer = text.trim().toLowerCase().replace(/[.!,]+$/,'');
        if (!decision || !canDecide() || !['yes','ja','no','nei'].includes(answer)
          || !act('decide',{approve:['yes','ja'].includes(answer)})) voice.review(text);
      } else {
        draft.value = words;
        act('say',{text:words});
      }
    }
    correction = lookup(id, text, fields => send({type:'fleet',op:'names',...fields}), deliver);
    controls();
    correction.start();
  });
});
document.addEventListener('visibilitychange', () => {
  if (document.hidden) abort('Recording interrupted. Nothing sent.');
  else {
    position();
    if (!socket) connect();
    else schedule();
  }
});
window.addEventListener('pagehide', () => { abort('Page closed.'); socket?.close(); });
setInterval(() => { if (!document.hidden) send({type:'ping'}); },12000);
controls();
connect();
