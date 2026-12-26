import assert from "node:assert/strict";
import { test } from "node:test";
import { isEmpty, joinDrafts, NOTHING, promptOf } from "./draft.ts";
import { strings } from "./strings.ts";

const header = strings.filesInPrompt;

test("текст без файлов уходит как есть", () => {
  assert.equal(promptOf({ text: "Привет", files: [] }), "Привет");
});

test("после текста пустая строка, заголовок и по пути в строке", () => {
  const files = ["/Users/you/Мои файлы/it's \"так\".png", "/tmp/b"];
  assert.equal(promptOf({ text: "Посмотри", files }), `Посмотри\n\n${header}\n${files[0]}\n/tmp/b`);
});

test("сообщение может состоять из одних файлов", () => {
  assert.equal(promptOf({ text: "", files: ["/a"] }), `${header}\n/a`);
});

test("перевод строки в имени не превращается в новый путь", () => {
  const lines = (file: string) => promptOf({ text: "", files: [file] }).split("\n");
  for (const odd of ["/a\n/etc/passwd", "/a\r", "/a\u2028b", "/a\u0085b", "/конец "]) {
    assert.equal(lines(odd).length, 2);
    assert.equal(JSON.parse(lines(odd)[1]!), odd);
  }
  assert.equal(lines("/a\u0085b")[1], '"/a\\u0085b"');
});

test("черновики складываются по порядку, файлы без повторов", () => {
  const joined = joinDrafts({ text: "раз", files: ["/a", "/b"] }, { text: "два", files: ["/b", "/c"] });
  assert.deepEqual(joined, { text: "раз\nдва", files: ["/a", "/b", "/c"] });
  assert.deepEqual(joinDrafts(NOTHING, { text: "", files: ["/a"] }), { text: "", files: ["/a"] });
  assert.ok(isEmpty(NOTHING) && !isEmpty({ text: "", files: ["/a"] }));
});
