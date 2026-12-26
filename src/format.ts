import { language, strings } from "./strings.ts";

export function duration(ms: number): string {
  const { s, m, h, d } = strings.units;
  const sec = Math.max(0, Math.floor(ms / 1000));
  if (sec < 60) return `${sec} ${s}`;
  const min = Math.floor(sec / 60);
  if (min < 60) return `${min} ${m}`;
  const hours = Math.floor(min / 60);
  if (hours < 24) return min % 60 ? `${hours} ${h} ${min % 60} ${m}` : `${hours} ${h}`;
  return `${Math.floor(hours / 24)} ${d}`;
}

/** Время в текущем состоянии. Если его начало неизвестно, честно показываем возраст сессии. */
export function age(card: { since: number | null; startedAt: number | null }, now: number): string {
  if (card.since !== null) return duration(now - card.since);
  if (card.startedAt !== null) return strings.startedAgo(duration(now - card.startedAt));
  return "";
}

const forms = new Intl.PluralRules(language);
export function plural(n: number, [one, few, many]: [string, string, string]): string {
  const form = forms.select(n);
  return `${n} ${form === "one" ? one : form === "few" ? few : many}`;
}

/** Домашняя папка в начале пути ничего не сообщает. */
export const tilde = (path: string) => path.replace(/^\/Users\/[^/]+(?=\/|$)/, "~");

export const clock = (time: number) =>
  new Date(time).toLocaleTimeString(language, { hour: "2-digit", minute: "2-digit" });

// Управляющие, нулевой ширины, меняющие направление и пустые на вид символы, кроме перевода строки и табуляции.
const UNSEEN =
  /[\u0000-\u0008\u000b-\u001f\u007f-\u00a0\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180b-\u180f\u2000-\u200f\u2028-\u202f\u205f-\u206f\u2800\u3000\u3164\ufe00-\ufe0f\ufeff\uffa0\ufff0-\ufffb]|[\u{e0000}-\u{e0fff}]/gu;

/** Описание версии приходит на двух языках: английский, `* * *`, русский. Без разделителя показываем всё. */
export function ownNotes(notes: string, language: "en" | "ru"): string {
  const [en = "", ru] = notes.replaceAll("\r\n", "\n").split("\n\n* * *\n\n");
  return (language === "ru" && ru) || en;
}

/** Команда, за которую человек отвечает, не должна прятать ничего: невидимое показываем кодом. */
export const reveal = (text: string) =>
  text
    .replaceAll("\r\n", "\n")
    .replace(UNSEEN, (c) => `⟨U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}⟩`);
