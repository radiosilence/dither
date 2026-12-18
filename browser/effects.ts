// Each position in the camera's 4×4 matrix has three programmable cutoffs.
// Use an evenly spaced Bayer ramp, with a green LCD tint for display.
const bayer = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
const pocket = [0x12251b, 0x396346, 0x90ae54, 0xdce98a];
const clustered = [12, 5, 6, 13, 4, 0, 1, 7, 11, 3, 2, 8, 15, 10, 9, 14];
const paper = [0x181714, 0xfff9ec];
const cga = [0, 0x55ffff, 0xff55ff, 0xffffff];

type RGB = [number, number, number];

// Median cut on the ST's 512 possible colours, weighted by pixel frequency.
function stPalette(data: Uint8ClampedArray) {
  const colours = new Map<number, { rgb: RGB; count: number }>();
  const level = (i: number) => Math.round((data[i] ?? 0) * 7 / 255);
  for (let i = 0; i < data.length; i += 4) {
    if (!data[i + 3]) continue;
    const rgb: RGB = [level(i), level(i + 1), level(i + 2)];
    const key = (rgb[0] << 6) | (rgb[1] << 3) | rgb[2];
    const hit = colours.get(key);
    if (hit) hit.count++;
    else colours.set(key, { rgb, count: 1 });
  }
  if (!colours.size) return [];
  const boxes = [[...colours.values()]];
  while (boxes.length < 16) {
    let widest = 0, axis = 0;
    let chosen;
    for (const box of boxes) {
      for (const channel of [0, 1, 2]) {
        const values = box.map(c => c.rgb[channel] ?? 0);
        const range = Math.max(...values) - Math.min(...values);
        if (range > widest) {
          widest = range;
          axis = channel;
          chosen = box;
        }
      }
    }
    if (!chosen) break;
    chosen.sort((a, b) => (a.rgb[axis] ?? 0) - (b.rgb[axis] ?? 0));
    let half = chosen.reduce((n, c) => n + c.count, 0) / 2;
    let split = 0;
    while (half > 0 && split < chosen.length - 1) half -= chosen[split++]?.count ?? 0;
    boxes.push(chosen.splice(split));
  }
  return boxes.map(box => {
    const count = box.reduce((n, c) => n + c.count, 0);
    const mean = (k: number) => box.reduce((n, c) => n + (c.rgb[k] ?? 0) * c.count, 0) / count;
    const channel = (k: number) => Math.round(Math.round(mean(k)) * 255 / 7);
    return (channel(0) << 16) | (channel(1) << 8) | channel(2);
  });
}

export function dither(data: Uint8ClampedArray, width: number, preset: string) {
  const palette = preset === "st" ? stPalette(data) : cga;
  const colour = preset === "cga" || preset === "st";
  const errors = colour ? new Float32Array(data.length) : null;
  const stride = width * 4;
  for (let i = 0; i < data.length; i += 4) {
    if (!data[i + 3]) continue;
    const x = (i / 4) % width;
    const r = data[i] ?? 0, g = data[i + 1] ?? 0, b = data[i + 2] ?? 0;
    let rgb = 0;
    if (errors) {
      const red = r + (errors[i] ?? 0), green = g + (errors[i + 1] ?? 0), blue = b + (errors[i + 2] ?? 0);
      let best = Infinity;
      for (const entry of palette) {
        const distance = (red - (entry >> 16)) ** 2 + (green - ((entry >> 8) & 255)) ** 2 + (blue - (entry & 255)) ** 2;
        if (distance < best) {
          best = distance;
          rgb = entry;
        }
      }
      // Floyd–Steinberg, left to right. Transparent pixels absorb errors.
      for (let k = 0; k < 3; k++) {
        const p = i + k;
        const error = ((data[p] ?? 0) + (errors[p] ?? 0) - ((rgb >> (16 - 8 * k)) & 255)) / 16;
        if (x + 1 < width) errors[p + 4] = (errors[p + 4] ?? 0) + 7 * error;
        if (i + stride >= data.length) continue;
        if (x) errors[p + stride - 4] = (errors[p + stride - 4] ?? 0) + 3 * error;
        errors[p + stride] = (errors[p + stride] ?? 0) + 5 * error;
        if (x + 1 < width) errors[p + stride + 4] = (errors[p + stride + 4] ?? 0) + error;
      }
    } else {
      const light = (54 * r + 183 * g + 19 * b) / (256 * 255);
      const matrix = preset === "paper" ? clustered : bayer;
      const threshold = ((matrix[(Math.floor(i / stride) % 4) * 4 + x % 4] ?? 0) + 0.5) / 16;
      const ramp = preset === "pocket" ? pocket : paper;
      rgb = ramp[Math.floor(light * (ramp.length - 1) + threshold)] ?? 0;
    }
    data[i] = rgb >> 16;
    data[i + 1] = (rgb >> 8) & 255;
    data[i + 2] = rgb & 255;
  }
}

function draw(img: HTMLImageElement) {
  const preset = img.dataset["effect"];
  const previous = img.nextElementSibling;
  if (previous instanceof HTMLCanvasElement && previous.classList.contains("fx")) previous.remove();
  img.hidden = false;
  if (!preset || preset === "original" || !img.complete || !img.naturalWidth) return;
  const canvas = document.createElement("canvas");
  canvas.className = img.classList.contains("tall") ? "fx tall" : "fx";
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", img.alt || preset);
  const [maxWidth, maxHeight]: [number, number] = preset === "paper" ? [512, 512] : preset === "pocket" ? [128, 112] : [320, 200];
  const scale = Math.min(1, maxWidth / img.naturalWidth, maxHeight / img.naturalHeight);
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  try {
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
    const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height);
    dither(pixels.data, canvas.width, preset);
    ctx.putImageData(pixels, 0, 0);
  } catch {
    return; // A browser that cannot read the canvas can still show the picture.
  }
  img.after(canvas);
  img.hidden = true;
}

function buttons(panel: HTMLElement, effect: string) {
  for (const b of panel.querySelectorAll<HTMLButtonElement>("[data-preset]")) {
    b.setAttribute("aria-pressed", String(b.dataset["preset"] === effect));
  }
  const save = panel.querySelector<HTMLButtonElement>("[data-save-effect]");
  if (save) save.disabled = effect === panel.dataset["saved"];
}

function init() {
  document.addEventListener("load", (event) => {
    const img = event.target;
    if (img instanceof HTMLImageElement && img.hasAttribute("data-effect")) draw(img);
  }, true);
  document.querySelectorAll<HTMLImageElement>("img[data-effect]").forEach(draw);
  const viewer = document.body;
  if (!viewer.classList.contains("app")) return;
  // Datastar can reuse the stage image while replacing the controls.
  function syncViewer() {
    const panel = viewer.querySelector<HTMLElement>("[data-effects]");
    const img = viewer.querySelector<HTMLImageElement>("img[data-effect]");
    if (!panel || !img) return;
    const key = panel.dataset["effects"];
    if (key === panel.dataset["ready"]) return;
    panel.dataset["ready"] = key ?? "";
    const saved = panel.dataset["saved"] ?? "original";
    img.dataset["effect"] = saved;
    buttons(panel, saved);
    draw(img);
  }
  syncViewer();
  new MutationObserver(syncViewer).observe(viewer, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-effects"] });
  viewer.addEventListener("click", async (event) => {
    const button = event.target instanceof Element ? event.target.closest("button") : null;
    const panel = button?.closest<HTMLElement>("[data-effects]");
    const url = panel?.dataset["effects"];
    const img = viewer.querySelector<HTMLImageElement>("img[data-effect]");
    if (!button || !panel || !url || !img) return;
    const preset = button.dataset["preset"];
    const status = panel.querySelector("[role=status]");
    if (preset) {
      img.dataset["effect"] = preset;
      draw(img);
      buttons(panel, preset);
      if (status) status.textContent = "";
      return;
    }
    if (!button.hasAttribute("data-save-effect")) return;
    const effect = img.dataset["effect"] ?? "original";
    for (const b of panel.querySelectorAll("button")) b.disabled = true;
    const response = await fetch(url, {
      method: "POST", headers: { "content-type": "application/json", "x-dither": "1" },
      body: JSON.stringify({ effect }),
    }).catch(() => null);
    if (panel.dataset["effects"] !== url) return;
    if (response?.ok) panel.dataset["saved"] = effect;
    if (status) status.textContent = panel.dataset[response?.ok ? "done" : "error"] ?? "";
    for (const b of panel.querySelectorAll("button")) b.disabled = false;
    buttons(panel, effect);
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
