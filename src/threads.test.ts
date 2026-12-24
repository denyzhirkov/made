import assert from "node:assert/strict";
import { test } from "node:test";
import type { Agent, Step } from "./api.ts";
import { footprint, lanes, loadAt, scaleOf, stepAt, threadsOf, toTime, toX } from "./threads.ts";

const MIN = 60_000;
const step = (at: number, until: number | null, kind: Step["kind"] = "run"): Step => ({ kind, text: `${kind} ${at}`, at, until });
const agent = (id: string, startedAt: number, endedAt: number | null, steps: Step[] = []): Agent => ({ id, name: id, startedAt, endedAt, steps });

test("нити одной полосы не накладываются вместе с подписями", () => {
  let seed = 7;
  const random = () => (seed = (seed * 16807) % 2147483647) / 2147483647;
  for (let round = 0; round < 300; round++) {
    const spans = [{ from: 0, to: 1 }, ...Array.from({ length: 1 + Math.floor(random() * 10) }, () => {
      const from = random() * 0.94;
      return { from, to: Math.min(1, from + 0.06 + random() * 0.5) };
    }).sort((a, b) => a.from - b.from)];
    const lane = lanes(spans);
    assert.equal(lane.filter((l) => l === 0).length, 1);
    for (let i = 1; i < spans.length; i++) {
      for (let j = i + 1; j < spans.length; j++) {
        if (lane[i] === lane[j]) assert.ok(footprint(spans[j]!).from >= footprint(spans[i]!).to);
      }
    }
  }
});

test("последовательные агенты делят полосу, одновременные нет", () => {
  assert.deepEqual(lanes([{ from: 0, to: 1 }, { from: 0.1, to: 0.32 }, { from: 0.42, to: 0.62 }, { from: 0.7, to: 1 }]), [0, 1, 1, 1]);
  assert.deepEqual(lanes([{ from: 0, to: 1 }, { from: 0.3, to: 1 }, { from: 0.6, to: 1 }]), [0, 2, 1]);
});

test("долгое ожидание сжимается, а время по шкале остаётся настоящим", () => {
  const now = 200 * MIN;
  const main = agent("main", 0, null, [step(0, 10 * MIN), step(10 * MIN, null, "wait")]);
  const scale = scaleOf([main], now, true);
  assert.ok(Math.abs(toX(scale, 10 * MIN) - 0.82) < 1e-9);
  assert.equal(toX(scale, now), 1);
  for (const x of [0, 0.3, 0.82, 0.9, 1]) assert.ok(Math.abs(toX(scale, toTime(scale, x)) - x) < 1e-9);
});

test("законченная сессия кончается последним шагом, а не текущим временем", () => {
  const scale = scaleOf([agent("main", 0, 20 * MIN, [step(0, 20 * MIN)])], 500 * MIN, false);
  assert.equal(scale.end, 20 * MIN);
});

test("толщина растёт с работой и пропадает в ожидании", () => {
  const busy = Array.from({ length: 6 }, (_, i) => step(i * 1000, i * 1000 + 900));
  assert.ok(loadAt(busy, 3000, 2000, 6000) > loadAt([busy[0]!], 3000, 2000, 6000));
  assert.equal(loadAt([step(0, null, "wait")], 5000, 1000, 9000), 0);
  assert.equal(loadAt([step(0, 1000)], 60_000, 1000, 90_000), 0);
});

test("агенты, закончившие до начала шкалы, не рисуются, но сосчитаны", () => {
  const now = 100 * MIN;
  const { threads, earlier } = threadsOf([agent("main", 0, null, [step(99 * MIN, null)]), agent("old", 0, 5 * MIN), agent("new", 90 * MIN, null)], now, true);
  assert.deepEqual(threads.map((t) => t.agent.id), ["main", "new"]);
  assert.equal(earlier, 1);
  assert.equal(threads[1]!.to, 1);
});

test("stepAt находит шаг в этот момент или последний до него", () => {
  const steps = [step(0, 10), step(20, 30)];
  assert.equal(stepAt(steps, 25)?.at, 20);
  assert.equal(stepAt(steps, 15)?.at, 0);
  assert.equal(stepAt([], 15), null);
});
