// Run with node --expose-gc --test crates/scene/tests/web_audio.cjs.
const { readFileSync } = require("node:fs");
const { join } = require("node:path");
const { runInNewContext } = require("node:vm");
const { setImmediate } = require("node:timers/promises");
const assert = require("node:assert/strict");
const test = require("node:test");
const shim = readFileSync(join(__dirname, "../src/page/shim.js"), "utf8");

function page() {
  class HTMLMediaElement {
    get volume() { return this.actual ?? 1; }
    set volume(value) { this.actual = value; }
    play() {}
  }
  class AudioNode {
    connect(...args) { this.connected = args; return args[0]; }
    disconnect(...args) { this.disconnected = args; }
  }
  class AudioDestinationNode extends AudioNode {
    context = { createGain: () => Object.assign(new AudioNode(), { gain: { value: 1 } }) };
  }
  const window = { addEventListener() {}, HTMLMediaElement, AudioNode, AudioDestinationNode };
  runInNewContext(shim, { window, ...window, document: { addEventListener() {} } });
  return { page: window.__livewall, HTMLMediaElement, AudioNode, AudioDestinationNode };
}

test("all disconnect overloads preserve the original graph and ports", () => {
  const { page: live, AudioNode, AudioDestinationNode } = page();
  const source = new AudioNode(), dest = new AudioDestinationNode();
  assert.equal(source.connect(dest, 1, 0), dest);
  const gain = source.connected[0];
  assert.notEqual(gain, dest);
  assert.deepEqual(gain.connected, [dest]);
  live.volume(0.25);
  assert.equal(gain.gain.value, 0.25);
  for (const ports of [[], [1], [1, 0]]) {
    source.disconnect(dest, ...ports);
    assert.deepEqual(source.disconnected, [gain, ...ports]);
  }
  for (const args of [[], [0], [new AudioNode()]]) {
    source.disconnect(...args);
    assert.deepEqual(source.disconnected, args);
  }
});

test("loudness follows live elements without retaining discarded sound or contexts", async () => {
  const { page: live, HTMLMediaElement, AudioNode, AudioDestinationNode } = page();
  const kept = new HTMLMediaElement();
  kept.volume = 0.8;
  kept.play();
  live.volume(0.5);
  assert.equal(kept.actual, 0.4);
  const refs = (() => {
    const media = new HTMLMediaElement(), source = new AudioNode();
    media.play();
    source.connect(new AudioDestinationNode());
    return [new WeakRef(media), new WeakRef(source.connected[0])];
  })();
  if (typeof global.gc !== "function") return;
  for (let i = 0; i < 10; i++) {
    await setImmediate();
    global.gc();
    if (refs.every(ref => ref.deref() === undefined)) break;
  }
  assert.ok(refs.every(ref => ref.deref() === undefined));
  live.volume(1);
  assert.equal(kept.actual, 0.8);
});
