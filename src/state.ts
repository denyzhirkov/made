import type { Card, Project, Provider, Snapshot } from "./api.ts";

/** Ждёт человека прямо сейчас. Без процесса ждать некому: такая сессия, скорее всего, брошена. */
export const isAsking = (card: Card) => card.group === "waiting" && card.alive;

/** Следующая ждущая сессия по кругу. `null`, если кроме текущей никто не ждёт. */
export function nextAsking(cards: Card[], currentId: string | null): Card | null {
  const at = cards.findIndex((c) => c.id === currentId);
  const rest = [...cards.slice(at + 1), ...cards.slice(0, Math.max(at, 0))];
  return rest.find(isAsking) ?? null;
}

/** Куда перевести фокус, если строка с ним исчезла: на соседнюю, сначала вниз. */
export function survivor(before: string[], after: string[], lost: string): string | null {
  const at = before.indexOf(lost);
  const alive = (id: string) => after.includes(id);
  return before.slice(at + 1).find(alive) ?? before.slice(0, Math.max(at, 0)).reverse().find(alive) ?? null;
}

/**
 * Папке начали доверять: в ней открылась новая сессия терминала. До согласия и при отказе её нет.
 * Прежние сессии не в счёт, иначе задача отправлялась бы снова и снова.
 */
export const gainedTrust = (cards: Card[], before: Card[], path: string) =>
  cards.some((c) => c.provider === "claude" && c.kind === "interactive" && c.alive && c.projectPath === path && !before.some((b) => b.id === c.id));

export type Headline = "loading" | "unreachable" | "waiting" | "empty" | "nobody" | "nobodyStale";

export function headline({ loaded, error, cards }: Snapshot): Headline {
  if (!loaded) return error ? "unreachable" : "loading";
  if (cards.some(isAsking)) return "waiting";
  // При ошибке нельзя обещать, что никто не ждёт: мы этого не знаем.
  if (error) return "nobodyStale";
  return cards.length ? "nobody" : "empty";
}

/** Законченную можно убрать с экрана. Без процесса, но «работает»: её только что запустили. */
export const canHide = (card: Card) => !card.alive && card.phase.kind !== "working" && card.phase.kind !== "unknown";

export const canStop = (card: Card) =>
  !canHide(card) && card.shortId !== null && (card.alive || card.phase.kind === "waiting" || card.phase.kind === "working");

/** Ответ команды может прийти позже события, которое уже новее него. */
export const isOutdated = (next: Snapshot, current: Snapshot) => next.revision < current.revision;

/** Меняется, когда `/bg` делает из сессии в терминале управляемую: экран нужно построить заново. */
export const identity = (card: Card) => `${card.kind} ${card.shortId}`;

/**
 * Проект для новой задачи. До первого опроса список неполный, поэтому первый попавшийся
 * проект вместо запомненного брать нельзя: задача уйдёт не в тот репозиторий.
 */
export function settleProject(
  chosen: Project | null,
  remembered: string | null,
  { projects, loaded }: Pick<Snapshot, "projects" | "loaded">,
): Project | null {
  return chosen ?? projects.find((p) => p.path === remembered) ?? (loaded ? (projects[0] ?? null) : null);
}

/** Агента могли удалить с этого Mac: тогда первый из оставшихся. */
export const settleProvider = (wanted: Provider, providers: Provider[]): Provider =>
  providers.includes(wanted) ? wanted : (providers[0] ?? wanted);

export type Direction = "left" | "right" | "up" | "down";

/** Ближайший по направлению. Вверх и вниз сначала важен ряд, потом сдвиг по горизонтали. */
export function neighbor(at: DOMRect, others: DOMRect[], direction: Direction): number {
  const x = (r: DOMRect) => r.left + r.width / 2;
  const y = (r: DOMRect) => r.top + r.height / 2;
  let best = -1;
  let least = Infinity;
  others.forEach((r, i) => {
    const row = Math.min(r.bottom, at.bottom) > Math.max(r.top, at.top);
    const [dx, dy] = [r.left - at.left, y(r) - y(at)];
    let cost: number;
    if (direction === "left" || direction === "right") {
      const step = direction === "right" ? x(r) - x(at) : x(at) - x(r);
      if (!row || step <= 0) return;
      cost = step;
    } else {
      const step = direction === "down" ? dy : -dy;
      if (row || step <= 0) return;
      cost = step * 1000 + Math.abs(dx);
    }
    if (cost < least) [least, best] = [cost, i];
  });
  return best;
}
