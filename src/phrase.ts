import type { Card } from "./api.ts";
import { age } from "./format.ts";
import { strings } from "./strings.ts";

/** Состояние и время одной фразой: капля рядом ничего не сообщает без неё. */
export function phrase(card: Card, now: number): string {
  const time = age(card, now);
  const { kind } = card.phase;
  if (card.phase.kind === "waiting") {
    const need = strings.needs[card.phase.reason];
    if (!card.alive) return `${strings.waited} ${need}, ${strings.noProcess}`;
    return joined(`${strings.waits} ${need}`, card, time);
  }
  if (kind === "working") return joined(strings.phases.working, card, time);
  const state = kind === "idle" && card.group === "review" ? strings.turnFinished : strings.phases[kind as Exclude<typeof kind, "waiting">];
  if (kind === "idle" && card.group !== "review") return card.kind === "interactive" ? strings.terminal : state;
  return card.since === null ? state : `${state} ${time} ${strings.ago}`;
}

/** Без начала состояния `age` говорит о возрасте сессии, это отдельная мысль. */
const joined = (state: string, card: Card, time: string) => (time ? `${state}${card.since === null ? "," : ""} ${time}` : state);
