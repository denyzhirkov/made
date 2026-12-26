import type { Activity, Ask, Card, Snapshot } from "./api.ts";
import { isAsking } from "./state.ts";
import { strings } from "./strings.ts";

/** Материал капли. `hot` только там, где нужен человек. */
export type Tone = "hot" | "work" | "ok" | "bad" | "idle";

export interface ProjectGroup {
  path: string;
  name: string;
  /** По срочности, самая срочная первой. */
  cards: Card[];
  lead: Card;
  tone: Tone;
  /** Сколько субагентов работает сейчас. */
  live: number;
}

export function toneOf(card: Card): Tone {
  if (isAsking(card)) return "hot";
  if (card.phase.kind === "failed") return "bad";
  if (card.group === "working") return "work";
  return card.group === "review" ? "ok" : "idle";
}

const rank = (card: Card) => (isAsking(card) ? 0 : { review: 1, working: 2, waiting: 3, calm: 4 }[card.group]);

/** Среди ждущих первым идёт тот, кто ждёт дольше: новый запрос не сдвигает прежний из-под курсора. */
function byUrgency(a: Card, b: Card): number {
  if (rank(a) !== rank(b)) return rank(a) - rank(b);
  if (isAsking(a)) return (a.since ?? Infinity) - (b.since ?? Infinity) || 0;
  return (b.since ?? b.startedAt ?? 0) - (a.since ?? a.startedAt ?? 0);
}

export const liveAgents = (card: Card, activity: Activity | undefined) =>
  card.alive && (card.group === "working" || isAsking(card))
    ? (activity?.agents.slice(1).filter((a) => a.endedAt === null).length ?? 0)
    : 0;

export function groupProjects({ cards, activity }: Pick<Snapshot, "cards" | "activity">): ProjectGroup[] {
  const byPath = new Map<string, Card[]>();
  for (const card of cards) {
    const list = byPath.get(card.projectPath);
    if (list) list.push(card);
    else byPath.set(card.projectPath, [card]);
  }
  const names = new Map<string, number>();
  for (const [first] of byPath.values()) names.set(first!.project, (names.get(first!.project) ?? 0) + 1);
  return [...byPath].map(([path, list]) => {
    const sorted = list.toSorted(byUrgency);
    const lead = sorted[0]!;
    // Одинаковые имена различает папка, в которой лежит проект.
    const name = names.get(lead.project)! > 1 ? path.split("/").slice(-2).join("/") : lead.project;
    return {
      path,
      name,
      cards: sorted,
      lead,
      // Готовое ждёт взгляда, но, пока в проекте кто-то работает, капля живая.
      tone: toneOf(lead) === "ok" && list.some((c) => toneOf(c) === "work") ? "work" : toneOf(lead),
      live: list.reduce((sum, card) => sum + liveAgents(card, activity[card.id]), 0),
    };
  }).sort((a, b) => byUrgency(a.lead, b.lead));
}

/** Герой, поле живых проектов и ряд тихих. */
export function arrangeHome(projects: ProjectGroup[]) {
  const active = projects.filter((p) => rank(p.lead) < 3);
  const hero = active[0] && isAsking(active[0].lead) ? active[0] : null;
  return { hero, field: hero ? active.slice(1) : active, rest: projects.filter((p) => rank(p.lead) >= 3) };
}

export const askTitle = (ask: Ask) => (ask.kind === "permission" ? ask.title : (ask.questions[0]?.text ?? ""));

/** Кто спрашивает. Главного не называем: он и есть сессия. */
export function askerName(activity: Activity | undefined, agentId: string): string | null {
  const [main, ...rest] = activity?.agents ?? [];
  if (!main || main.id === agentId) return null;
  return rest.find((a) => a.id === agentId)?.name || strings.someAgent;
}

/** Как назвать сессию там, где её карточки уже нет. */
export const placeOf = (project: ProjectGroup, card: Card) =>
  project.cards.length > 1 ? `${project.name}, «${card.name || strings.untitled}»` : project.name;

/** Чем занята сессия, только из того, что известно. */
export function subject(card: Card, activity: Activity | undefined): string {
  const ask = activity?.asks[0];
  if (isAsking(card)) return (ask && askTitle(ask)) || card.name;
  if (card.group === "working") return activity?.agents[0]?.steps.at(-1)?.text || card.name;
  return (card.group === "review" && activity?.summary) || card.name;
}
