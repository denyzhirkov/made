import type { Agent, Step } from "./api.ts";

const MIN = 60_000;
/** Дальше в прошлое нити не уходят: иначе субагент на две минуты станет точкой. */
const WINDOW = 40 * MIN;
const MAX_AGENTS = 12;
/** Доля ширины под долгое ожидание в конце, сколько бы оно ни длилось. */
const TAIL = 0.18;
/** Ширина подписи под нитью, в долях ширины. */
const LABEL = 0.26;
const SAMPLES = 90;

/** Время в долях ширины. После `knee` масштаб другой: там только ожидание. */
export interface Scale {
  start: number;
  knee: number;
  end: number;
  kneeAt: number;
}

export interface Thread {
  agent: Agent;
  from: number;
  to: number;
  live: boolean;
  lane: number;
  /** Плотность работы от 0 до 1, равномерно от `from` до `to`. */
  load: number[];
}

const WEIGHT: Record<Step["kind"], number> = { edit: 1, run: 1, read: 0.75, other: 0.6, think: 0.45, wait: 0 };

const endOf = (step: Step, now: number) => step.until ?? (step.kind === "wait" ? step.at : now);

export function scaleOf(agents: Agent[], now: number, live: boolean): Scale {
  const starts = agents.map((a) => Math.min(a.startedAt, a.steps[0]?.at ?? a.startedAt));
  const ends = agents.flatMap((a) => [
    a.endedAt ?? a.startedAt,
    ...a.steps.map((s) => endOf(s, live && a.endedAt === null ? now : s.at)),
  ]);
  const last = Math.min(now, Math.max(...ends));
  const end = live ? now : last;
  const start = Math.min(Math.max(Math.min(...starts), last - WINDOW), last - MIN);
  const long = end - last > TAIL * (end - start);
  return { start, knee: long ? last : end, end, kneeAt: long ? 1 - TAIL : 1 };
}

export function toX({ start, knee, end, kneeAt }: Scale, time: number): number {
  if (time <= start) return 0;
  if (time >= end) return 1;
  return time <= knee
    ? ((time - start) / (knee - start)) * kneeAt
    : kneeAt + ((time - knee) / (end - knee)) * (1 - kneeAt);
}

export function toTime({ start, knee, end, kneeAt }: Scale, x: number): number {
  return x <= kneeAt ? start + (x / kneeAt) * (knee - start) : knee + ((x - kneeAt) / (1 - kneeAt)) * (end - knee);
}

/** Сколько работы было вокруг момента `time`: длинные шаги дают полноту, частые короткие тоже. */
export function loadAt(steps: Step[], time: number, reach: number, now: number): number {
  let sum = 0;
  for (const step of steps) {
    const overlap = Math.min(endOf(step, now), time + reach) - Math.max(step.at, time - reach);
    if (overlap < 0) continue;
    sum += WEIGHT[step.kind] * (0.22 + 0.55 * (overlap / (2 * reach)));
  }
  return Math.min(1, sum);
}

/**
 * Полоса для каждой нити, 0 у главного агента. Начавшийся позже идёт ближе к главной нити,
 * поэтому его ответвление не пересекает подписи начавшихся раньше.
 */
export function lanes(spans: { from: number; to: number }[]): number[] {
  const result = spans.map(() => 0);
  for (let i = spans.length - 1; i > 0; i--) {
    result[i] = 1;
    for (let j = i + 1; j < spans.length; j++) {
      if (footprint(spans[j]!).from < footprint(spans[i]!).to) result[i] = Math.max(result[i]!, result[j]! + 1);
    }
  }
  return result;
}

/** Место нити вместе с подписью: у правого края подпись прижата к нему. */
export function footprint({ from, to }: { from: number; to: number }) {
  return labelLeft(from) ? { from, to: Math.max(to, from + LABEL) } : { from: 1 - LABEL, to: 1 };
}

/** Подпись начинается от ответвления, если справа от него хватает места. */
export const labelLeft = (from: number) => from + LABEL <= 1;

export function threadsOf(agents: Agent[], now: number, live: boolean) {
  const scale = scaleOf(agents, now, live);
  const [main, ...others] = agents;
  const seen = others.filter((a) => (a.endedAt ?? now) > scale.start).sort((a, b) => a.startedAt - b.startedAt);
  const shown = main ? [main, ...seen.slice(-MAX_AGENTS)] : [];
  const spans = shown.map((agent, at) => {
    const running = live && agent.endedAt === null;
    let to = running || !at ? 1 : toX(scale, agent.endedAt ?? scale.end);
    let from = at ? toX(scale, agent.startedAt) : 0;
    // Самые короткие нити чуть шире настоящих, иначе их не видно.
    if (to - from < 0.06) {
      from = Math.min(from, 0.94);
      to = Math.max(to, from + 0.06);
    }
    return { from, to, live: running };
  });
  const lane = lanes(spans);
  const threads = shown.map((agent, at): Thread => {
    const { from, to, live: running } = spans[at]!;
    const load = Array.from({ length: SAMPLES + 1 }, (_, k) => {
      const time = toTime(scale, from + ((to - from) * k) / SAMPLES);
      return loadAt(agent.steps, time, (scale.knee - scale.start) / 60, running ? now : (agent.endedAt ?? scale.end));
    });
    return { agent, from, to, live: running, lane: lane[at]!, load };
  });
  return { scale, threads, earlier: agents.length - shown.length };
}

/** Шаг, который шёл в этот момент, или последний перед ним. */
export const stepAt = (steps: Step[], time: number) => steps.findLast((s) => s.at <= time) ?? steps[0] ?? null;
