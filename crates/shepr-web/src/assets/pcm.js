// Integrate the microphone's actual sample rate into mono 16 kHz frames.
// The last message on explicit stop follows every PCM buffer on this port.
class Capture extends AudioWorkletProcessor {
  constructor({processorOptions}) {
    super();
    this.rate = processorOptions.rate;
    this.block = new Int16Array(processorOptions.packet);
    this.length = this.phase = this.sum = this.count = 0;
    this.port.onmessage = ({data}) => {
      if (this.done || data !== 'stop') return;
      // Round a partial final interval up only when it contains input.
      if (this.count) this.emit();
      this.flush();
      this.done = true;
      this.port.postMessage(null);
    };
  }
  flush() {
    if (this.length) this.port.postMessage(this.block.slice(0, this.length));
    this.length = 0;
  }
  emit() {
    const value = Math.round(32768 * this.sum / this.count);
    this.block[this.length++] = Math.max(-32768, Math.min(32767, value));
    this.sum = this.count = 0;
    if (this.length === this.block.length) this.flush();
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
      this.phase += this.rate;
      if (this.phase >= sampleRate) {
        this.phase -= sampleRate;
        this.emit();
      }
    }
    return true;
  }
}
registerProcessor('capture', Capture);
