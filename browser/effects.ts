function presetId(name: string) {
  switch (name) {
    case "pocket": return 1;
    case "paper": return 2;
    case "cga": return 3;
    case "st": return 4;
    default: return 0;
  }
}

export function filters(bytes: Uint8Array<ArrayBuffer>) {
  const { memory, bounds, prepare, render } = new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
  if (!(memory instanceof WebAssembly.Memory) || typeof bounds !== "function" ||
      typeof prepare !== "function" || typeof render !== "function") throw new Error("invalid filter module");
  return {
    size(name: string, dotSize = 4) {
      const packed = Number(bounds(presetId(name), dotSize));
      return { w: packed >>> 16, h: packed & 65535 };
    },
    dither(data: Uint8ClampedArray, width: number, name: string, dotSize = 4) {
      const id = presetId(name);
      const height = data.length / (width * 4);
      if (!Number.isInteger(height) || !Number.isInteger(width)) throw new RangeError("invalid frame");
      const ptr = Number(prepare(id, width, height, dotSize));
      if (!ptr) throw new RangeError("frame outside preset bounds");
      new Uint8Array(memory.buffer, ptr, data.length).set(data);
      render(id, width);
      // A Rust allocation may grow memory and detach the previous buffer.
      data.set(new Uint8Array(memory.buffer, ptr, data.length));
    },
  };
}

let core: ReturnType<typeof filters> | undefined;

// Nearest-neighbour reduction can drop whole rows of a repeating dot pattern.
const sampling = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(entries => {
  for (const { target, contentRect } of entries) {
    if (!(target instanceof HTMLCanvasElement)) continue;
    const reduce = contentRect.width * devicePixelRatio < target.width ||
      contentRect.height * devicePixelRatio < target.height;
    target.style.imageRendering = reduce ? "auto" : "pixelated";
  }
});

function draw(img: HTMLImageElement) {
  const preset = img.dataset["effect"];
  const previous = img.nextElementSibling;
  if (previous instanceof HTMLCanvasElement && previous.classList.contains("fx")) {
    sampling?.unobserve(previous);
    previous.remove();
  }
  img.hidden = false;
  if (!preset || preset === "original" || !img.complete || !img.naturalWidth) return;
  const canvas = document.createElement("canvas");
  canvas.className = img.classList.contains("tall") ? "fx tall" : "fx";
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", img.alt || preset);
  try {
    core ??= filters(Uint8Array.from(atob("__DITHER_WASM__"), c => c.charCodeAt(0)));
  } catch {
    return;
  }
  const dotSize = Number(img.dataset["dotSize"] ?? 4);
  const { w: maxWidth, h: maxHeight } = core.size(preset, dotSize);
  if (!maxWidth || !maxHeight) return;
  const scale = Math.min(1, maxWidth / img.naturalWidth, maxHeight / img.naturalHeight);
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  try {
    ctx.imageSmoothingQuality = "high";
    ctx.drawImage(img, 0, 0, canvas.width, canvas.height);
    const pixels = ctx.getImageData(0, 0, canvas.width, canvas.height);
    core.dither(pixels.data, canvas.width, preset, dotSize);
    ctx.putImageData(pixels, 0, 0);
  } catch {
    return; // A browser that cannot read the canvas can still show the picture.
  }
  img.after(canvas);
  sampling?.observe(canvas);
  img.hidden = true;
}

function buttons(panel: HTMLElement, effect: string) {
  for (const b of panel.querySelectorAll<HTMLButtonElement>("[data-preset]")) {
    b.setAttribute("aria-pressed", String(b.dataset["preset"] === effect));
  }
  const save = panel.querySelector<HTMLButtonElement>("[data-save-effect]");
  const slider = panel.querySelector<HTMLInputElement>("input[name=dot_size]");
  if (slider) slider.disabled = effect === "original";
  const unchanged = effect === "original" || slider?.value === panel.dataset["savedSize"];
  if (save) save.disabled = effect === panel.dataset["saved"] && unchanged;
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
    const slider = panel.querySelector<HTMLInputElement>("input[name=dot_size]");
    img.dataset["dotSize"] = panel.dataset["savedSize"] ?? "4";
    if (slider) slider.value = img.dataset["dotSize"];
    buttons(panel, saved);
    draw(img);
  }
  syncViewer();
  new MutationObserver(syncViewer).observe(viewer, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-effects"] });
  let frame = 0;
  viewer.addEventListener("input", (event) => {
    const slider = event.target;
    if (!(slider instanceof HTMLInputElement) || slider.name !== "dot_size") return;
    const panel = slider.closest<HTMLElement>("[data-effects]");
    const img = viewer.querySelector<HTMLImageElement>("img[data-effect]");
    if (!panel || !img || slider.disabled) return;
    img.dataset["dotSize"] = slider.value;
    const status = panel.querySelector("[role=status]");
    if (status) status.textContent = "";
    buttons(panel, img.dataset["effect"] ?? "original");
    cancelAnimationFrame(frame);
    frame = requestAnimationFrame(() => { if (img.isConnected) draw(img); });
  });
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
    const slider = panel.querySelector<HTMLInputElement>("input[name=dot_size]");
    const size = slider?.value ?? "4";
    if (slider) slider.disabled = true;
    const response = await fetch(url, {
      method: "POST", headers: { "content-type": "application/json", "x-dither": "1" },
      body: JSON.stringify({ effect, dot_size: Number(size) }),
    }).catch(() => null);
    if (panel.dataset["effects"] !== url) return;
    if (response?.ok) {
      panel.dataset["saved"] = effect;
      panel.dataset["savedSize"] = size;
    }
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
