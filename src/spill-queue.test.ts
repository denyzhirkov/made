import assert from "node:assert/strict";
import { test } from "node:test";
import type { Activity, Card } from "./api.ts";
import { flow } from "./pour.ts";
import { choose, pending } from "./spill-queue.ts";

const card = (id: string, project: string, since: number, more: Partial<Card> = {}): Card => ({
  id, shortId: id, project, projectPath: `/x/${project}`, name: id, kind: "background", alive: true, startedAt: 0, since,
  group: "waiting", phase: { kind: "waiting", reason: "answer" }, ...more,
});
const asks = (...ids: string[]): Activity => ({
  agents: [], tasks: [], files: [], summary: null,
  asks: ids.map((id) => ({ id, kind: "permission", agentId: "main", tool: "Bash", title: id, detail: "ls", at: 0 })),
});
const list = pending({
  cards: [card("new", "b", 900), card("old", "a", 100), card("dead", "c", 0, { alive: false })],
  activity: { new: asks("b1"), old: asks("a1", "a2"), dead: asks("c1") },
});
const pick = (more: Partial<Parameters<typeof choose>[1]> = {}, from = list) =>
  choose(from, { shown: null, dismissed: new Set(), peek: null, writing: false, ...more })?.ask.id ?? null;

test("запросы идут как у героя: кто ждёт дольше, тот первый, брошенные не в счёт", () => {
  assert.deepEqual(list.map((p) => p.ask.id), ["a1", "a2", "b1"]);
  assert.equal(pick(), "a1");
});

test("показанный запрос не уступает место более срочному, пока открыт", () => {
  assert.equal(pick({ shown: "b1" }), "b1");
  assert.equal(pick({ shown: "b1" }, list.slice(0, 2)), "a1");
});

test("убранный запрос возвращается только по наведению на свою каплю", () => {
  assert.equal(pick({ shown: "a1", dismissed: new Set(["a1"]) }), "a2");
  const dismissed = new Set(["a1", "a2", "b1"]);
  assert.equal(pick({ shown: "a1", dismissed }), null);
  assert.equal(pick({ dismissed, peek: "/x/b" }), "b1");
  assert.equal(pick({ shown: "b1", dismissed, peek: "/x/b" }), "b1");
  assert.equal(pick({ shown: "b1", dismissed }), null);
});

test("новый запрос выливается сам, но не вместо того, на который человек смотрит или отвечает", () => {
  const dismissed = new Set(["a1", "a2"]);
  assert.equal(pick({ dismissed }), "b1");
  assert.equal(pick({ shown: "a1", dismissed, peek: "/x/a" }), "a1");
  assert.equal(pick({ shown: "a1", dismissed, writing: true }), "a1");
});

test("карточка начинается в капле, заканчивается ровно на своём месте и не выходит за окно", () => {
  const [start, end] = [flow(0, 30, 200), flow(1, 30, 200)];
  assert.ok(Math.abs(start.bead[1] - 26) < 1 && start.box[3] - start.box[1] < 12);
  assert.deepEqual(end.box.map(Math.round), [0, 64, 438, 264]);
  assert.ok(end.strand[0] < 0);
  for (let p = 0; p <= 1; p += 0.01) {
    const { box } = flow(p, 30, 200);
    assert.ok(box[0] >= 0 && box[2] <= 438 && box[3] <= 264.001, `${p}: ${box}`);
  }
});
