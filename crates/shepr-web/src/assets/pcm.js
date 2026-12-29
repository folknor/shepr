// Integrate the microphone's actual sample rate into mono 16 kHz frames.
// The last message on explicit stop follows every PCM buffer on this port.
class Capture extends AudioWorkletProcessor {
  constructor() {
    super();
    this.block = new Int16Array(800);
    this.length = this.phase = this.sum = this.count = 0;
    this.port.onmessage = () => {
      if (this.done) return;
      this.flush();
      this.done = true;
      this.port.postMessage(null);
    };
  }
  flush() {
    if (this.length) this.port.postMessage(this.block.slice(0, this.length));
    this.length = 0;
  }
  process(inputs) {
    if (this.done) return false;
    const samples = inputs[0]?.[0];
    if (!samples?.length) {
      // The graph can start before the source connects.
      if (!this.started) return true;
      this.done = true;
      this.port.postMessage('lost');
      return false;
    }
    this.started = true;
    for (const x of samples) {
      this.sum += x;
      this.count++;
      this.phase += 16000;
      if (this.phase >= sampleRate) {
        this.phase -= sampleRate;
        this.block[this.length++] = Math.round(32767 * Math.max(-1, Math.min(1, this.sum / this.count)));
        this.sum = this.count = 0;
        if (this.length === this.block.length) this.flush();
      }
    }
    return true;
  }
}
registerProcessor('capture', Capture);
