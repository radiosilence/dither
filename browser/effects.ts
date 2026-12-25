type Look = {
  effect: string;
  dot_size: number;
  tweaks: {
    pattern: string; strength: number; brightness: number; contrast: number; colour: number; screen: string;
  };
};

const unadjusted = (): Look["tweaks"] =>
  ({ pattern: "own", strength: 100, brightness: 0, contrast: 0, colour: 0, screen: "plain" });

export function filters(bytes: Uint8Array<ArrayBuffer>) {
  const { memory, ...core } = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
  if (!(memory instanceof WebAssembly.Memory)) throw new Error("invalid filter module");
  const call = (name: string, ...args: number[]) => {
    const f = core[name];
    if (typeof f !== "function") throw new Error("invalid filter module");
    return Number(f(...args)) >>> 0;
  };
  const size = (packed: number) => ({ w: packed >>> 16, h: packed & 65535 });
  // The names of the effects, patterns and screens, each at its id.
  const names = [0, 1, 2].map((kind) => {
    const all: string[] = [];
    for (let length; (length = call("name_length", kind, all.length)) > 0;) {
      all.push(new TextDecoder().decode(new Uint8Array(memory.buffer, call("name_at", kind, all.length), length)));
    }
    return all;
  });
  const id = (kind: number, name: string) => Math.max(0, names[kind]?.indexOf(name) ?? 0);
  return {
    names,
    /** The size to scale a picture to before `render`, to cover `long` device pixels; null to leave it as it is. */
    plan({ effect, dot_size, tweaks: t }: Look, width: number, height: number, long: number) {
      const raster = call("plan", id(0, effect), dot_size, id(1, t.pattern), t.strength, t.brightness, t.contrast,
        t.colour, id(2, t.screen), width, height, long);
      return raster ? size(raster) : null;
    },
    /** Draws the raster just planned. */
    render(data: Uint8ClampedArray) {
      // The view is made after the call, since an allocation can move the memory.
      const ptr = call("raster");
      new Uint8Array(memory.buffer, ptr, data.length).set(data);
      const { w, h } = size(call("render"));
      const out = call("output");
      return { w, h, data: new Uint8ClampedArray(memory.buffer, out, w * h * 4).slice() };
    },
  };
}

let core: ReturnType<typeof filters> | undefined;

function lookOf(from: HTMLElement, key = "look"): Look | null {
  try {
    return JSON.parse(from.dataset[key] ?? "null");
  } catch {
    return null;
  }
}

/** The picture's own size, which is not the natural size of one chosen from a srcset: that is scaled to the page. */
const trueSize = (img: HTMLImageElement) => ({
  width: Number(img.getAttribute("width")) || img.naturalWidth,
  height: Number(img.getAttribute("height")) || img.naturalHeight,
});

/**
 * The longer side to draw a picture at to cover `box`, in device pixels. A box of the picture's shape is a pixel or so
 * off it once its edges are on whole pixels, and is `filled`: the drawing covers it both ways and loses the excess,
 * since scaling it to fit would break up its dots.
 */
export function covering(width: number, height: number, box: { width: number; height: number }) {
  const [across, down] = [box.width / width, box.height / height];
  const long = Math.max(width, height);
  const filled = Math.abs(across - down) * Math.min(width, height) < 2;
  return {
    filled,
    long: Math.max(1, filled ? Math.ceil(long * Math.max(across, down) - 1e-6) : Math.round(long * Math.min(across, down))),
  };
}

const shown = new WeakMap<Element, { img: HTMLImageElement; width: number; height: number; near: boolean; late?: number }>();

/**
 * Draws the part of `img` from `x`, `y`, in its true size, as `look` over `long` device pixels of `canvas`, or over
 * `box` where the drawing covers it; throws where it cannot.
 */
function render(img: HTMLImageElement, look: Look, long: number, canvas: HTMLCanvasElement,
  { x, y, width, height } = { x: 0, y: 0, ...trueSize(img) }, box?: { width: number; height: number }) {
  core ??= filters(Uint8Array.from(atob("__DITHER_WASM__"), (c) => c.charCodeAt(0)));
  const to = canvas.getContext("2d");
  if (!to) throw new Error("no canvas to draw on");
  const raster = core.plan(look, width, height, long);
  const small = raster ? document.createElement("canvas") : canvas;
  const ctx = small.getContext("2d", { willReadFrequently: raster !== null });
  if (!ctx) throw new Error("no canvas to draw on");
  small.width = raster?.w ?? long;
  small.height = raster?.h ?? Math.round(long * height / width);
  ctx.imageSmoothingQuality = "high";
  const full = trueSize(img);
  const [kx, ky] = [img.naturalWidth / full.width, img.naturalHeight / full.height];
  ctx.drawImage(img, x * kx, y * ky, width * kx, height * ky, 0, 0, small.width, small.height);
  if (!raster) return;
  const { w, h, data } = core.render(ctx.getImageData(0, 0, raster.w, raster.h).data);
  const cut = box && w >= box.width && h >= box.height ? box : { width: w, height: h };
  canvas.width = cut.width;
  canvas.height = cut.height;
  to.putImageData(new ImageData(data, w, h), (cut.width - w) >> 1, (cut.height - h) >> 1);
}

/** Draws `canvas` over exactly the device pixels it covers, so that no dot is resampled. */
function paint(canvas: HTMLCanvasElement) {
  const state = shown.get(canvas);
  if (!state?.near || !state.width || !state.height) return;
  const { img } = state;
  const look = lookOf(img);
  if (!look) return;
  const size = trueSize(img);
  const { long, filled } = covering(size.width, size.height, state);
  canvas.style.objectFit = filled ? "fill" : "";
  try {
    render(img, look, long, canvas, { x: 0, y: 0, ...size }, filled ? state : undefined);
  } catch {
    remove(canvas); // A browser that cannot draw it can still show the picture.
    img.hidden = false;
  }
}

function remove(canvas: HTMLCanvasElement) {
  sizes?.unobserve(canvas);
  nearby?.unobserve(canvas);
  clearTimeout(shown.get(canvas)?.late);
  shown.delete(canvas);
  canvas.remove();
}

const sizes = typeof ResizeObserver === "undefined" ? null : new ResizeObserver((entries) => {
  for (const { target, contentRect, devicePixelContentBoxSize } of entries) {
    const state = shown.get(target);
    if (!state || !(target instanceof HTMLCanvasElement)) continue;
    const exact = devicePixelContentBoxSize?.[0];
    const width = exact?.inlineSize ?? Math.round(contentRect.width * devicePixelRatio);
    const height = exact?.blockSize ?? Math.round(contentRect.height * devicePixelRatio);
    if (width === state.width && height === state.height) continue;
    const first = !state.width;
    Object.assign(state, { width, height });
    clearTimeout(state.late);
    // While a window is dragged the last drawing is stretched, and drawn again once it rests.
    if (first) paint(target);
    else state.late = setTimeout(paint, 120, target);
  }
});

// An album's canvases are as large as its pictures and are never evicted, so only those near the window are held.
const nearby = typeof IntersectionObserver === "undefined" ? null : new IntersectionObserver((entries) => {
  for (const { target, isIntersecting } of entries) {
    const state = shown.get(target);
    if (!state || !(target instanceof HTMLCanvasElement) || state.near === isIntersecting) continue;
    state.near = isIntersecting;
    if (isIntersecting) paint(target);
    else target.width = target.height = 1;
  }
}, { rootMargin: "100% 0px" });

function draw(img: HTMLImageElement) {
  const effect = lookOf(img)?.effect ?? "original";
  const next = img.nextElementSibling;
  let canvas = next instanceof HTMLCanvasElement && next.classList.contains("fx") ? next : null;
  if (effect === "original" || !img.complete || !img.naturalWidth || !sizes || !nearby) {
    if (canvas) remove(canvas);
    img.hidden = false;
    return;
  }
  if (canvas && shown.get(canvas)?.img !== img) {
    remove(canvas);
    canvas = null;
  }
  const making = !canvas;
  canvas ??= document.createElement("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", img.alt || effect);
  const { width, height } = trueSize(img);
  canvas.style.aspectRatio = `${width} / ${height}`;
  img.hidden = true;
  if (!making) return paint(canvas);
  canvas.className = img.classList.contains("tall") ? "fx tall" : "fx";
  canvas.width = canvas.height = 1;
  img.after(canvas);
  shown.set(canvas, { img, width: 0, height: 0, near: false });
  nearby.observe(canvas);
  try {
    sizes.observe(canvas, { box: "device-pixel-content-box" });
  } catch {
    sizes.observe(canvas); // Safari has no such box.
  }
}

type Control = HTMLInputElement | HTMLSelectElement;
const controls = (panel: Element) =>
  panel.querySelectorAll<Control>(".tweaks input, .tweaks select");

const PRINTED = ["paper", "comic", "riso"];

/** Whether an effect has the thing a control adjusts. */
function applies(name: string, effect: string) {
  if (effect === "original") return false;
  if (name === "screen") return !PRINTED.includes(effect);
  return effect === "riso" || !PRINTED.includes(effect) || (name !== "pattern" && name !== "strength");
}

/** Sets the panel's controls to `look`. */
function reflect(panel: HTMLElement, look: Look) {
  for (const b of panel.querySelectorAll<HTMLButtonElement>("[data-preset]")) {
    b.setAttribute("aria-pressed", String(b.dataset["preset"] === look.effect));
  }
  const values: Record<string, string | number> = { dot_size: look.dot_size, ...look.tweaks };
  for (const c of controls(panel)) {
    const value = String(values[c.name]);
    if (c.value !== value) {
      c.value = value;
      // What the kit's slider draws itself with.
      if (c instanceof HTMLInputElement) {
        c.style.setProperty("--fill", `${(c.valueAsNumber - +c.min) / (+c.max - +c.min) * 100}%`);
      }
    }
    c.disabled = !applies(c.name, look.effect);
  }
  const saved = lookOf(panel, "saved");
  const same = JSON.stringify(saved) === JSON.stringify(look);
  const save = panel.querySelector<HTMLButtonElement>("[data-save-effect]");
  if (save) save.disabled = same || (look.effect === "original" && saved?.effect === "original");
  const reset = panel.querySelector<HTMLButtonElement>("[data-reset-tweaks]");
  if (reset) reset.disabled = look.effect === "original" || JSON.stringify(look.tweaks) === JSON.stringify(unadjusted());
}

let previewed = 0;

/** Draws the picture's middle in each effect over its button, a few milliseconds at a time, once they are in sight. */
function preview(panel: HTMLElement, img: HTMLImageElement) {
  if (panel.closest("details")?.open === false) return;
  const waiting = [...panel.querySelectorAll<HTMLCanvasElement>("canvas[data-shows]")];
  const run = ++previewed;
  const full = trueSize(img);
  const wide = full.width * 2 > full.height * 3;
  const width = wide ? full.height * 1.5 : full.width;
  const height = width / 1.5;
  // A portrait's subject is above its middle.
  const part = { x: (full.width - width) / 2, y: (full.height - height) / (wide ? 2 : 3), width, height };
  const next = () => {
    const canvas = waiting.shift();
    if (run !== previewed || !canvas?.isConnected) return;
    const long = Math.max(1, Math.round(canvas.clientWidth * devicePixelRatio));
    try {
      // Coarse, so that a picture this small shows how it is made.
      render(img, { effect: canvas.dataset["shows"] ?? "", dot_size: 12, tweaks: unadjusted() }, long, canvas, part);
    } catch {
      return; // The buttons still say which is which.
    }
    setTimeout(next);
  };
  next();
}

function init() {
  document.addEventListener("load", (event) => {
    const img = event.target;
    if (!(img instanceof HTMLImageElement) || !img.hasAttribute("data-look")) return;
    draw(img);
    const panel = document.querySelector<HTMLElement>("[data-effects]");
    if (panel) preview(panel, img);
  }, true);
  document.querySelectorAll<HTMLImageElement>("img[data-look]").forEach(draw);
  const viewer = document.body;
  if (!viewer.classList.contains("app")) return;
  const parts = () => {
    const panel = viewer.querySelector<HTMLElement>("[data-effects]");
    const img = viewer.querySelector<HTMLImageElement>("img[data-look]");
    return panel && img ? { panel, img } : null;
  };
  const say = (panel: HTMLElement, words = "") => {
    const status = panel.querySelector("[role=status]");
    if (status) status.textContent = words;
  };
  // Datastar can reuse the stage image while replacing the controls.
  function syncViewer() {
    const found = parts();
    if (!found) return;
    const { panel, img } = found;
    const key = panel.dataset["effects"];
    if (key === panel.dataset["ready"]) return;
    panel.dataset["ready"] = key ?? "";
    const saved = lookOf(panel, "saved");
    if (!saved) return;
    img.dataset["look"] = JSON.stringify(saved);
    reflect(panel, saved);
    draw(img);
    if (img.complete && img.naturalWidth) preview(panel, img);
  }
  syncViewer();
  viewer.addEventListener("toggle", (event) => {
    const found = parts();
    if (!found || !(event.target instanceof Element) || !event.target.contains(found.panel)) return;
    if (found.img.complete && found.img.naturalWidth) preview(found.panel, found.img);
  }, true);
  new MutationObserver(syncViewer).observe(viewer, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-effects"] });
  let frame = 0;
  function change(panel: HTMLElement, img: HTMLImageElement, look: Look) {
    img.dataset["look"] = JSON.stringify(look);
    say(panel);
    reflect(panel, look);
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => { if (img.isConnected) draw(img); });
  }
  viewer.addEventListener("input", (event) => {
    const control = event.target;
    if (!(control instanceof HTMLInputElement || control instanceof HTMLSelectElement)) return;
    const found = control.closest(".tweaks") && parts();
    const look = found && lookOf(found.img);
    if (!look) return;
    const value = control instanceof HTMLSelectElement ? control.value : Number(control.value);
    if (control.name === "dot_size") look.dot_size = Number(value);
    else Object.assign(look.tweaks, { [control.name]: value });
    change(found.panel, found.img, look);
  });
  viewer.addEventListener("click", async (event) => {
    const hit = event.target instanceof Element ? event.target : null;
    // A preview is part of the button beneath it.
    const button = hit?.closest("button") ?? hit?.closest(".preset")?.querySelector("button");
    const found = button?.closest("[data-effects]") && parts();
    const look = found && lookOf(found.img);
    if (!button || button.disabled || !look) return;
    const { panel, img } = found;
    const preset = button.dataset["preset"];
    if (preset) return change(panel, img, { ...look, effect: preset });
    if (button.hasAttribute("data-reset-tweaks")) return change(panel, img, { ...look, tweaks: unadjusted() });
    const url = panel.dataset["effects"];
    if (!url || !button.hasAttribute("data-save-effect")) return;
    for (const c of panel.querySelectorAll<HTMLButtonElement | Control>("button, input, select")) c.disabled = true;
    const response = await fetch(url, {
      method: "POST", headers: { "content-type": "application/json", "x-dither": "1" }, body: JSON.stringify(look),
    }).catch(() => null);
    if (panel.dataset["effects"] !== url) return;
    if (response?.ok) panel.dataset["saved"] = JSON.stringify(look);
    say(panel, panel.dataset[response?.ok ? "done" : "error"]);
    for (const b of panel.querySelectorAll("button")) b.disabled = false;
    reflect(panel, look);
  });
}

if (typeof document !== "undefined") init();

if (typeof document !== "undefined") {
  const heart = document.querySelector<HTMLButtonElement>("button[data-heart]");
  const url = heart?.dataset["heart"];
  if (heart && url) {
    const key = "dither.heart." + url;
    const sent = () => {
      heart.disabled = true;
      heart.textContent = heart.dataset["sent"] ?? "♥";
    };
    try {
      if (localStorage.getItem(key)) sent();
    } catch {}
    heart.addEventListener("click", async () => {
      heart.disabled = true;
      const result: unknown = await fetch(url, {
        method: "POST", credentials: "omit", headers: { "x-dither": "1" },
      }).then((res) => res.ok ? res.json() : null).catch(() => null);
      if (typeof result !== "number") {
        heart.disabled = false;
        heart.textContent = heart.dataset["error"] ?? "♥";
        return;
      }
      sent();
      if (heart.nextElementSibling) heart.nextElementSibling.textContent = "♥ " + result;
      try { localStorage.setItem(key, "1"); } catch {}
    });
  }
}
