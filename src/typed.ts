/** Для строки ввода агента: одна строка и ни одного управляющего символа. */
export const oneLine = (text: string) => text.replace(/[\s\p{Cc}]+/gu, " ").trim();

/** Вставку длиннее 800 символов Claude Code прячет за «[Pasted text #1]», и прочитать её перед отправкой нельзя. */
const PIECE = 400;

/** Делит на куски, которые агент покажет целиком. Пробел внутри пути экранирован, там не режем. */
export function pieces(text: string): string[] {
  const out: string[] = [];
  for (const word of text.split(/(?<!\\) /)) {
    const last = out.at(-1);
    if (last !== undefined && last.length + word.length < PIECE) out[out.length - 1] = `${last}${word} `;
    else out.push(`${word} `);
  }
  return out;
}

/** Управляющий символ в имени не вставить: без него это был бы уже другой путь. */
export const isTypable = (path: string) => !/\p{Cc}/u.test(path);

/** Путь так, как его вставляет Терминал macOS, когда файл перетаскивают на него. */
export const escapePath = (path: string) => path.replace(/[ !"#$&'()*;<>?[\\\]^`{|}~]/g, "\\$&");
