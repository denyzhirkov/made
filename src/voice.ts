import type { Voice, VoiceModel } from "./api.ts";

export type Dictation =
  | { kind: "idle" }
  /** Ждём микрофон, в первый раз и ответа человека macOS. `wanted: false`: бросили, но бэкенд ещё не ответил. */
  | { kind: "starting"; wanted: boolean; ended: boolean }
  | { kind: "recording" }
  | { kind: "thinking" };

/** `press`: кнопка или сочетание, `ended`: запись кончилась сама, `settled`: команда бэкенда завершилась. */
export type DictationEvent = "press" | "cancel" | "ended" | "started" | "settled";
/** Что после этого сделать с записью в бэкенде. */
export type DictationEffect = "start" | "stop" | "drop" | null;

export const IDLE: Dictation = { kind: "idle" };

export function step(voice: Dictation, event: DictationEvent): [Dictation, DictationEffect] {
  switch (voice.kind) {
    case "idle":
      return event === "press" ? [{ kind: "starting", wanted: true, ended: false }, "start"] : [voice, null];
    case "starting":
      // Второй `start` не шлём: первый ещё не завершился, и записей стало бы две.
      if (event === "press") return [{ ...voice, wanted: true }, null];
      if (event === "cancel") return [{ ...voice, wanted: false }, null];
      if (event === "ended") return [{ ...voice, ended: true }, null];
      if (event === "settled") return [IDLE, null];
      if (!voice.wanted) return [IDLE, "drop"];
      return voice.ended ? [{ kind: "thinking" }, "stop"] : [{ kind: "recording" }, null];
    case "recording":
      if (event === "press" || event === "ended") return [{ kind: "thinking" }, "stop"];
      return event === "cancel" ? [IDLE, "drop"] : [voice, null];
    case "thinking":
      if (event === "cancel") return [IDLE, "drop"];
      return event === "settled" ? [IDLE, null] : [voice, null];
  }
}

/** Идёт ли для человека диктовка. */
export const isActive = (voice: Dictation) => voice.kind === "starting" ? voice.wanted : voice.kind !== "idle";

export type ModelAction = "choose" | "cancel" | "remove";

/** Что можно сделать с моделью, главное первым. */
export function modelActions({ id, file }: VoiceModel, chosen: Voice["chosen"]): ModelAction[] {
  if (file.kind === "loading") return ["cancel"];
  if (file.kind === "ready") return id === chosen ? ["remove"] : ["choose", "remove"];
  return ["choose"];
}

/** Можно ли уже распознавать, хотя бы не той моделью, что выбрана. */
export const canDictate = (voice: Voice) => voice.models.some((m) => m.file.kind === "ready");

/** Чем закончилось скачивание, если между двумя состояниями оно закончилось. Отмена не итог. */
export function downloadResult(before: Voice, after: Voice): VoiceModel | null {
  const loading = new Set(before.models.filter((m) => m.file.kind === "loading").map((m) => m.id));
  return after.models.find((m) => loading.has(m.id) && (m.file.kind === "ready" || m.file.kind === "failed")) ?? null;
}

export function elapsed(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
}
