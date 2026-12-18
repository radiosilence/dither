// Bayer thresholds keep the pattern anchored to the picture when the page resizes.
const bayer = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];
const pocket = [0x12251b, 0x396346, 0x90ae54, 0xdce98a];
const paper = [0x181714, 0xfff9ec];
const cga = [0x101020, 0x55ffff, 0xff55ff, 0xffffff];

export function dither(data: Uint8ClampedArray, width: number, preset: string) {
  const ramp = preset === "pocket" ? pocket : paper;
  for (let i = 0; i < data.length; i += 4) {
    const n = i / 4;
    const threshold = ((bayer[((Math.floor(n / width) & 3) << 2) + ((n % width) & 3)] ?? 0) + 0.5) / 16;
    const r = data[i] ?? 0, g = data[i + 1] ?? 0, b = data[i + 2] ?? 0;
    if (preset === "st") {
      // Three bits per primary, as on the original Atari ST.
      for (let k = i; k < i + 3; k++) data[k] = Math.floor((data[k] ?? 0) * 7 / 255 + threshold) * 255 / 7;
      continue;
    }
    let rgb = 0;
    if (preset === "cga") {
      let best = Infinity;
      const bias = (threshold - 0.5) * 154;
      for (const colour of cga) {
        const distance = (r + bias - (colour >> 16)) ** 2 + (g + bias - ((colour >> 8) & 255)) ** 2 + (b + bias - (colour & 255)) ** 2;
        if (distance < best) {
          best = distance;
          rgb = colour;
        }
      }
    } else {
      const light = (54 * r + 183 * g + 19 * b) / (256 * 255);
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
  const scale = Math.min(1, (preset === "paper" ? 960 : 480) / Math.max(img.naturalWidth, img.naturalHeight));
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale));
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale));
  const ctx = canvas.getContext("2d");
  if (!ctx) return;
  try {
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
