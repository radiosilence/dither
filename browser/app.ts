// The browser's half of dither: the upload queue, selection, drag to
// reorder, and the viewer's keys and swipes. Everything the server can draw,
// it draws and Datastar patches in, the page's questions, its dialogs' bodies
// and its copy fields included; this holds only what lives in the browser:
// files on their way, what is selected, a drag in progress.
//
// Pages load in place, so nothing here holds on to an element of a page: it
// listens on the document, observes `main`, which every page keeps, and
// reads the addresses it posts to from the page as it acts.
//
// Uploads go in chunks (POST a batch, PUT each chunk with Content-Range, POST
// finish), three files at a time. A chunk that fails on the network is sent
// again from wherever the server says it got to, so a phone dropping signal
// halfway through a 90 MB raw loses seconds, not the file. Progress is
// drawn from bytes acknowledged plus bytes in flight, eased toward at the
// display's frame rate so the bars glide rather than jump between events.
//
// No words live here: the layout renders this script's copy through the
// catalogue into <template id="copy">, keyed by name, so every sentence on
// screen is one a translator can reach.

const $ = <T extends Element = HTMLElement>(sel: string, root: ParentNode = document) =>
  root.querySelector<T>(sel);
const $$ = <T extends Element = HTMLElement>(sel: string, root: ParentNode = document) => [
  ...root.querySelectorAll<T>(sel),
];
const body = document.body;
const lang = document.documentElement.lang || "en-GB";

const MAX = Number(body.dataset["maxUpload"]) || 64_000_000;
/** The limit for a video, when the server takes them. */
const MAX_VIDEO = Number(body.dataset["maxVideo"]) || 0;
const CHUNK = Number(body.dataset["chunk"]) || 4 * 1024 * 1024;
const PARALLEL = 3;
const RETRIES = 6;
/** What a browser can draw of what it is given, for a picture beside its name in the tray. */
const DRAWS = new Set(["image/jpeg", "image/png", "image/gif", "image/webp", "image/avif"]);
/** The video types the server takes (`api::VIDEO_TYPES`). */
const VIDEO_TYPES = new Set([
  "video/mp4",
  "video/quicktime",
  "video/x-m4v",
  "video/3gpp",
  "video/3gpp2",
  "video/webm",
  "video/x-matroska",
]);
/** Whether a file is a video the server takes, by what the browser says or, when it says nothing, by its name: as the server judges at the start, and its bytes decide at the end. */
const isVideo = (file: File) =>
  VIDEO_TYPES.has(file.type) || (!file.type && /\.(mp4|mov|m4v|3gp|webm|mkv)$/i.test(file.name));
/** Whether a file is a video that the server refuses, which it would refuse the files it came with for. */
const refusedVideo = (file: File) =>
  isVideo(file) ? MAX_VIDEO === 0 : file.type.startsWith("video/");

// ── Copy ─────────────────────────────────────────────────────────────────

const plural = new Intl.PluralRules(lang);

// A line with a count comes once for each plural form the language has,
// rendered at a count in that form (`data-n`), so it is filed under the
// category its count falls in here.
const copy = new Map<string, string>();
const counted = new Map<string, Map<Intl.LDMLPluralRule, string>>();
for (const el of $<HTMLTemplateElement>("#copy")?.content.querySelectorAll<HTMLElement>("[data-k]") ?? []) {
  const key = el.dataset["k"] ?? "";
  const n = el.dataset["n"];
  if (n === undefined) {
    copy.set(key, el.textContent ?? "");
  } else {
    const forms = counted.get(key) ?? new Map<Intl.LDMLPluralRule, string>();
    forms.set(plural.select(Number(n)), el.textContent ?? "");
    counted.set(key, forms);
  }
}

const fill = (text: string, values: Record<string, string | number>) =>
  text.replace(/%\{(\w+)\}/g, (whole, name: string) => (Object.hasOwn(values, name) ? String(values[name]) : whole));

/** A line of copy with its `%{name}` placeholders filled. A missing key reads as itself, which is obvious on screen. */
function say(key: string, values: Record<string, string | number> = {}) {
  return fill(copy.get(key) ?? key, values);
}

/** A counted line in the form `n` takes, with `%{n}` filled. */
function sayN(key: string, n: number, values: Record<string, string | number> = {}) {
  const forms = counted.get(key);
  return fill(forms?.get(plural.select(n)) ?? forms?.get("other") ?? key, { ...values, n });
}

/**
 * Bytes as the server words them (`web::human`, the kit's `Units::Decimal`), so a size reads the same wherever it
 * is shown: a unit is taken once the size rounds to one of it, to one decimal place.
 */
function human(bytes: number) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  const u = [1, 2, 3, 4].filter((u) => bytes >= 1000 ** u - 1000 ** (u - 1) / 20).length;
  return u ? `${(Math.round((bytes / 1000 ** u) * 10) / 10).toFixed(1)} ${units[u]}` : `${Math.floor(bytes)} B`;
}

const sleep = (ms: number) => new Promise<void>((r) => setTimeout(r, ms));

/** A request the server can tell came from here: a cross-site form cannot set the header. */
function api(method: string, url: string, data?: unknown) {
  const headers: Record<string, string> = { "x-dither": "1", accept: "application/json" };
  const init: RequestInit = { method, headers, credentials: "same-origin" };
  if (data !== undefined) {
    headers["content-type"] = "application/json";
    init.body = JSON.stringify(data);
  }
  return fetch(url, init);
}

/**
 * A JSON answer as an object whose fields are read through `text` and
 * `count`, which give a field only when it has the type the script needs. An
 * answer that is not JSON, or not an object, reads as one with no fields, so a
 * malformed answer takes the same path as a refused request rather than
 * reaching the script as a value of the wrong type. The answers are the
 * server's `web::api::answers`.
 */
async function answer(res: Response): Promise<Record<string, unknown>> {
  return fields(await res.json().catch(() => null));
}

/** Parsed JSON as an object's fields, or none when it is not an object. */
function fields(body: unknown): Record<string, unknown> {
  return typeof body === "object" && body !== null && !Array.isArray(body) ? { ...body } : {};
}

/** A field of an answer, if it is a string. */
function text(of: Record<string, unknown>, key: string): string | undefined {
  const v = of[key];
  return typeof v === "string" ? v : undefined;
}

/** A field of an answer, if it is a whole number of zero or more. */
function count(of: Record<string, unknown>, key: string): number | undefined {
  const v = of[key];
  return typeof v === "number" && Number.isSafeInteger(v) && v >= 0 ? v : undefined;
}

/**
 * `Begun`'s uploads, one address and finish address per file, or nothing
 * unless every entry has both and there is one per file sent.
 */
function begun(of: Record<string, unknown>, files: number): { url: string; finish: string }[] | undefined {
  const list = of["uploads"];
  if (!Array.isArray(list) || list.length !== files) return undefined;
  const out: { url: string; finish: string }[] = [];
  for (const entry of list) {
    if (typeof entry !== "object" || entry === null) return undefined;
    const fields: Record<string, unknown> = { ...entry };
    const url = text(fields, "url");
    const finish = text(fields, "finish");
    if (url === undefined || finish === undefined) return undefined;
    out.push({ url, finish });
  }
  return out;
}

// ── Messages over the page ───────────────────────────────────────────────

/**
 * A message in the page's flash region (`kit::Flash::region`), which draws it
 * as one a handler sends: a confirmation fades by itself, while an error and
 * one with a link to follow stay until pressed.
 */
function flash(message: string, bad = false, link?: { href: string; label: string }) {
  const detail = { message, bad, href: link?.href, link: link?.label };
  window.dispatchEvent(new CustomEvent("kit-flash", { detail }));
}

// ── Dialogs ──────────────────────────────────────────────────────────────

function show(id: string) {
  const d = document.getElementById(id);
  if (d instanceof HTMLDialogElement && !d.open) d.showModal();
}

// The next photo opened draws into an empty viewer, not over the last one.
// A dialog's close does not bubble, so it is heard on its way down.
document.addEventListener(
  "close",
  (ev) => {
    if (ev.target instanceof HTMLDialogElement && ev.target.id === "viewer") $("#viewer-body")?.replaceChildren();
  },
  true,
);

// ── The viewer: keys and swipes ──────────────────────────────────────────

document.addEventListener("keydown", (ev) => {
  const viewer = $<HTMLDialogElement>("#viewer");
  if (!viewer?.open || (ev.target as Element).matches("textarea, input, select")) return;
  const btn = viewer.querySelector<HTMLElement>(`[data-key="${ev.key}"]`);
  if (btn) {
    ev.preventDefault();
    btn.click();
  }
});

{
  let start: { x: number; y: number } | null = null;
  document.addEventListener(
    "touchstart",
    (ev) => {
      const touch = ev.touches[0];
      // A swipe on the player's controls is a scrub, not a move to the next photo.
      const target = ev.target as Element;
      if (
        target.closest("#viewer .stage") &&
        !target.closest("[data-player-controls]") &&
        ev.touches.length === 1 &&
        touch
      ) {
        start = { x: touch.clientX, y: touch.clientY };
      }
    },
    { passive: true },
  );
  document.addEventListener("touchend", (ev) => {
    const t = ev.changedTouches[0];
    const viewer = $<HTMLDialogElement>("#viewer[open]");
    if (!start || !t || !viewer) return;
    const dx = t.clientX - start.x;
    const dy = t.clientY - start.y;
    start = null;
    if (Math.abs(dx) > 50 && Math.abs(dx) > Math.abs(dy) * 1.5) {
      viewer.querySelector<HTMLElement>(dx < 0 ? ".nav.next" : ".nav.prev")?.click();
    } else if (dy > 90 && Math.abs(dy) > Math.abs(dx) * 1.5) {
      viewer.close();
    }
  });
}

// ── The album being shown, if any ────────────────────────────────────────

const albumId = () => $(".album-head")?.dataset["album"] ?? null;

/** Whether what is dropped on this page is to become an album: elsewhere it goes to the album on show, or to none. */
const makesAlbums = () => $("[data-dropzone]")?.dataset["dropzone"] === "album";

/** Where uploads are declared, as the layout names it. */
const uploadsApi = () => body.dataset["uploadsApi"] ?? "";

/** Where albums are made, as the layout names it. */
const albumsApi = () => body.dataset["albumsApi"] ?? "";

// ── Selection ────────────────────────────────────────────────────────────
//
// The photos chosen are the grid's boxes ticked, in the kit's selection
// (`#chosen`), which counts them, shows its bar and sends them with the bar's
// actions. What it does not do is the script's: the boxes shown while
// choosing, a held or modified click ticking a tile, the choice kept as the
// grid is redrawn, and what the album, cover and delete buttons need of it.

const selected = new Set<string>();
let suppressClick = false;

const boxes = () => $$<HTMLInputElement>("#chosen input[name=ids]");

// Writes only what differs: this also runs from a MutationObserver, and a
// write that changed nothing would still be a mutation that runs it again.
function paintSelection() {
  // A page loaded in place without photos ends the choice.
  if (!$("#grid") && body.classList.contains("selecting")) return selecting(false);
  const all = boxes();
  // What was deleted, here or on another device, is no longer chosen; a
  // choice with nothing left in it is over.
  const shown = new Set(all.map((b) => b.value));
  const gone = [...selected].filter((id) => !shown.has(id));
  for (const id of gone) selected.delete(id);
  if (gone.length && !selected.size && body.classList.contains("selecting")) return selecting(false);
  // A redrawn grid draws its boxes unticked: tick them again, and tell the
  // selection, which counts on a change.
  let moved: HTMLInputElement | undefined;
  for (const b of all) {
    const on = selected.has(b.value);
    if (b.checked !== on) (b.checked = on), (moved = b);
  }
  moved?.dispatchEvent(new Event("change", { bubbles: true }));
  const n = selected.size;
  // The cover is one photo. Hidden otherwise: the kit's button keeps its own
  // `aria-disabled`, for while its request runs.
  const cover = $<HTMLButtonElement>("[data-cover]");
  if (cover && cover.hidden !== (n !== 1)) cover.hidden = n !== 1;
  // The sheet of albums reads its body from the address of the photos
  // chosen, and the delete's question says how many.
  const move = $<HTMLButtonElement>("[data-move]");
  if (move) {
    const url = new URL(move.dataset["base"] ?? "", location.href);
    url.searchParams.set("ids", [...selected].join(","));
    const to = url.pathname + url.search;
    if (move.dataset["url"] !== to) move.dataset["url"] = to;
  }
  const remove = $<HTMLButtonElement>("[data-delete]");
  if (remove) {
    const ask = "forever" in remove.dataset ? sayN("purge n?", n) : sayN("delete n?", n);
    if (remove.dataset["ask"] !== ask) remove.dataset["ask"] = ask;
  }
}

// A box clicked, or pressed with Space, is remembered as it toggles, at its
// click, before its change: the grid's observer can paint the choice between
// the two, and would put the box back. The changes the script sends the kit
// are its own, and not heard here.
function noteBox(ev: Event) {
  const box = ev.target;
  if (!ev.isTrusted || !(box instanceof HTMLInputElement) || box.name !== "ids" || box.form?.id !== "chosen")
    return;
  if (box.checked) selected.add(box.value);
  else selected.delete(box.value);
  // The last one unticked ends the choice, as the bar it took away would.
  if (!selected.size && body.classList.contains("selecting")) return selecting(false);
  paintSelection();
}
document.addEventListener("click", noteBox, true);

// A patch can draw a box unticked without adding or removing a node.
document.addEventListener("datastar-fetch", (ev) => {
  if ("detail" in ev && (ev.detail as { type?: string })?.type === "datastar-patch-elements")
    requestAnimationFrame(paintSelection);
});

// The chosen photos are deleted once the page's question closes on it; the
// live stream redraws the grid after.
document.addEventListener("kit-confirmed", (ev) => {
  if (ev.target instanceof Element && ev.target.closest("[data-delete]")) selecting(false);
});

// While choosing, the toolbar's "select" reads as pressed: it ends the choice
// too, and with nothing ticked the kit's bar, and its done, is hidden.
function selecting(on: boolean) {
  body.classList.toggle("selecting", on);
  const mode = $("[data-select-mode]");
  if (mode && mode.ariaPressed !== String(on)) mode.ariaPressed = String(on);
  if (!on) selected.clear();
  paintSelection();
}

function toggle(id: string) {
  if (selected.has(id)) selected.delete(id);
  else selected.add(id);
  if (!selected.size && body.classList.contains("selecting")) return selecting(false);
  paintSelection();
}

// Clicks on tiles are the viewer's unless selecting, or a drag just ended.
// Where there is no viewer, as in the trash, a click chooses.
document.addEventListener(
  "click",
  (ev) => {
    const tile = (ev.target as Element).closest<HTMLElement>(".tile");
    // A box takes its own click.
    if (!tile || (ev.target as Element).closest(".tile-box")) return;
    if (suppressClick) {
      suppressClick = false;
      ev.preventDefault();
      ev.stopImmediatePropagation();
      return;
    }
    const chooses = tile.querySelector("[data-choose]") !== null || ev.metaKey || ev.ctrlKey || ev.shiftKey;
    if (chooses || body.classList.contains("selecting")) {
      ev.preventDefault();
      ev.stopImmediatePropagation();
      if (!body.classList.contains("selecting")) selecting(true);
      toggle(tile.dataset["id"] ?? "");
    }
  },
  true,
);

// The server sends a tile as its upload lands; the selection is put back on
// whatever tiles it draws. Datastar morphs the page in place, so `main`, which
// every page has, is the element observed.
{
  const grid = $("#main");
  if (grid) new MutationObserver(paintSelection).observe(grid, { childList: true, subtree: true });
  // What the viewer shows is drawn again as its tile starts or stops waiting
  // for it to be made. A photo it shows that has gone from the page, here or
  // on another device, gives way to its neighbour, or closes the viewer when
  // it was the last.
  const inViewer = () => {
    const viewer = $<HTMLDialogElement>("#viewer[open]");
    const photo = viewer?.querySelector<HTMLElement>("[data-photo]");
    const id = photo?.dataset["photo"];
    if (!viewer || !photo || !id) return null;
    const waiting = viewer.querySelector("[data-progress-of]") !== null;
    return { viewer, photo, id, waiting, tile: $<HTMLElement>(`#grid .tile[data-id="${CSS.escape(id)}"]`) };
  };
  const leave = ({ viewer }: { viewer: HTMLDialogElement }) => {
    const next = viewer.querySelector<HTMLElement>(".nav.next") ?? viewer.querySelector<HTMLElement>(".nav.prev");
    if (next) next.click();
    else viewer.close();
  };
  // Where the page holds the first of a list, a photo without a tile may be
  // further on, so the server is asked whether it is still there. The link to
  // more is followed for one that is, no further than its place in the list.
  let asking = "";
  const beyond = async (id: string, url: string) => {
    if (asking === id) return;
    asking = id;
    const res = await api("GET", url).catch(() => null);
    const said = res?.ok ? await answer(res) : null;
    if (asking === id) asking = "";
    const now = inViewer();
    if (!now || now.tile || now.id !== id) return;
    const album = albumId();
    const albums = said?.["albums"];
    const left = album
      ? Array.isArray(albums) && !albums.includes(album)
      : typeof fields(said?.["photo"])["trashed_at"] === "number";
    if (res?.status === 404 || left) return leave(now);
    const more = $<HTMLAnchorElement>("#grid a[data-visit=more]");
    if (more && more.ariaBusy !== "true" && $$("#grid .tile").length < Number(now.photo.dataset["place"])) more.click();
  };
  if (grid)
    new MutationObserver(() => {
      const now = inViewer();
      if (!now) return;
      if (now.tile) {
        const making = now.tile.querySelector("progress") !== null;
        if (now.waiting !== making && !body.classList.contains("selecting"))
          now.tile.querySelector<HTMLElement>(".tile-open")?.click();
      } else if ($("#grid a[data-visit=more]")) void beyond(now.id, now.photo.dataset["url"] ?? "");
      else leave(now);
    }).observe(grid, { childList: true, subtree: true });
  // Taken away in the viewer, perhaps before the page had a tile of it.
  addEventListener("dither-gone", (ev) => {
    const now = inViewer();
    if (now && ev instanceof CustomEvent && ev.detail === now.id) leave(now);
  });
  // The bar of one being made follows its tile's in the viewer, which the live stream moves.
  if (grid)
    new MutationObserver((records) => {
      for (const r of records) {
        const bar = r.target;
        if (!(bar instanceof HTMLProgressElement) || !bar.id.startsWith("vp-")) continue;
        const shown = $<HTMLProgressElement>(`#viewer [data-progress-of="${bar.id.slice(3)}"]`);
        if (shown) shown.value = bar.value;
      }
    }).observe(grid, { attributes: true, attributeFilter: ["value"], subtree: true });
}

document.addEventListener("click", (ev) => {
  const t = ev.target as Element;
  if (t.closest("[data-select-mode]")) selecting(!body.classList.contains("selecting"));
  else if (t.closest("[data-select-done]")) selecting(false);
  else if (t.closest("[data-pick], [data-version]")) {
    versionOf = t.closest<HTMLElement>("[data-version]")?.dataset["version"] ?? null;
    $<HTMLInputElement>("#pick")?.click();
  }
});

// ── Putting photos in an album ───────────────────────────────────────────
//
// The sheet of albums reads its body from the address of the photos to put in
// one, which the button that opens it holds: the selection bar's, or the
// viewer's one photo. The command is heard on its way down, before the sheet
// reads it.
document.addEventListener(
  "command",
  (ev) => {
    const sheet = ev.target;
    if (!(sheet instanceof HTMLDialogElement) || sheet.id !== "mover") return;
    const source = "source" in ev ? ev.source : null;
    if (!(source instanceof HTMLElement)) return;
    const url = source.dataset["mover"] ?? source.dataset["url"];
    if (url) sheet.dataset["url"] = url;
  },
  true,
);

// Photos moved, or a cover chosen, ends the viewer and the choice.
addEventListener("dither-done", () => {
  $<HTMLDialogElement>("#viewer")?.close();
  selecting(false);
});

// Typing a new album's name picks that option.
document.addEventListener("input", (ev) => {
  const t = ev.target as Element;
  if (t.matches("#mover input[name=title]")) {
    const radio = t.closest(".choice")?.querySelector<HTMLInputElement>("input[type=radio]");
    if (radio) radio.checked = true;
  }
});

// ── Drag to reorder ──────────────────────────────────────────────────────
//
// With a mouse, a tile moves as soon as it is dragged. On a touch screen a
// press is a scroll unless it is held: hold a tile to lift it, then drag;
// let go without moving to start selecting from it. The lifted tile follows
// the pointer while the others slide out of its way.

interface Drag {
  tile: HTMLElement;
  pointer: number;
  x: number;
  y: number;
  px: number;
  py: number;
  ox: number;
  oy: number;
  touch: boolean;
  armed: boolean;
  live: boolean;
  order: string;
  /** What the tile stands after, where the drag has put it. */
  after: Element | null;
  timer?: ReturnType<typeof setTimeout>;
}

{
  const grid = () => $("#grid");
  let drag: Drag | null = null;
  let scrollFrame = 0;

  const flip = (tiles: HTMLElement[], change: () => void) => {
    const before = new Map(tiles.map((t) => [t, t.getBoundingClientRect()]));
    change();
    for (const t of tiles) {
      if (t === drag?.tile) continue;
      const a = before.get(t);
      if (!a) continue;
      const b = t.getBoundingClientRect();
      const dx = a.left - b.left;
      const dy = a.top - b.top;
      if (dx || dy) {
        t.animate([{ transform: `translate(${dx}px, ${dy}px)` }, { transform: "none" }], {
          duration: 180,
          easing: "cubic-bezier(.2,.8,.2,1)",
        });
      }
    }
  };

  const follow = (d: Drag) => {
    d.tile.style.transform = "none";
    const slot = d.tile.getBoundingClientRect();
    d.tile.style.transform = `translate(${d.px - d.ox - slot.left}px, ${d.py - d.oy - slot.top}px)`;
  };

  const reslot = (d: Drag) => {
    const { tile } = d;
    tile.style.visibility = "hidden";
    const under = document.elementFromPoint(d.px, d.py)?.closest<HTMLElement>(".tile");
    tile.style.visibility = "";
    const g = grid();
    if (!under || under === tile || under.parentElement !== tile.parentElement || !g) return;
    const tiles = $$(".tile", g);
    const after = tiles.indexOf(under) > tiles.indexOf(tile);
    flip(tiles, () => (after ? under.after(tile) : under.before(tile)));
    d.after = tile.previousElementSibling;
    capture(d);
  };

  // Moving an element releases its pointer capture; it is taken back so the
  // release still arrives if the pointer leaves the window.
  const capture = (d: Drag) => {
    try {
      d.tile.setPointerCapture(d.pointer);
    } catch {}
  };

  // What comes while a tile is held, as more of the list does near its end,
  // has the tile where the server does: it goes back to where it is held.
  const hold = (d: Drag) => {
    if (!d.tile.isConnected || d.tile.previousElementSibling === d.after) return;
    if (d.after) d.after.after(d.tile);
    else d.tile.parentElement?.prepend(d.tile);
    d.after = d.tile.previousElementSibling;
    capture(d);
    follow(d);
  };

  const autoscroll = () => {
    cancelAnimationFrame(scrollFrame);
    const d = drag;
    if (!d?.live) return;
    hold(d);
    const edge = 70;
    const v = d.py < edge ? -(edge - d.py) / 3 : d.py > innerHeight - edge ? (d.py - innerHeight + edge) / 3 : 0;
    if (v) {
      scrollBy(0, v);
      reslot(d);
      follow(d);
    }
    scrollFrame = requestAnimationFrame(autoscroll);
  };

  const lift = () => {
    if (!drag) return;
    drag.armed = true;
    drag.tile.classList.add("lifted");
    navigator.vibrate?.(12);
  };

  const start = (d: Drag) => {
    d.live = true;
    d.after = d.tile.previousElementSibling;
    capture(d);
    const g = grid();
    d.order = g ? $$(".tile", g).map((t) => t.dataset["id"]).join() : "";
    const r = d.tile.getBoundingClientRect();
    d.ox = d.x - r.left;
    d.oy = d.y - r.top;
    d.tile.classList.add("dragging");
    autoscroll();
  };

  const end = async (commit: boolean) => {
    const d = drag;
    if (!d) return;
    drag = null;
    clearTimeout(d.timer);
    cancelAnimationFrame(scrollFrame);
    d.tile.classList.remove("lifted", "dragging");
    const g = grid();
    if (d.live) {
      hold(d);
      d.tile.animate([{ transform: d.tile.style.transform || "none" }, { transform: "none" }], {
        duration: 140,
        easing: "cubic-bezier(.2,.8,.2,1)",
      });
      d.tile.style.transform = "";
      suppressClick = true;
      setTimeout(() => (suppressClick = false), 0);
      const ids = g ? $$(".tile", g).map((t) => t.dataset["id"] ?? "") : [];
      const order = g?.closest<HTMLElement>("[data-order]")?.dataset["order"];
      // The list may have grown since, behind an order that is as it was.
      if (commit && order && !ids.join().startsWith(d.order)) {
        const res = await api("POST", order, { ids });
        if (!res.ok) flash(say("order failed"), true);
      }
    } else if (d.armed && d.touch && commit) {
      // Held and let go: select from here.
      suppressClick = true;
      setTimeout(() => (suppressClick = false), 400);
      if (!body.classList.contains("selecting")) selecting(true);
      toggle(d.tile.dataset["id"] ?? "");
    }
  };

  document.addEventListener("pointerdown", (ev) => {
    const tile = (ev.target as Element).closest<HTMLElement>(".tile");
    if (!tile || ev.button !== 0 || !albumId() || body.classList.contains("selecting")) return;
    const touch = ev.pointerType !== "mouse";
    drag = {
      tile,
      pointer: ev.pointerId,
      x: ev.clientX,
      y: ev.clientY,
      px: ev.clientX,
      py: ev.clientY,
      ox: 0,
      oy: 0,
      touch,
      armed: !touch,
      live: false,
      order: "",
      after: null,
    };
    if (touch) drag.timer = setTimeout(lift, 380);
  });

  document.addEventListener("pointermove", (ev) => {
    const d = drag;
    if (!d) return;
    d.px = ev.clientX;
    d.py = ev.clientY;
    const moved = Math.hypot(d.px - d.x, d.py - d.y);
    if (!d.armed) {
      // A touch that moves before it is held is a scroll.
      if (moved > 8) {
        clearTimeout(d.timer);
        drag = null;
      }
      return;
    }
    if (!d.live && moved > 5) start(d);
    if (d.live) {
      reslot(d);
      follow(d);
    }
  });

  document.addEventListener("pointerup", () => void end(true));
  document.addEventListener("pointercancel", () => void end(drag?.live ?? false));
  // A held tile must not scroll the page under the finger.
  document.addEventListener(
    "touchmove",
    (ev) => {
      if (drag?.armed) ev.preventDefault();
    },
    { passive: false },
  );
  document.addEventListener("contextmenu", (ev) => {
    if ((ev.target as Element).closest(".tile")) ev.preventDefault();
  });
}

// ── Uploads ──────────────────────────────────────────────────────────────

type State = "queued" | "sending" | "processing" | "done" | "failed" | "cancelled";

interface Row {
  li: HTMLLIElement;
  state: HTMLElement;
  meter: HTMLProgressElement;
  again: HTMLButtonElement;
}

/** The photo that what is picked is a new version of, when it was its button that asked for files. */
let versionOf: string | null = null;

interface Item {
  file: File;
  /** The photo it is a new version of. */
  version: string | null;
  name: string;
  size: number;
  acked: number;
  flight: number;
  state: State;
  error: string;
  /** The upload's own address, and where it is finished, as the server names them. */
  url?: string;
  finish?: string;
  xhr?: XMLHttpRequest | null;
  preview?: string;
  row?: Row;
}

class Failure extends Error {
  readonly retry: boolean;
  constructor(message: string, retry: boolean) {
    super(message);
    this.retry = retry;
  }
}

const queue = {
  items: [] as Item[],
  active: 0,
  /** The album made for the batch. */
  album: null as string | null,
  /** The page of the album a batch made, to offer once it is done. */
  albumHref: null as string | null,
  samples: [] as [number, number][],
};

const pending = () =>
  queue.items.filter((i) => i.state === "queued" || i.state === "sending" || i.state === "processing");

/** A state another part of the script may have changed meanwhile: a cancel lands between awaits. */
const cancelled = (item: Item) => item.state === "cancelled";

addEventListener("beforeunload", (ev) => {
  if (pending().length) {
    ev.preventDefault();
    // What browsers before preventDefault was honoured here read instead.
    ev.returnValue = "";
  }
});

/** A status that sending the same request again may get past. */
const retryable = (status: number) => status === 408 || status === 429 || (status >= 500 && status !== 507);

/** The album being made for a batch: a second drop while it is on its way joins it rather than making another. */
let making: Promise<string> | null = null;

/**
 * The album this batch goes to: the one on show, the one a batch still going went to, or a new one made for it. On the
 * library's page it goes to none.
 */
async function target(running: boolean) {
  const shown = albumId();
  if (shown) return shown;
  if (!makesAlbums()) return null;
  if (running && making) return making;
  if (running && queue.album) return queue.album;
  making = (async () => {
    const res = await api("POST", albumsApi(), {});
    const made = await answer(res);
    const id = text(made, "id");
    if (!res.ok || !id) throw new Failure(say("album failed"), false);
    queue.album = id;
    queue.albumHref = text(made, "href") ?? null;
    return id;
  })();
  try {
    return await making;
  } finally {
    making = null;
  }
}

/** A sidecar, which says what an editor did to the photo it is named for. */
const sidecar = (file: File) => /\.xmp$/i.test(file.name);

async function add(list: FileList | File[], version: string | null = null) {
  // Sidecars last: each goes with a photo, which is then there for it.
  const files = [...list].sort((a, b) => Number(sidecar(a)) - Number(sidecar(b)));
  if (!files.length) return;
  const items: Item[] = files.map((file) => {
    const item: Item = {
      file,
      version,
      name: file.name || say("pasted"),
      size: file.size,
      acked: 0,
      flight: 0,
      state: "queued",
      error: "",
    };
    const max = MAX_VIDEO > 0 && isVideo(file) ? MAX_VIDEO : MAX;
    if (refusedVideo(file)) {
      item.state = "failed";
      item.error = MAX_VIDEO > 0 ? say("video type") : say("no videos");
    } else if (file.size > max) {
      item.state = "failed";
      item.error = say("too big", { size: human(file.size), max: human(max) });
    } else if (file.size === 0) {
      item.state = "failed";
      item.error = say("empty");
    }
    return item;
  });
  const running = pending().length > 0;
  if (!running) {
    // A new batch: what the last one left in the tray goes.
    for (const i of queue.items) if (i.preview) URL.revokeObjectURL(i.preview);
    queue.items = [];
    queue.samples = [];
    queue.album = null;
    queue.albumHref = null;
  }
  queue.items.push(...items);
  const go = items.filter((i) => i.state === "queued");
  tray.open();
  if (!go.length) return tray.draw();
  try {
    // A new version stays in the albums its photo is in.
    const album = version ? null : await target(running);
    const res = await api("POST", uploadsApi(), {
      album,
      files: go.map((i) => {
        const file = { name: i.name, size: i.size, type: i.file.type };
        return version ? { ...file, photo: version, edited: !sidecar(i.file) } : file;
      }),
      as_recorded: $<HTMLInputElement>("[data-as-recorded] input")?.checked ?? false,
    });
    const said = await answer(res);
    const each = res.ok ? begun(said, go.length) : undefined;
    if (!each) throw new Failure(text(said, "error") || say("refused", { status: res.status }), false);
    each.forEach((u, n) => {
      const item = go[n];
      if (item) {
        item.url = u.url;
        item.finish = u.finish;
      }
    });
  } catch (e) {
    for (const i of go) {
      i.state = "failed";
      i.error = e instanceof Error ? e.message : say("failed");
    }
  }
  tray.draw();
  pump();
}

function pump() {
  while (queue.active < PARALLEL) {
    const next = queue.items.find((i) => i.state === "queued" && i.url);
    if (!next) break;
    void send(next);
  }
  tray.draw();
}

function put(item: Item, start: number, end: number) {
  return new Promise<number>((resolve, reject) => {
    const xhr = new XMLHttpRequest();
    item.xhr = xhr;
    xhr.open("PUT", item.url ?? "");
    xhr.setRequestHeader("x-dither", "1");
    xhr.setRequestHeader("content-range", `bytes ${start}-${end - 1}/${item.size}`);
    xhr.timeout = 120_000;
    xhr.upload.onprogress = (ev) => {
      item.flight = ev.loaded;
      tray.wake();
    };
    xhr.onload = () => {
      item.flight = 0;
      let said: Record<string, unknown> = {};
      try {
        said = fields(JSON.parse(xhr.responseText));
      } catch {}
      const received = count(said, "received");
      const error = text(said, "error");
      // A 409 says where the server got to; anything without a place to
      // resume from is an answer, not a resume point.
      if (xhr.status === 200 || (xhr.status === 409 && received !== undefined)) {
        resolve(received ?? start);
      } else if (xhr.status === 401) reject(new Failure(say("signed out"), false));
      else if (retryable(xhr.status))
        reject(new Failure(error || say("server failed", { status: xhr.status }), true));
      else reject(new Failure(error || say("refused", { status: xhr.status }), false));
    };
    xhr.onerror = () => {
      item.flight = 0;
      reject(new Failure(say("dropped"), true));
    };
    xhr.ontimeout = xhr.onerror;
    xhr.onabort = () => {
      item.flight = 0;
      reject(new Failure(say("cancelled"), false));
    };
    xhr.send(item.file.slice(start, end));
  });
}

async function send(item: Item) {
  queue.active++;
  item.state = "sending";
  let tries = 0;
  try {
    for (;;) {
      if (cancelled(item)) throw new Failure(say("cancelled"), false);
      try {
        while (item.acked < item.size) {
          if (cancelled(item)) throw new Failure(say("cancelled"), false);
          const end = Math.min(item.acked + CHUNK, item.size);
          item.acked = await put(item, item.acked, end);
          tries = 0;
        }
        item.state = "processing";
        tray.draw();
        // Processing carries on if the connection drops, and asking again
        // joins it.
        const res = await api("POST", item.finish ?? "").catch(() => {
          throw new Failure(say("dropped"), true);
        });
        const said = await answer(res);
        if (res.ok) {
          item.state = "done";
          if (text(fields(said["photo"]), "failure")) item.error = say("kept only");
          if (item.version) reopen(item.version);
          break;
        }
        const received = count(said, "received");
        if (res.status === 409 && received !== undefined) {
          item.acked = received;
          item.state = "sending";
          continue;
        }
        throw new Failure(text(said, "error") || say("processing failed", { status: res.status }), retryable(res.status));
      } catch (e) {
        if (!(e instanceof Failure) || !e.retry || tries >= RETRIES || cancelled(item)) throw e;
        tries++;
        item.state = "sending";
        item.error = say("retrying", { why: e.message });
        tray.draw();
        await sleep(1000 * 2 ** (tries - 1));
        // Resume from what the server has, whatever the last answer said.
        const res = await api("GET", item.url ?? "").catch(() => null);
        if (res?.ok) item.acked = count(await answer(res), "received") ?? item.acked;
        item.error = "";
      }
    }
  } catch (e) {
    // A cancel set the state itself; anything else is a failure.
    if (!cancelled(item)) item.state = "failed";
    item.error = e instanceof Error ? e.message : say("failed");
  } finally {
    item.flight = 0;
    item.xhr = null;
    queue.active--;
    pump();
  }
}

/** Draws photo `id` again, where the viewer has it open. */
function reopen(id: string) {
  const named = CSS.escape(id);
  if ($(`#viewer[open] [data-photo="${named}"]`)) $(`#grid .tile[data-id="${named}"] .tile-open`)?.click();
}

function retry(item: Item) {
  if (!item.url) return;
  item.state = "queued";
  item.error = "";
  pump();
}

function cancelAll() {
  for (const i of pending()) {
    if (i.state === "processing") continue;
    i.state = "cancelled";
    i.xhr?.abort();
    if (i.url) api("DELETE", i.url).catch(() => {});
  }
  tray.draw();
}

// ── The tray: what is uploading, drawn at the display's frame rate ──────

interface Tray {
  open(): void;
  draw(): void;
  wake(): void;
}

const tray: Tray = (() => {
  const root = $("#tray");
  let built = false;
  let last = 0;
  let frame = 0;
  let textAt = 0;
  let expanded = matchMedia("(min-width: 721px)").matches;
  let uploading = 0;
  let reading = "";

  // The tray's parts are the layout's (`<template id="tray-head">` and
  // `"tray-row"`), drawn by the kit; this fills them in.
  const head = $<HTMLTemplateElement>("#tray-head")?.content.cloneNode(true);
  const part = <T extends Element = HTMLElement>(name: string) =>
    head instanceof DocumentFragment ? head.querySelector<T>(`[data-tray="${name}"]`) : null;
  const title = part("title");
  const toggleButton = part<HTMLButtonElement>("toggle");
  const cancel = part<HTMLButtonElement>("cancel");
  const close = part<HTMLButtonElement>("close");
  const transfer = part("transfer");
  const foot = part("foot");
  const list = part("list");
  const label = (b: HTMLButtonElement | null, text: string) => {
    const words = b?.querySelector(".label") ?? b;
    if (words && words.textContent !== text) words.textContent = text;
  };

  const build = () => {
    if (built || !root || !(head instanceof DocumentFragment)) return;
    built = true;
    root.append(head);
    if (toggleButton)
      toggleButton.onclick = () => {
        expanded = !expanded;
        draw();
      };
    if (cancel) cancel.onclick = cancelAll;
    if (close)
      close.onclick = () => {
        root.hidden = true;
        for (const i of queue.items) if (i.preview) URL.revokeObjectURL(i.preview);
        queue.items = queue.items.filter((i) => pending().includes(i));
      };
  };

  const row = (item: Item) => {
    if (!item.row) {
      const li = $<HTMLTemplateElement>("#tray-row")?.content.firstElementChild?.cloneNode(true);
      if (!(li instanceof HTMLLIElement)) return null;
      const bit = <T extends Element = HTMLElement>(name: string) => li.querySelector<T>(`[data-row="${name}"]`);
      const thumb = bit("thumb");
      if (thumb && DRAWS.has(item.file.type)) {
        const img = document.createElement("img");
        item.preview = URL.createObjectURL(item.file);
        // Named for what it is not, or too large to draw.
        img.onerror = () => img.remove();
        img.src = item.preview;
        img.alt = "";
        img.loading = "lazy";
        img.decoding = "async";
        thumb.append(img);
      }
      const name = bit("name");
      if (name) name.textContent = item.name;
      const state = bit("state");
      const bar = bit<HTMLProgressElement>("meter");
      const again = bit<HTMLButtonElement>("retry");
      if (!state || !bar || !again) return null;
      again.onclick = () => retry(item);
      item.row = { li, state, meter: bar, again };
    }
    return item.row;
  };

  const words: Partial<Record<State, string>> = {
    queued: say("waiting"),
    processing: say("processing"),
    done: say("done"),
    cancelled: say("cancelled"),
  };

  // Text and the transfer's reading change four times a second at most; the kit's mover and the rows' bars move
  // every frame between.
  const drawText = (now: number) => {
    const items = queue.items.filter((i) => i.state !== "cancelled");
    const live = pending();
    const done = items.filter((i) => i.state === "done").length;
    const failed = items.filter((i) => i.state === "failed").length;
    const kept = items.filter((i) => i.state !== "failed");
    const total = kept.reduce((s, i) => s + i.size, 0);
    const sent = kept.reduce((s, i) => s + Math.min(i.size, i.acked + i.flight), 0);
    const processing = live.filter((i) => i.state === "processing").length;

    // Rate over the last few seconds, from samples of bytes sent.
    queue.samples.push([now, sent]);
    while (queue.samples.length > 2 && now - (queue.samples[0]?.[0] ?? now) > 4000) queue.samples.shift();
    const [t0, b0] = queue.samples[0] ?? [now, sent];
    const bps = now - t0 > 400 ? ((sent - b0) * 1000) / (now - t0) : 0;

    // A new reading only when one of its figures moved, so a still tray is not read again and again.
    const next = [Math.min(sent, total), total, live.length && sent < total ? Math.round(bps) : 0];
    // Nothing left to count (every file failed or was cancelled): the kit would read a total of nought as one not yet
    // known and draw it busy, so the transfer goes rather than say an upload is under way.
    if (transfer) transfer.hidden = !total;
    if (transfer && next.join() !== reading) {
      reading = next.join();
      const [b, t, r] = next;
      Object.assign(transfer.dataset, { bytes: String(b), total: String(t), rate: String(r), at: String(Date.now()) });
    }
    if (!title || !foot || !list || !cancel || !close) return live.length;
    if (live.length) {
      title.textContent =
        processing && sent >= total
          ? sayN("processing n", processing)
          : say("uploaded of", { done, total: items.length - failed });
    } else {
      title.textContent = failed
        ? say("uploaded failed", { done, failed })
        : say("uploaded of", { done, total: done });
    }
    foot.replaceChildren();
    if (!live.length && queue.albumHref && done) {
      const a = document.createElement("a");
      a.textContent = say("open the album");
      a.href = queue.albumHref;
      foot.append(a);
    }
    foot.hidden = !foot.childElementCount;
    cancel.hidden = !live.some((i) => i.state !== "processing");
    close.hidden = live.length > 0;
    label(toggleButton, expanded ? say("hide") : say("details"));
    list.hidden = !expanded;

    if (expanded) {
      const rows = items.flatMap((i) => {
        const r = row(i);
        if (!r) return [];
        r.li.dataset["state"] = i.state;
        r.state.textContent = i.error || words[i.state] || human(i.size);
        r.again.hidden = !(i.state === "failed" && i.url);
        return [r.li];
      });
      if (rows.length !== list.children.length || rows.some((r, n) => list.children[n] !== r)) {
        list.replaceChildren(...rows);
      }
    }
    return live.length;
  };

  const draw = () => {
    build();
    textAt = 0;
    wake();
  };

  const tick = (now: number) => {
    frame = 0;
    if (now - textAt > 250) {
      uploading = drawText(now);
      textAt = now;
    }
    const dt = last ? Math.min(100, now - last) : 16;
    last = now;
    // Each row eases toward its measurement: fast enough to keep up, slow enough that a chunk's progress events
    // read as one motion. The tray's own transfer is the kit's to move.
    const ease = 1 - Math.exp(-dt / 140);
    let easing = false;
    for (const i of queue.items) {
      if (!i.row || !expanded) continue;
      const m = i.row.meter;
      if (i.state === "processing" || i.state === "queued") {
        m.removeAttribute("value");
      } else {
        const g = i.size ? Math.min(1, (i.acked + i.flight) / i.size) : 0;
        const v = Number(m.getAttribute("value") ?? 0);
        const to = i.state === "done" ? 1 : Math.abs(g - v) < 0.0005 ? g : v + (g - v) * ease;
        if (to !== g && i.state !== "done") easing = true;
        m.value = to;
      }
    }
    if (uploading || easing) wake();
    else last = 0;
  };

  const wake = () => {
    if (!frame && !document.hidden) frame = requestAnimationFrame(tick);
  };

  document.addEventListener("visibilitychange", wake);

  return {
    open() {
      build();
      if (root) root.hidden = false;
      wake();
    },
    draw,
    wake,
  };
})();

// ── Ways in: the picker, dropping, pasting ───────────────────────────────

$<HTMLInputElement>("#pick")?.addEventListener("change", (ev) => {
  const input = ev.target as HTMLInputElement;
  if (input.files) void add(input.files, versionOf);
  input.value = "";
});

{
  let depth = 0;
  const drop = $("#drop");
  const hasFiles = (ev: DragEvent) => [...(ev.dataTransfer?.types ?? [])].includes("Files");
  addEventListener("dragenter", (ev) => {
    if (!hasFiles(ev) || !drop) return;
    depth++;
    drop.hidden = false;
    body.classList.add("dropping");
  });
  addEventListener("dragleave", () => {
    if (!drop) return;
    depth = Math.max(0, depth - 1);
    if (!depth) {
      drop.hidden = true;
      body.classList.remove("dropping");
    }
  });
  addEventListener("dragover", (ev) => {
    if (hasFiles(ev)) ev.preventDefault();
  });
  addEventListener("drop", (ev) => {
    if (!hasFiles(ev)) return;
    ev.preventDefault();
    depth = 0;
    if (drop) drop.hidden = true;
    body.classList.remove("dropping");
    if ($("[data-dropzone]") && ev.dataTransfer) void add(ev.dataTransfer.files);
  });
}

addEventListener("paste", (ev) => {
  const files = [...(ev.clipboardData?.files ?? [])].filter(
    (f) => f.type.startsWith("image/") || (MAX_VIDEO > 0 && isVideo(f)),
  );
  if (!files.length || !$("[data-dropzone]")) return;
  ev.preventDefault();
  void add(files);
});

function remember(label: Element) {
  const box = label.querySelector("input");
  if (!box) return;
  try {
    box.checked = localStorage.getItem("dither.as-recorded") === "true";
  } catch {}
}

document.addEventListener("change", (ev) => {
  const box = ev.target;
  if (!(box instanceof HTMLInputElement) || !box.closest("[data-as-recorded]")) return;
  try {
    localStorage.setItem("dither.as-recorded", String(box.checked));
  } catch {}
});

// Datastar expressions reach these.
window.dither = { show, remember };

// Datastar can run data-init before this module loads. Later patches call remember directly.
document.querySelectorAll("[data-as-recorded]").forEach(remember);

// A module, so nothing above becomes a global a page could collide with.
export {};
