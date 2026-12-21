import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { filters } from "../browser/effects.ts";

const core = filters(readFileSync(process.env.DITHER_WASM));
const [effects, patterns, screens] = core.names;
const look = (effect, dot_size = 4, tweaks = {}) => ({
  effect,
  dot_size,
  tweaks: { pattern: "own", strength: 100, brightness: 0, contrast: 0, colour: 0, screen: "plain", ...tweaks },
});

function draw(look, width, height, long) {
  const raster = core.plan(look, width, height, long);
  const data = new Uint8ClampedArray(raster.w * raster.h * 4);
  for (let i = 0; i < data.length / 4; i++) {
    data.set([(i % raster.w) * 255 / raster.w, Math.floor(i / raster.w) * 255 / raster.h, i % 251, 255], i * 4);
  }
  return core.render(data);
}

test("the core names what it draws", () => {
  assert.deepEqual(effects.slice(0, 2), ["original", "pocket"]);
  assert.deepEqual(patterns, ["own", "ordered", "diffusion", "atkinson", "lines", "noise"]);
  assert.deepEqual(screens, ["plain", "tv", "lcd"]);
});

test("the original is left alone", () => {
  assert.equal(core.plan(look("original"), 300, 200, 600), null);
  assert.equal(core.plan(look("one this build has never heard of"), 300, 200, 600), null);
});

test("a raster is the machine's own, drawn in whole pixels", () => {
  assert.deepEqual(core.plan(look("cga", 8), 3200, 2000, 1600), { w: 320, h: 200 });
  assert.deepEqual(core.plan(look("c64"), 3200, 2000, 1600), { w: 160, h: 200 });
});

test("every effect covers the size asked for, opaque", () => {
  for (const effect of effects.slice(1)) {
    for (const long of [90, 333]) {
      const { w, h, data } = draw(look(effect), 300, 200, long);
      assert.deepEqual([w, h], [long, Math.round(long * 2 / 3)], effect);
      assert.equal(data.length, w * h * 4);
      assert.ok(data.every((v, i) => i % 4 !== 3 || v === 255), effect);
    }
  }
});

test("every adjustment reaches the core", () => {
  const plain = draw(look("nes"), 300, 200, 600).data;
  for (const tweak of [
    { strength: 0 }, { brightness: -40 }, { contrast: 40 }, { colour: -100 },
    ...patterns.slice(2).map((pattern) => ({ pattern })), ...screens.slice(1).map((screen) => ({ screen })),
  ]) {
    assert.notDeepEqual(draw(look("nes", 4, tweak), 300, 200, 600).data, plain, JSON.stringify(tweak));
  }
});
