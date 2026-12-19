import assert from "node:assert/strict";
import test from "node:test";
import { readFileSync } from "node:fs";
import { filters } from "../browser/effects.ts";

const { dither, size } = filters(readFileSync(process.env.DITHER_WASM));
test("the shared core limits the raster dimensions", () => {
  assert.deepEqual(size("pocket"), {w:256,h:224});
  assert.deepEqual(size("cga", 2), {w:1280,h:800});
  assert.deepEqual(size("cga", 16), {w:160,h:100});
  assert.deepEqual(size("pocket", 8), {w:128,h:112});
  assert.deepEqual(size("cga", 8), {w:320,h:200});
  assert.deepEqual(size("st", 8), {w:320,h:200});
  assert.deepEqual(size("paper", 8), {w:512,h:512});
  assert.throws(() => dither(new Uint8ClampedArray(129*4), 129, "pocket", 8), RangeError);
});

function gradient(preset) {
  const pixels = new Uint8ClampedArray(512 * 4);
  for (let i = 0; i < 512; i++) {
    pixels.set([i >> 6, (i >> 3) & 7, i & 7].map(v => Math.round(v * 255 / 7)), i * 4);
    pixels[i * 4 + 3] = i % 255;
  }
  const before = pixels.slice();
  dither(pixels, 32, preset);
  const colours = new Set();
  for (let i = 0; i < pixels.length; i += 4) {
    assert.equal(pixels[i + 3], before[i + 3]);
    if (pixels[i + 3]) colours.add((pixels[i] << 16) | (pixels[i + 1] << 8) | pixels[i + 2]);
  }
  return colours;
}

test("CGA uses bright palette 1 on black", () => {
  assert.deepEqual(gradient("cga"), new Set([0, 0x55ffff, 0xff55ff, 0xffffff]));
});

test("ST low resolution uses 16 three-bit RGB entries", () => {
  const levels = Array.from({ length: 8 }, (_, i) => Math.round(i * 255 / 7));
  const colours = gradient("st");
  assert.equal(colours.size, 16);
  for (const colour of colours) {
    for (const shift of [16, 8, 0]) assert.ok(levels.includes((colour >> shift) & 255));
  }
});

test("ordered screens preserve the shade limits", () => {
  assert.equal(gradient("pocket").size, 4);
  assert.equal(gradient("paper").size, 2);
});

test("web and native use the same RGBA reference", async () => {
  const { default: fixture } = await import("./palettes.json", { with: { type: "json" } });
  for (const [name, reference] of Object.entries(fixture.output)) {
    const pixels = new Uint8ClampedArray(fixture.input);
    dither(pixels, fixture.width, name);
    assert.deepEqual(Array.from(pixels), reference, name);
  }
});
