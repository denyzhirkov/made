import assert from "node:assert/strict";
import { test } from "node:test";
import type { Card, Project, Snapshot } from "./api.ts";
import { canReply, headline, isOutdated, neighbor, nextAsking, settleProject, settleProvider, survivor } from "./state.ts";

const card = (id: string, group: Card["group"], alive = true) => ({ id, group, alive }) as Card;

test("nextAsking идёт по кругу и пропускает брошенных и текущую", () => {
  const cards = [card("a", "waiting"), card("b", "waiting", false), card("c", "waiting"), card("d", "calm")];
  assert.equal(nextAsking(cards, null)?.id, "a");
  assert.equal(nextAsking(cards, "a")?.id, "c");
  assert.equal(nextAsking(cards, "c")?.id, "a");
  assert.equal(nextAsking(cards.slice(0, 2), "a"), null);
});

test("survivor выбирает соседа снизу, потом сверху", () => {
  assert.equal(survivor(["a", "b", "c"], ["a", "c"], "b"), "c");
  assert.equal(survivor(["a", "b", "c"], ["a", "b"], "c"), "b");
  assert.equal(survivor(["a"], [], "a"), null);
});

test("headline не обещает спокойствия на устаревших данных", () => {
  const snapshot = (s: Partial<Snapshot>): Snapshot => ({
    revision: 1, loaded: true, cards: [card("a", "calm")], settings: { handoverMinutes: 3 }, activity: {}, projects: [], providers: ["claude"], error: null, claudePath: null, ...s,
  });
  assert.equal(headline(snapshot({})), "nobody");
  assert.equal(headline(snapshot({ error: "x" })), "nobodyStale");
  assert.equal(headline(snapshot({ loaded: false })), "loading");
  assert.equal(headline(snapshot({ loaded: false, error: "x" })), "unreachable");
  assert.equal(headline(snapshot({ cards: [] })), "empty");
  assert.equal(headline(snapshot({ cards: [card("a", "waiting", false)] })), "nobody");
  assert.equal(headline(snapshot({ cards: [card("a", "waiting")], error: "x" })), "waiting");
});

test("settleProject ждёт первого опроса и не трогает выбор человека", () => {
  const [a, b, c] = ["/a", "/b", "/c"].map((path): Project => ({ path, name: path, saved: false, provider: "claude" }));
  assert.equal(settleProject(null, "/b", { projects: [a], loaded: false }), null);
  assert.equal(settleProject(null, "/b", { projects: [a, b], loaded: true }), b);
  assert.equal(settleProject(null, "/b", { projects: [a, b], loaded: false }), b);
  assert.equal(settleProject(null, "/b", { projects: [a], loaded: true }), a);
  assert.equal(settleProject(c, "/b", { projects: [a, b], loaded: true }), c);
  assert.equal(settleProject(null, null, { projects: [], loaded: true }), null);
});

test("settleProvider заменяет только удалённого агента", () => {
  assert.equal(settleProvider("codex", ["claude", "codex"]), "codex");
  assert.equal(settleProvider("codex", ["claude"]), "claude");
  assert.equal(settleProvider("codex", []), "codex");
});

test("isOutdated отбрасывает только более старые снимки", () => {
  const at = (revision: number) => ({ revision }) as Snapshot;
  assert.equal(isOutdated(at(1), at(2)), true);
  assert.equal(isOutdated(at(2), at(2)), false);
  assert.equal(isOutdated(at(3), at(2)), false);
});

test("canReply отказывает только открытому запросу живой сессии и интерактивным", () => {
  const of = (phase: Card["phase"], alive = true, kind: Card["kind"] = "background") => canReply({ phase, alive, kind } as Card);
  for (const reason of ["permission", "answer", "dialog"] as const) {
    assert.equal(of({ kind: "waiting", reason }), false);
    assert.equal(of({ kind: "waiting", reason }, false), true);
  }
  assert.equal(of({ kind: "waiting", reason: "unspecified" }), true);
  for (const kind of ["working", "done", "failed", "stopped", "idle", "unknown"] as const) assert.equal(of({ kind }), true);
  assert.equal(of({ kind: "idle" }, true, "interactive"), false);
});

test("neighbor ходит по сетке, а не по списку", () => {
  const box = (left: number, top: number) => ({ left, top, width: 80, height: 40, right: left + 80, bottom: top + 40 }) as DOMRect;
  const grid = [box(0, 0), box(100, 0), box(0, 100), box(100, 100)];
  const from = (at: number, direction: Parameters<typeof neighbor>[2]) => neighbor(grid[at]!, grid, direction);
  assert.equal(from(0, "right"), 1);
  assert.equal(from(1, "down"), 3);
  assert.equal(from(3, "up"), 1);
  assert.equal(from(1, "right"), -1);
  assert.equal(from(2, "down"), -1);
});
