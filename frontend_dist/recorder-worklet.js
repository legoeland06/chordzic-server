// recorder-worklet.js — module AudioWorklet de l'enregistrement des pistes
// audio (chordZIC, mode Navig). Vrai fichier servi par l'app (vite public/
// → frontend_dist embarqué par le serveur) : les blob: URLs échouent sur
// audioWorklet.addModule() dans Chrome (AbortError « Unable to load a
// worklet's module » — bug POC 04/09).
class ChordzicRecorder extends AudioWorkletProcessor {
  constructor() {
    super();
    this._count = 0;
  }
  process(inputs) {
    const input = inputs[0];
    if (!input || input.length === 0) return true;
    const ch0 = input[0];
    const ch1 = input[1] || input[0];
    // Copie Float32 : les buffers internes sont réutilisés par le moteur.
    this.port.postMessage(
      { ch0: ch0.slice(), ch1: ch1.slice(), count: this._count },
      [ch0.buffer, ch1.buffer]
    );
    this._count += ch0.length;
    return true;
  }
}
registerProcessor('chordzic-recorder', ChordzicRecorder);
