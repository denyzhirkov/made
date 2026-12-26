import assert from "node:assert/strict";
import { test } from "node:test";
import type { Activity, Card, Snapshot } from "./api.ts";
import { askerName, arrangeHome, groupProjects, subject, toneOf } from "./projects.ts";

const card = (id: string, projectPath: string, group: Card["group"], more: Partial<Card> = {}): Card => ({
  id, provider: "claude", shortId: id, project: projectPath.split("/").at(-1)!, projectPath, name: `задача ${id}`, kind: "background",
  alive: true, startedAt: 0, since: 0, group,
  phase: group === "waiting" ? { kind: "waiting", reason: "answer" } : { kind: group === "working" ? "working" : group === "review" ? "done" : "idle" },
  ...more,
});
const activity = (more: Partial<Activity> = {}): Activity => ({ agents: [], tasks: [], files: [], summary: null, asks: [], ...more });
const names = (list: { name: string }[]) => list.map((p) => p.name);

test("сессии одного проекта собираются в одну каплю по самой срочной", () => {
  const [p, ...rest] = groupProjects({
    cards: [card("a", "/x/one", "calm"), card("b", "/x/one", "working"), card("c", "/x/one", "waiting")], activity: {},
  });
  assert.equal(rest.length, 0);
  assert.deepEqual(p!.cards.map((c) => c.id), ["c", "b", "a"]);
  assert.equal(p!.tone, "hot");
});

test("капля живая, пока в проекте работает хоть одна сессия", () => {
  const tone = (...groups: Card["group"][]) => groupProjects({ cards: groups.map((g, i) => card(`${i}`, "/x/one", g)), activity: {} })[0]!.tone;
  assert.equal(tone("review", "working"), "work");
  assert.equal(tone("waiting", "working"), "hot");
  assert.equal(tone("review", "calm"), "ok");
  const failed = card("f", "/x/one", "review", { phase: { kind: "failed" } });
  assert.equal(groupProjects({ cards: [failed, card("w", "/x/one", "working")], activity: {} })[0]!.tone, "bad");
});

test("герой — тот, кто ждёт дольше, и новый запрос его не сдвигает", () => {
  const cards = [card("new", "/x/new", "waiting", { since: 900 }), card("old", "/x/old", "waiting", { since: 100 }),
    card("unknown", "/x/unknown", "waiting", { since: null })];
  const { hero, field } = arrangeHome(groupProjects({ cards, activity: {} }));
  assert.equal(hero?.name, "old");
  assert.deepEqual(names(field), ["new", "unknown"]);
});

test("брошенная ждущая сессия не герой и лежит среди тихих", () => {
  const cards = [card("dead", "/x/dead", "waiting", { alive: false }), card("w", "/x/w", "working"), card("r", "/x/r", "review")];
  const { hero, field, rest } = arrangeHome(groupProjects({ cards, activity: {} }));
  assert.equal(hero, null);
  assert.deepEqual(names(field), ["r", "w"]);
  assert.deepEqual(names(rest), ["dead"]);
  assert.equal(toneOf(cards[0]!), "idle");
});

test("одинаковые имена проектов различает папка", () => {
  const cards = [card("a", "/work/api", "working"), card("b", "/home/api", "working"), card("c", "/home/web", "working")];
  assert.deepEqual(names(groupProjects({ cards, activity: {} })).sort(), ["home/api", "web", "work/api"]);
});

test("живые субагенты считаются только у живой занятой сессии", () => {
  const agent = (id: string, endedAt: number | null) => ({ id, name: id, startedAt: 0, endedAt, steps: [] });
  const busy = activity({ agents: [agent("main", null), agent("a", null), agent("b", 5)] });
  const live = (c: Card) => groupProjects({ cards: [c], activity: { [c.id]: busy } })[0]!.live;
  assert.equal(live(card("a", "/a", "working")), 1);
  assert.equal(live(card("a", "/a", "review")), 0);
  assert.equal(live(card("a", "/a", "working", { alive: false })), 0);
});

test("без хуков видно только имя, шаги не придумываются", () => {
  const c = card("a", "/a", "working");
  assert.equal(subject(c, undefined), "задача a");
  assert.equal(subject(c, activity()), "задача a");
  const steps = [{ kind: "edit", text: "Правит a.ts", at: 1, until: null }] as const;
  assert.equal(subject(c, activity({ agents: [{ id: "main", name: "Главный", startedAt: 0, endedAt: null, steps: [...steps] }] })), "Правит a.ts");
});

test("спросившего субагента называем, главного нет", () => {
  const agent = (id: string, name: string) => ({ id, name, startedAt: 0, endedAt: null, steps: [] });
  const a = activity({ agents: [agent("main", "Главный"), agent("s1", "Тесты")] });
  assert.equal(askerName(a, "main"), null);
  assert.equal(askerName(a, "s1"), "Тесты");
  assert.equal(askerName(a, "s2"), "субагент");
  assert.equal(askerName(undefined, "s1"), null);
});
