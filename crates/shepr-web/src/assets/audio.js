const {rate, budget, packet} = __PCM_SETTINGS__;
const watchdogSlackMs = 1000;

// Little-endian recording id and zero-based packet sequence, then mono Q15.
export function encode(id, sequence, data) {
  const header = 2 * Uint32Array.BYTES_PER_ELEMENT;
  const view = new DataView(new ArrayBuffer(header + data.byteLength));
  view.setUint32(0, id, true);
  view.setUint32(Uint32Array.BYTES_PER_ELEMENT, sequence, true);
  data.forEach((sample, i) => view.setInt16(header + i * data.BYTES_PER_ELEMENT, sample, true));
  return view.buffer;
}

const $ = id => document.getElementById(id);

// All asynchronous continuations check object identity. A Stop only requests
// the final text. It cannot send it after navigation or a second recording.
export function microphone(send, notify, changed) {
  let next = 0, current;
  const language = $('language');
  language.onclick = () => { language.textContent = language.textContent === 'NO' ? 'EN' : 'NO'; };
  const release = r => {
    clearTimeout(r.timer);
    r.track = null;
    r.stream?.getTracks().forEach(track => track.stop());
    const {node, context} = r;
    r.stream = r.node = r.context = null;
    try {
      node?.disconnect();
      if (context && context.state !== 'closed') return context.close();
    } catch (error) {
      return Promise.reject(error);
    }
  };
  function clear(r) {
    current = null;
    release(r)?.catch(() => {
      if (next === r.id) notify('Microphone cleanup failed. Reload the page.');
    });
    r.button.replaceChildren(...r.original);
    r.button.classList.remove('recording');
    r.button.disabled = false;
    $('voice').hidden = true;
    $('preview').textContent = '';
    language.disabled = false;
    changed();
  }
  function review(text, master = true) {
    if (text) {
      $('heard').value = text;
      // A pane may have closed or changed runtime. Its transcript stays
      // selectable for manual copying, never a shortcut into Master.
      $('keep').hidden = !master;
      $('reviewTitle').textContent = master ? 'Review transcript' : 'Pane transcript';
      $('review').hidden = false;
    }
  }
  function cancel(reason) {
    if (!current) return;
    const r = current;
    send({type:'cancel', id:r.id});
    if (reason) {
      review(r.heard, r.master);
      notify(reason);
    }
    clear(r);
  }
  $('cancel').onclick = () => cancel();
  function valid(r) {
    if (r !== current) return false;
    if (document.hidden || r.target() !== r.token || !r.button.isConnected) {
      cancel('Destination changed. Nothing sent.');
      return false;
    }
    return true;
  }
  function timeout(r, ms) {
    clearTimeout(r.timer);
    r.timer = setTimeout(() => {
      if (r === current) cancel('Recording timed out. Nothing sent.');
    }, ms);
  }
  function capturing(r) {
    return r.track?.readyState === 'live' && !r.track.muted && r.context.state === 'running';
  }
  async function block(r, data) {
    if (!valid(r)) return;
    if (r.flushed || data === 'lost') return cancel('Microphone interrupted.');
    if (data === null) {
      if (!r.stopping || !r.samples || !capturing(r)) return cancel('Audio interrupted.');
      r.flushed = true;
      try {
        const released = release(r);
        // Release clears the timer, and closing the context can hang.
        timeout(r, 3000);
        await released;
      } catch {
        if (current === r) cancel('Microphone cleanup failed. Nothing sent.');
        return;
      }
      if (!valid(r)) return;
      r.waiting = true;
      // The service allows a minute plus twice the length of the recording,
      // final_wait in shepr-voice. Wait a little longer, to hear its answer.
      timeout(r, 65000 + 2000 * r.samples / rate);
      if (!send({type:'stop', id:r.id, count:r.count})) cancel('Recording disconnected.');
      return;
    }
    if (r.samples + data.length > budget) return cancel('Recording limit reached.');
    r.samples += data.length;
    const bytes = encode(r.id, r.count++, data);
    if (!send(bytes)) cancel('Audio interrupted.');
  }
  async function record(button, target, finish, names) {
    if (current) {
      const r = current;
      if (button !== r.button || !r.node || r.stopping || !valid(r)) return;
      if (!capturing(r)) return cancel('Microphone interrupted.');
      r.stopping = true;
      button.disabled = true;
      $('phase').textContent = 'Finishing...';
      timeout(r, 3000);
      r.node.port.postMessage('stop');
      return;
    }
    if (!$('review').hidden) return notify('Review the last recording first.');
    const r = {id:++next, count:0, samples:0, button, target, token:target(), finish,
      master:button === $('record'), names, original:[...button.childNodes], heard:''};
    current = r;
    language.disabled = true;
    button.disabled = true;
    $('voice').hidden = false;
    $('phase').textContent = 'Starting microphone...';
    changed();
    timeout(r, 30000);
    let failure = 'Audio context unavailable.';
    try {
      const context = r.context = new AudioContext();
      await context.resume();
      if (!valid(r)) return;
      if (context.sampleRate < rate) return cancel('Microphone sample rate too low.');
      failure = 'Audio worklet unavailable.';
      await context.audioWorklet.addModule('/pcm.js?__BUILD__');
      if (!valid(r)) return;
      failure = 'Microphone unavailable.';
      const stream = await navigator.mediaDevices.getUserMedia({audio:{channelCount:1}});
      if (!valid(r)) {
        stream.getTracks().forEach(t => t.stop());
        return;
      }
      failure = 'Microphone connection failed.';
      r.stream = stream;
      const track = r.track = stream.getAudioTracks()[0];
      if (!capturing(r)) return cancel('Microphone interrupted.');
      const interrupted = () => { if (current === r && r.track) cancel('Microphone interrupted.'); };
      track.onended = track.onmute = interrupted;
      context.onstatechange = () => { if (context.state !== 'running') interrupted(); };
      if (!send({type:'record', id:r.id, language:language.textContent.toLowerCase()}))
        return cancel('Recording disconnected.');
      const node = r.node = new AudioWorkletNode(context, 'capture', {
        channelCount:1, channelCountMode:'explicit', processorOptions:{rate, packet},
      });
      node.port.onmessage = event => block(r, event.data);
      node.onprocessorerror = interrupted;
      context.createMediaStreamSource(stream).connect(node);
      node.connect(context.destination);
      button.textContent = 'Stop';
      button.classList.add('recording');
      button.disabled = false;
      $('phase').textContent = 'Recording';
      timeout(r, 1000 * budget / rate + watchdogSlackMs);
    } catch (error) {
      if (failure === 'Microphone unavailable.' && error.name === 'NotAllowedError')
        failure = 'Microphone permission denied.';
      if (r === current) cancel(failure);
    }
  }
  function receive(msg) {
    const r = current;
    if (!r || msg.id !== r.id || !valid(r)) return;
    if (msg.type === 'voice_error') return cancel(msg.error);
    if (msg.type === 'preview' && !r.correcting) $('preview').textContent = r.heard = msg.text;
    if (msg.type !== 'final' || !r.waiting) return;
    r.waiting = false;
    r.correcting = true;
    r.decision = msg.decision;
    $('preview').textContent = r.heard = msg.text;
    $('phase').textContent = 'Checking names...';
    clearTimeout(r.timer);
    r.timer = setTimeout(() => deliver(r), 1000);
    if (!r.names({id:r.id, text:r.heard})) deliver(r);
  }
  function correct(msg) {
    const r = current;
    if (r?.correcting && msg.id === r.id && msg.op === (r.master ? 'names' : 'pane-names'))
      deliver(r, msg.text);
  }
  function deliver(r, words) {
    if (!valid(r)) return;
    clear(r);
    if (r.heard) r.finish(words || r.heard, r.heard, r.decision);
  }
  return {record, receive, correct, cancel, review, busy:() => !!current, check:() => current && valid(current)};
}
