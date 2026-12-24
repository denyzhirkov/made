import type { Ask, Card, Snapshot } from "./api.ts";
import { groupProjects, type ProjectGroup } from "./projects.ts";
import { isAsking } from "./state.ts";

export interface Pending {
  ask: Ask;
  card: Card;
  project: ProjectGroup;
}

/** Открытые запросы в том же порядке, в каком их показывает герой на главной. */
export const pending = (snapshot: Pick<Snapshot, "cards" | "activity">): Pending[] =>
  groupProjects(snapshot).flatMap((project) => project.cards.filter(isAsking).flatMap((card) =>
    (snapshot.activity[card.id]?.asks ?? []).map((ask) => ({ ask, card, project }))));

/** Что показать в карточке. Убранное человеком возвращается, только пока курсор на капле проекта (`peek`). */
export function choose(list: Pending[], { shown, dismissed, peek, writing }: {
  shown: string | null;
  dismissed: ReadonlySet<string>;
  peek: string | null;
  /** Человек набирает свой ответ: из-под рук карточку не забираем. */
  writing: boolean;
}): Pending | null {
  const current = list.find((p) => p.ask.id === shown);
  if (current && (writing || !dismissed.has(current.ask.id) || current.project.path === peek)) return current;
  return list.find((p) => !dismissed.has(p.ask.id)) ?? list.find((p) => p.project.path === peek) ?? null;
}
