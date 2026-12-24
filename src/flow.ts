import type { Activity, Card } from "./api.ts";
import { createDrop } from "./drops.ts";
import { el, setText, svg } from "./dom.ts";
import { clock, reveal } from "./format.ts";
import { toneOf } from "./projects.ts";
import { isAsking } from "./state.ts";
import { strings } from "./strings.ts";
import { labelLeft, stepAt, threadsOf, toTime, toX } from "./threads.ts";
import { hideTip, pointTip } from "./tip.ts";
import type { Thread } from "./threads.ts";

const WIDTH = 670;
/** Справа остаётся место под каплю на конце нити. */
const END = WIDTH - 24;
const ROW = 72;
const TOP = 36;
/** Доля ширины, за которую нить отходит от главной и возвращается. */
const BEND = 0.07;

const ease = (v: number) => v * v * (3 - 2 * v);
const lineY = (lane: number) => TOP + lane * ROW;
const percent = (part: number) => `${((part * END) / WIDTH) * 100}%`;

/** Контур нити: толщина — сколько работы было в этот момент. */
function outline({ from, to, lane, live, load }: Thread, main: boolean, waitFrom: number): string {
  const bend = Math.min(BEND, (to - from) / 2.2);
  const up: string[] = [];
  const down: string[] = [];
  load.forEach((_, k) => {
    const at = from + ((to - from) * k) / (load.length - 1);
    const enter = main ? 1 : Math.min(1, (at - from) / bend);
    const leave = main || live ? 1 : Math.min(1, (to - at) / bend);
    const y = TOP + (lineY(lane) - TOP) * Math.min(ease(enter), ease(leave));
    const smooth = ((load[k - 1] ?? load[k]!) + load[k]! * 2 + (load[k + 1] ?? load[k]!)) / 4;
    const half = at > waitFrom ? 1.1 : (main ? 1.6 : 1.1) + smooth * (main ? 6.5 : 4.2) * Math.min(enter, leave);
    // Нить кончается внутри капли: холст лежит под вёрсткой, иначе она легла бы поверх металла.
    const x = Math.min(at * END, END - (live || main ? (main ? 13 : 8) : 0)).toFixed(1);
    up.push(`${x},${(y - half).toFixed(1)}`);
    down.push(`${x},${(y + half).toFixed(1)}`);
  });
  return `M${up.join("L")}L${down.reverse().join("L")}Z`;
}

export function createFlow() {
  const drawing = svg("svg", { preserveAspectRatio: "none", "aria-hidden": "true" });
  const labels = el("div");
  /** Шаг, выбранный стрелками, для чтения с экрана. */
  const spoken = el("span", { className: "visually-hidden", role: "status" });
  const cursor = el("div", { className: "cursor" });
  const chart = el("div", { className: "flow", tabIndex: 0, role: "group", ariaLabel: strings.flowLabel }, labels, cursor, spoken);
  chart.prepend(drawing);
  const axis = el("div", { className: "ax num" });
  const earlier = el("p", { className: "from" });
  const root = el("div", { className: "flow-pane" }, chart, axis, earlier);

  let shown: ReturnType<typeof threadsOf> | null = null;
  let key = "";
  let drawnAt = 0;
  /** Выбранный стрелками шаг: номер нити и номер шага. */
  let pick: [number, number] | null = null;

  function draw(card: Card, activity: Activity, now: number) {
    const live = card.alive && (card.group === "working" || isAsking(card));
    const model = (shown = threadsOf(activity.agents, now, live));
    const { threads, scale } = model;
    // Запрос ушёл в терминал: `Ask` уже нет, но шаг ожидания у спросившего открыт.
    const waiting = threads.filter(({ agent }) => agent.steps.at(-1)?.kind === "wait" && agent.steps.at(-1)!.until === null).map((t) => t.agent.id);
    const asking = new Set(!isAsking(card) ? [] : activity.asks.length ? activity.asks.map((a) => a.agentId) : waiting.length ? waiting : [threads[0]?.agent.id]);
    const height = lineY(Math.max(0, ...threads.map((t) => t.lane))) + 50;
    drawing.setAttribute("viewBox", `0 0 ${WIDTH} ${height}`);
    drawing.setAttribute("height", String(height));

    const shapes: Node[] = [];
    const nodes: Node[] = [];
    threads.forEach((thread, at) => {
      const { agent, from, to, lane } = thread;
      const main = at === 0;
      const hot = asking.has(agent.id);
      const step = agent.steps.at(-1);
      const waitAt = step?.kind === "wait" ? step.at : (card.since ?? now);
      const waitFrom = hot ? Math.min(toX(scale, waitAt), 0.97) : Infinity;
      const local = (x: number) => Math.min(1, Math.max(0, (x - from) / (to - from)));
      const id = `thread-${at}`;
      const ended = !thread.live && !main;
      const fill = svg("linearGradient", { id, gradientUnits: "userSpaceOnUse", x1: from * END, x2: to * END, y1: 0, y2: 0 });
      fill.append(
        svg("stop", { offset: 0, "stop-color": "#fff", "stop-opacity": main ? 0.14 : 0.5 }),
        svg("stop", { offset: hot ? local(waitFrom - 0.03) : 0.6, "stop-color": "#fff", "stop-opacity": ended ? 0.42 : 0.85 }),
        ...(hot ? [svg("stop", { offset: local(waitFrom + 0.05), "stop-color": "#ff7a3a", "stop-opacity": 1 })] : []),
        svg("stop", { offset: 1, "stop-color": hot ? "#ff7a3a" : "#fff", "stop-opacity": ended ? 0.4 : 1 }),
      );
      shapes.push(fill, svg("path", { d: outline(thread, main, waitFrom), fill: `url(#${id})` }));

      const status = hot ? (!activity.asks.length && step?.kind === "wait" && step.text) || strings.waitsForYou : main && !live ? strings.agentDone : (step?.text ?? "");
      const label = el("div", { className: `lb ${ended ? "old" : ""}` }, el("b", { textContent: reveal(agent.name) }), " ", el("span", { textContent: status }));
      if (main) Object.assign(label.style, { left: "0", right: "0", top: `${lineY(0) - 32}px` });
      else {
        const next = Math.min(1.03, ...threads.filter((t) => t.lane === lane && t.from > from).map((t) => (labelLeft(t.from) ? t.from + 0.05 : 0.74)));
        const start = labelLeft(from) ? from + Math.min(BEND, (to - from) / 2.2) : 0.74;
        Object.assign(label.style, { left: percent(start), top: `${lineY(lane) + 10}px`, maxWidth: percent(next - start - 0.01) });
        if (!labelLeft(from)) Object.assign(label.style, { left: "auto", right: "0", maxWidth: percent(0.26), textAlign: "right" });
      }
      nodes.push(label);
      if (thread.live || main) {
        const drop = createDrop(`${card.projectPath}:${agent.id}`, hot ? "hot" : live ? "work" : toneOf(card), {
          from: card.projectPath, className: main ? "dr m" : "dr",
        });
        Object.assign(drop.style, { left: percent(1), top: `${lineY(lane)}px` });
        nodes.push(drop);
      }
    });
    drawing.replaceChildren(...shapes);
    labels.replaceChildren(...nodes);
    axis.replaceChildren(
      ...[0, 0.25, 0.5, 0.75].map((x) => el("span", { textContent: clock(toTime(scale, x)) })),
      el("span", { textContent: live ? strings.now : clock(scale.end) }),
    );
    earlier.hidden = model.earlier <= 0;
    setText(earlier, strings.earlierAgents(model.earlier));
  }

  function point(x: number, lane: number, text: string) {
    chart.classList.add("pointing");
    cursor.style.left = `${x}px`;
    const box = chart.getBoundingClientRect();
    pointTip(box.left + x, box.top + lineY(lane), text);
  }
  const leave = () => {
    if (!chart.classList.contains("pointing")) return;
    pick = null;
    hideTip();
    chart.classList.remove("pointing");
  };
  const describe = (thread: Thread, step: Thread["agent"]["steps"][number]) => `${clock(step.at)} ${step.text || reveal(thread.agent.name)}`;

  chart.addEventListener("pointermove", (e) => {
    if (!shown) return;
    const box = chart.getBoundingClientRect();
    const x = e.clientX - box.left;
    const at = (x / box.width) * (WIDTH / END);
    const lane = Math.round((e.clientY - box.top - TOP) / ROW);
    const thread = shown.threads.find((t) => t.lane === lane && at >= t.from && at <= t.to);
    const step = thread && stepAt(thread.agent.steps, toTime(shown.scale, at));
    if (thread && step) point(x, lane, describe(thread, step));
    else leave();
  });
  chart.addEventListener("pointerleave", leave);
  chart.addEventListener("blur", leave);
  chart.addEventListener("keydown", (e) => {
    const move = { ArrowLeft: [0, -1], ArrowRight: [0, 1], ArrowUp: [-1, 0], ArrowDown: [1, 0] }[e.key];
    if (!move || !shown?.threads.length) return;
    e.preventDefault();
    e.stopPropagation();
    const clamp = (v: number, max: number) => Math.min(Math.max(v, 0), max);
    const row = clamp((pick?.[0] ?? 0) + move[0]!, shown.threads.length - 1);
    const thread = shown.threads[row]!;
    const { steps } = thread.agent;
    if (!steps.length) return;
    const at = pick && pick[0] === row ? clamp(pick[1] + move[1]!, steps.length - 1) : steps.length - 1;
    pick = [row, at];
    const x = Math.min(Math.max(toX(shown.scale, steps[at]!.at), thread.from), thread.to);
    point((x * END * chart.clientWidth) / WIDTH, thread.lane, describe(thread, steps[at]!));
    setText(spoken, `${reveal(thread.agent.name)}: ${describe(thread, steps[at]!)}`);
  });

  return {
    root,
    /** Перерисовывает, если что-то изменилось, а живые нити — ещё и по ходу времени. */
    update(card: Card, activity: Activity, now: number) {
      const next = JSON.stringify([card.group, card.phase, card.alive, card.since, activity.agents, activity.asks.map((a) => a.id)]);
      if (next === key && (now - drawnAt < 5000 || card.group !== "working")) return;
      key = next;
      drawnAt = now;
      draw(card, activity, now);
    },
  };
}
