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
    r.node?.disconnect();
    if (r.context && r.context.state !== 'closed') r.context.close().catch(() => {});
    r.stream = r.node = r.context = null;
  };
  function clear(r) {
    current = null;
    release(r);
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
      review(r.heard, r.button === $('record'));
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
  function block(r, data) {
    if (!valid(r)) return;
    if (data === 'lost') return cancel('Microphone interrupted.');
    if (data === null) {
      if (!r.stopping || !capturing(r)) return cancel('Audio interrupted.');
      release(r);
      // The service allows a minute plus twice the length of the recording,
      // final_wait in shepr-voice. Wait a little longer, to hear its answer.
      timeout(r, 65000 + r.samples / 8);
      if (!send({type:'stop', id:r.id, count:r.count})) cancel('Recording disconnected.');
      return;
    }
    if (r.samples + data.length > 120 * 16000) return cancel('Two minute limit reached.');
    r.samples += data.length;
    const bytes = new ArrayBuffer(8 + data.byteLength);
    const view = new DataView(bytes);
    view.setUint32(0, r.id, true);
    view.setUint32(4, r.count++, true);
    for (let i = 0; i < data.length; i++) view.setInt16(8 + 2*i, data[i], true);
    if (!send(bytes)) cancel('Audio interrupted.');
  }
  async function record(button, target, finish) {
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
      original:[...button.childNodes], heard:''};
    current = r;
    language.disabled = true;
    button.disabled = true;
    $('voice').hidden = false;
    $('phase').textContent = 'Starting microphone...';
    changed();
    timeout(r, 30000);
    try {
      const context = r.context = new AudioContext();
      await context.resume();
      if (!valid(r)) return;
      await context.audioWorklet.addModule('/pcm.js?__BUILD__');
      if (!valid(r)) return;
      const stream = await navigator.mediaDevices.getUserMedia({audio:{channelCount:1}});
      if (!valid(r)) {
        stream.getTracks().forEach(t => t.stop());
        return;
      }
      r.stream = stream;
      const track = r.track = stream.getAudioTracks()[0];
      if (!capturing(r)) return cancel('Microphone interrupted.');
      const interrupted = () => { if (current === r && r.track) cancel('Microphone interrupted.'); };
      track.onended = track.onmute = interrupted;
      context.onstatechange = () => { if (context.state !== 'running') interrupted(); };
      if (!send({type:'record', id:r.id, language:language.textContent.toLowerCase()}))
        return cancel('Recording disconnected.');
      const node = r.node = new AudioWorkletNode(context, 'capture', {channelCount:1, channelCountMode:'explicit'});
      node.port.onmessage = event => block(r, event.data);
      node.onprocessorerror = interrupted;
      context.createMediaStreamSource(stream).connect(node);
      node.connect(context.destination);
      button.textContent = 'Stop';
      button.classList.add('recording');
      button.disabled = false;
      $('phase').textContent = 'Recording';
      timeout(r, 121000);
    } catch {
      if (r === current) cancel('Microphone unavailable. Check permission or type your message.');
    }
  }
  function receive(msg) {
    const r = current;
    if (!r || msg.id !== r.id || !valid(r)) return;
    if (msg.type === 'voice_error') return cancel(msg.error);
    if (msg.type === 'preview') $('preview').textContent = r.heard = msg.text;
    if (msg.type === 'final' && r.stopping && !r.track) {
      clear(r);
      r.finish(msg.text);
    }
  }
  return {record, receive, cancel, review, busy:() => !!current, check:() => current && valid(current)};
}
