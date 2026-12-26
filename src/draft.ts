import { strings } from "./strings.ts";

/** Сообщение, которое ещё не дошло до агента: текст и полные пути приложенных файлов. */
export interface Draft {
  text: string;
  files: string[];
}

export const NOTHING: Draft = { text: "", files: [] };
export const isEmpty = (draft: Draft) => !draft.text && !draft.files.length;

const joinText = (first: string, second: string) => [first, second].filter(Boolean).join("\n");
export const joinDrafts = (first: Draft, second: Draft): Draft => ({
  text: joinText(first.text, second.text),
  files: [...new Set([...first.files, ...second.files])],
});

export const fileName = (path: string) => path.slice(path.lastIndexOf("/") + 1) || path;

// Путь занимает строку целиком, поэтому пробелы и кавычки в нём однозначны.
// Перевод строки, другие невидимые символы и пробел на конце видно только в записи JSON: она начинается с кавычки, а путь с «/».
const UNCLEAR = /[\p{Cc}\p{Zl}\p{Zp}]|\s$/u;
const HIDDEN = /[\p{Cc}\p{Zl}\p{Zp}]/gu;
const line = (path: string) => (UNCLEAR.test(path)
  ? JSON.stringify(path).replace(HIDDEN, (c) => `\\u${c.charCodeAt(0).toString(16).padStart(4, "0")}`)
  : path);

/** Текст, который получит агент. Файлы он откроет сам по их путям. */
export function promptOf({ text, files }: Draft): string {
  if (!files.length) return text;
  const list = [strings.filesInPrompt, ...files.map(line)].join("\n");
  return text ? `${text}\n\n${list}` : list;
}
