// AudioWorklet: pulls decoded frames out of the shared ring. It never allocates or waits.
import { RingReader, type RingInit } from './ring';

declare const AudioWorkletProcessor: { new (): { port: MessagePort }; prototype: object };
declare function registerProcessor(name: string, ctor: unknown): void;

class SideAudioProcessor extends AudioWorkletProcessor {
  private reader: RingReader;
  constructor(options: { processorOptions: { ring: RingInit } }) {
    super();
    this.reader = new RingReader(options.processorOptions.ring);
  }
  process(_inputs: Float32Array[][], outputs: Float32Array[][]): boolean {
    this.reader.read(outputs[0], outputs[0][0].length);
    return true;
  }
}
registerProcessor('side-audio', SideAudioProcessor);
