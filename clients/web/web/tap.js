// Hands on what a microphone hears, 20 ms at a time.
registerProcessor('tap', class extends AudioWorkletProcessor {
  block = new Float32Array(960);
  n = 0;
  process([[heard]]) {
    for (const v of heard ?? []) {
      this.block[this.n++] = v;
      if (this.n < 960) continue;
      this.port.postMessage(this.block, [this.block.buffer]);
      [this.block, this.n] = [new Float32Array(960), 0];
    }
    return true;
  }
});
