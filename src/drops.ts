import { el } from "./dom.ts";
import type { Tone } from "./projects.ts";
import { FRAGMENT, link, MAX_BLOBS, VERTEX } from "./shader.ts";

interface Material {
  tint: [number, number, number];
  /** Насколько поверхность волнуется. */
  act: number;
  heat: number;
  /** 0 — стекло, 1 — сплошной металл. */
  body: number;
}

const MATERIALS: Record<Tone, Material> = {
  hot: { tint: [1, 0.36, 0.1], act: 0.55, heat: 1, body: 1 },
  work: { tint: [0.04, 0.73, 0.71], act: 1, heat: 0, body: 1 },
  ok: { tint: [0.8, 0.92, 0.93], act: 0.1, heat: 0, body: 0.5 },
  idle: { tint: [0.75, 0.78, 0.84], act: 0, heat: 0, body: 0.05 },
  bad: { tint: [0.62, 0.1, 0.12], act: 0, heat: 0, body: 1 },
};

/** Пауза между кадрами, когда капли только медленно дышат. В движении кадр рисуется каждый раз. */
const CALM_PAUSE = 30;
const CAPSULE_PAUSE = 45;

/**
 * Место для капли в вёрстке. Рисует её общий холст, один ключ на разных экранах — одна капля.
 * Состояние рядом всегда названо текстом, поэтому для чтения с экрана капля скрыта.
 */
export function createDrop(key: string, tone: Tone, options: { live?: number; from?: string; className?: string } = {}) {
  const node = el("span", { className: `drop ${options.className ?? ""}`.trim(), ariaHidden: "true" });
  setDrop(node, key, tone, options.live);
  if (options.from) node.dataset.from = options.from;
  return node;
}

/** Меняет атрибуты только при разнице: за ними следит холст, и лишняя запись его будит. */
export function setDrop(node: HTMLElement, key: string, tone: Tone, live = 0) {
  if (node.dataset.drop !== key) node.dataset.drop = key;
  if (node.dataset.tone !== tone) node.dataset.tone = tone;
  if (node.dataset.live !== String(live)) node.dataset.live = String(live);
}

interface Spring {
  at: number;
  speed: number;
}
interface Blob {
  x: Spring;
  y: Spring;
  r: Spring;
}
interface Place {
  x: number;
  y: number;
  r: number;
  tone: Tone;
  live: number;
  from: string | undefined;
  clip: DOMRect | null;
  /** Прокручиваемая область, в которой стоит капля. */
  holder: HTMLElement | null;
}
interface Drop {
  place: Place;
  present: boolean;
  seed: number;
  /** Своё время: у остановившейся капли поверхность замирает, а не прыгает в исходную форму. */
  clock: number;
  material: Material;
  blobs: Blob[];
  moving: boolean;
}

const spring = (at: number): Spring => ({ at, speed: 0 });
const blob = (x: number, y: number, r: number): Blob => ({ x: spring(x), y: spring(y), r: spring(r) });

function pull(s: Spring, to: number, stiffness: number, damping: number, dt: number): boolean {
  s.speed += ((to - s.at) * stiffness - s.speed * damping) * dt;
  s.at += s.speed * dt;
  if (Math.abs(to - s.at) > 0.05 || Math.abs(s.speed) > 0.5) return true;
  s.at = to;
  s.speed = 0;
  return false;
}

const hash = (text: string) => [...text].reduce((sum, c) => (sum * 31 + c.codePointAt(0)!) % 997, 7) / 40;

/** Постоянный «характер» капли: число 0..1, своё для каждого свойства `n`. */
const trait = (seed: number, n: number) => {
  const v = Math.sin(seed * 127.1 + n * 311.7) * 43758.5453;
  return v - Math.floor(v);
};

export function createDrops(stage: HTMLElement, canvas: HTMLCanvasElement) {
  const calm = matchMedia("(prefers-reduced-motion: reduce)");
  const drops = new Map<string, Drop>();
  let gl: WebGL2RenderingContext | null = null;
  let uniforms: Record<string, WebGLUniformLocation | null> = {};
  const scrolled = new WeakMap<Element, number>();
  let area = { x: 0, y: 0, width: 0, height: 0 };
  let dirty = true;
  let frameId = 0;
  let timer = 0;
  let last = 0;

  function init(): boolean {
    gl = canvas.getContext("webgl2", { premultipliedAlpha: true, alpha: true, antialias: false, powerPreference: "low-power" });
    if (!gl || gl.isContextLost()) return false;
    const linked = link(gl, VERTEX, FRAGMENT, ["box", "res", "b", "n", "t", "act", "heat", "body", "seed", "tint"]);
    if (!linked) return false;
    uniforms = linked;
    gl.enable(gl.BLEND);
    gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    return true;
  }

  function start() {
    const ready = init();
    if (!ready) gl = null;
    document.documentElement.classList.toggle("no-gl", !ready);
    wake();
  }

  /** Где сейчас стоят капли открытого экрана. */
  function measure(origin: DOMRect) {
    const clips = new Map<Element, DOMRect>();
    const shifts = new Map<Element, number>();
    const seen = new Set<string>();
    const capsule = document.body.dataset.m === "cap";
    for (const node of stage.querySelectorAll<HTMLElement>(`.view[data-view="${document.body.dataset.m}"] .drop`)) {
      const box = node.getBoundingClientRect();
      if (!box.width) continue;
      const holder = capsule ? null : node.closest<HTMLElement>("[data-clip]");
      if (holder && !clips.has(holder)) {
        clips.set(holder, holder.getBoundingClientRect());
        shifts.set(holder, (scrolled.get(holder) ?? holder.scrollTop) - holder.scrollTop);
        scrolled.set(holder, holder.scrollTop);
      }
      const key = node.dataset.drop!;
      const place: Place = {
        x: box.left - origin.left + box.width / 2,
        y: box.top - origin.top + box.height / 2,
        r: box.width / 2,
        tone: node.dataset.tone as Tone,
        live: Math.min(Number(node.dataset.live), MAX_BLOBS - 1),
        from: node.dataset.from,
        clip: (holder && clips.get(holder)) ?? null,
        holder,
      };
      seen.add(key);
      const drop = drops.get(key);
      if (drop) {
        // Прокрутка несёт каплю вместе с текстом, пружина только для настоящих перемещений.
        const shift = holder && drop.place.holder === holder ? shifts.get(holder)! : 0;
        if (shift) for (const b of drop.blobs) b.y.at += shift;
        drop.place = place;
        drop.present = true;
        continue;
      }
      // Субагент отделяется от своей капли, остальные вырастают на месте.
      const parent = place.from ? drops.get(place.from)?.blobs[0] : undefined;
      const born = parent ? blob(parent.x.at, parent.y.at, 3) : blob(place.x, place.y, 0);
      drops.set(key, { place, present: true, seed: hash(key), clock: hash(key) * 3, material: { ...MATERIALS[place.tone] }, blobs: [born], moving: true });
    }
    for (const [key, drop] of drops) if (!seen.has(key)) drop.present = false;
  }

  function step(key: string, drop: Drop, dt: number) {
    const { place, blobs } = drop;
    const target = MATERIALS[place.tone];
    const alive = !calm.matches && drop.present && (place.tone === "hot" || place.tone === "work" || place.live > 0);
    // Темп у каждой свой, иначе соседние капли движутся в такт.
    if (alive) drop.clock += dt * (0.65 + 0.7 * trait(drop.seed, 0));
    const t = drop.clock;
    const size = drop.present ? place.r : 0;
    const beat = alive && place.tone === "hot" ? 1 + 0.025 * Math.sin(t * 2.1) : 1;
    const count = drop.present ? place.live : 0;
    while (blobs.length <= count) blobs.push(blob(blobs[0]!.x.at, blobs[0]!.y.at, 0));

    let moving = false;
    // Материал остывает и нагревается плавно, а не щелчком.
    const blend = calm.matches ? 1 : 1 - Math.exp(-dt * 7);
    const mix = (from: number, to: number) => {
      if (Math.abs(to - from) < 0.004) return to;
      moving = true;
      return from + (to - from) * blend;
    };
    drop.material = {
      tint: drop.material.tint.map((v, i) => mix(v, target.tint[i]!)) as Material["tint"],
      act: mix(drop.material.act, target.act),
      heat: mix(drop.material.heat, target.heat),
      body: mix(drop.material.body, target.body),
    };

    blobs.forEach((b, i) => {
      let { x, y } = place;
      let r = size * beat;
      if (i) {
        // Один спутник на субагента, и их должно быть можно сосчитать: идут по кругу поровну и не липнут к капле.
        const own = (n: number) => trait(drop.seed, i * 10 + n);
        const lap = t * (0.3 + 0.25 * trait(drop.seed, 1)) * (trait(drop.seed, 2) < 0.5 ? -1 : 1);
        const angle = lap + ((i - 1) / Math.max(count, 1) + trait(drop.seed, 3)) * Math.PI * 2 + 0.16 * Math.sin(t * (0.5 + 0.6 * own(4)) + own(5) * 6);
        const reach = place.r * (1.48 + 0.07 * Math.sin(t * (0.6 + 0.6 * own(6)) + own(7) * 6));
        // В капсуле соседи стоят вплотную: спутник держится своей капли.
        x += Math.cos(angle) * reach * (place.r < 16 ? 0.84 : 1);
        y += Math.sin(angle) * reach;
        r = i <= count ? Math.max(place.r * 0.2, 2.5) : 0;
      }
      if (calm.matches) {
        b.x = spring(x);
        b.y = spring(y);
        b.r = spring(r);
        return;
      }
      const [k, damping] = i ? [90, 13] : place.from ? [120, 17] : [190, 21];
      const shifted = [pull(b.x, x, k, damping, dt), pull(b.y, y, k, damping, dt)].some(Boolean);
      const resized = pull(b.r, r, 210, 24, dt);
      // Спутники всегда догоняют орбиту, а живая капля дышит: это медленное движение, полная частота не нужна.
      if ((!i && shifted) || (resized && (i > count || !alive || Math.abs(r - b.r.at) > 1))) moving = true;
    });
    while (blobs.length > count + 1 && blobs.at(-1)!.r.at < 0.1) blobs.pop();
    if (!drop.present && blobs[0]!.r.at < 0.3) drops.delete(key);
    drop.moving = moving;
    return { moving, alive };
  }

  function paint(gl: WebGL2RenderingContext, drop: Drop, origin: DOMRect, ratio: number) {
    const { material: m, blobs, place } = drop;
    if (blobs[0]!.r.at < 0.6) return;
    const data = new Float32Array(MAX_BLOBS * 3);
    let [left, top, right, bottom] = [Infinity, Infinity, -Infinity, -Infinity];
    blobs.slice(0, MAX_BLOBS).forEach((b, i) => {
      const r = Math.max(0.01, b.r.at);
      const [x, y] = [b.x.at - area.x, b.y.at - area.y];
      const pad = r * 0.35 + 4 + (m.heat > 0.01 ? blobs[0]!.r.at * 1.9 : 0);
      data.set([x, y, r], i * 3);
      left = Math.min(left, x - r - pad);
      top = Math.min(top, y - r - pad);
      right = Math.max(right, x + r + pad);
      bottom = Math.max(bottom, y + r + pad);
    });
    // Холст общий, поэтому прокручиваемую область приходится обрезать самим. В полёте капля не обрезается.
    if (place.clip && !drop.moving) {
      const { clip } = place;
      gl.enable(gl.SCISSOR_TEST);
      // Прокрутка только вертикальная, а свечение по бокам должно гаснуть само.
      gl.scissor(0, (area.height - (clip.bottom - origin.top - area.y)) * ratio, canvas.width, Math.max(0, clip.height * ratio));
    } else gl.disable(gl.SCISSOR_TEST);
    gl.uniform4f(uniforms.box!, left, top, right - left, bottom - top);
    gl.uniform3fv(uniforms.b!, data);
    gl.uniform1i(uniforms.n!, Math.min(blobs.length, MAX_BLOBS));
    gl.uniform1f(uniforms.t!, drop.clock);
    gl.uniform1f(uniforms.act!, calm.matches ? 0 : m.act);
    gl.uniform1f(uniforms.heat!, m.heat);
    gl.uniform1f(uniforms.body!, m.body);
    gl.uniform1f(uniforms.seed!, drop.seed);
    gl.uniform3fv(uniforms.tint!, m.tint);
    gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
  }

  /** В капсуле холст размером с неё: иначе система каждый кадр собирает прозрачную площадь всей панели. */
  function fit(gl: WebGL2RenderingContext, origin: DOMRect, small: boolean, ratio: number) {
    const cap = small ? stage.querySelector(".view[data-view=cap]")!.getBoundingClientRect() : origin;
    area = { x: cap.left - origin.left, y: cap.top - origin.top, width: cap.width, height: cap.height };
    const [width, height] = [Math.round(cap.width * ratio), Math.round(cap.height * ratio)];
    if (canvas.width === width && canvas.height === height) return;
    canvas.width = width;
    canvas.height = height;
    Object.assign(canvas.style, {
      left: `${area.x}px`, top: `${area.y}px`, width: `${area.width}px`, height: `${area.height}px`,
    });
    gl.viewport(0, 0, width, height);
  }

  function frame(now: number) {
    frameId = 0;
    if (!gl || document.hidden) return;
    const dt = Math.min(0.034, last ? (now - last) / 1000 : 0.016);
    last = now;
    const origin = stage.getBoundingClientRect();
    if (dirty) measure(origin);
    const wasDirty = dirty;
    dirty = false;

    let moving = false;
    let alive = false;
    for (const [key, drop] of drops) {
      const state = step(key, drop, dt);
      moving ||= state.moving;
      alive ||= state.alive;
    }
    const capsule = document.body.dataset.m === "cap";
    const ratio = Math.min(2, devicePixelRatio);
    fit(gl, origin, capsule && !moving, ratio);
    gl.disable(gl.SCISSOR_TEST);
    gl.clearColor(0, 0, 0, 0);
    gl.clear(gl.COLOR_BUFFER_BIT);
    gl.uniform2f(uniforms.res!, area.width, area.height);
    for (const drop of drops.values()) paint(gl, drop, origin, ratio);

    if (moving || dirty || (wasDirty && alive)) schedule(0);
    else if (alive) schedule(capsule ? CAPSULE_PAUSE : CALM_PAUSE);
    else last = 0;
  }

  function schedule(pause: number) {
    if (frameId || !gl || document.hidden) return;
    clearTimeout(timer);
    timer = 0;
    const next = () => {
      timer = 0;
      frameId ||= requestAnimationFrame(frame);
    };
    if (pause) timer = window.setTimeout(next, pause);
    else next();
  }

  /** Места капель могли измениться. */
  function wake() {
    dirty = true;
    schedule(0);
  }

  /**
   * Сам WebKit прокручивает страницу мимо скрипта, и холст отстаёт от текста на кадр.
   * Прокрутка отсюда попадает в тот же кадр, что и капли.
   */
  function carry(e: WheelEvent) {
    const target = e.target as Element;
    const holder = target.closest("[data-clip]");
    if (!holder || e.defaultPrevented || e.ctrlKey || !e.deltaY) return;
    for (let node = target; node !== holder; node = node.parentElement!) {
      const room = e.deltaY > 0 ? node.scrollHeight - node.clientHeight - node.scrollTop : node.scrollTop;
      if (room >= 1 && /auto|scroll/.test(getComputedStyle(node).overflowY)) return;
    }
    e.preventDefault();
    holder.scrollTop += e.deltaY;
  }

  canvas.addEventListener("webglcontextlost", (e) => {
    e.preventDefault();
    gl = null;
    document.documentElement.classList.add("no-gl");
  });
  canvas.addEventListener("webglcontextrestored", start);
  document.addEventListener("visibilitychange", () => {
    last = 0;
    if (!document.hidden) wake();
  });
  calm.addEventListener("change", wake);
  stage.addEventListener("scroll", wake, { capture: true, passive: true });
  stage.addEventListener("wheel", carry, { passive: false });
  stage.addEventListener("transitionend", wake);
  new ResizeObserver(wake).observe(stage);
  const watcher = new MutationObserver(wake);
  watcher.observe(stage, { childList: true, subtree: true, attributes: true, attributeFilter: ["class", "hidden", "data-drop", "data-tone", "data-live"] });
  watcher.observe(document.body, { attributes: true, attributeFilter: ["data-m"] });
  start();
}
