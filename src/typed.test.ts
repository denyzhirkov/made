import assert from "node:assert/strict";
import { test } from "node:test";
import { escapePath, isTypable, oneLine, pieces } from "./typed.ts";

test("oneLine не оставляет ни переводов строки, ни управляющих символов", () => {
  assert.equal(oneLine("  раз\r\n\tдва\u2028три  "), "раз два три");
  assert.equal(oneLine("раз\x1b[201~\rrm -rf\x9b\x00"), "раз [201~ rm -rf");
  assert.equal(oneLine("\n\x1b "), "");
});

test("escapePath ставит черту перед всем, что понял бы сам терминал", () => {
  assert.equal(escapePath("/Мои файлы/it's (1) & $x.png"), "/Мои\\ файлы/it\\'s\\ \\(1\\)\\ \\&\\ \\$x.png");
  assert.equal(escapePath("/a/com~apple/b\\c[1]"), "/a/com\\~apple/b\\\\c\\[1\\]");
  assert.equal(escapePath("/a-b_c/d.e,f@2x:g"), "/a-b_c/d.e,f@2x:g");
});

test("pieces режет между словами и путями, ничего не теряя", () => {
  const long = Array.from({ length: 400 }, (_, i) => `слово${i}`).join(" ");
  const parts = pieces(long);
  assert.ok(parts.length > 5 && parts.every((p) => p.length <= 400 && p.endsWith(" ")));
  assert.equal(parts.join(""), `${long} `);
  const path = `/${"a\\ ".repeat(300)}b`;
  assert.deepEqual(pieces(`/x ${path} /y`), ["/x ", `${path} `, "/y "]);
  assert.deepEqual(pieces("раз"), ["раз "]);
});

test("путь с управляющим символом в имени вставлять нельзя", () => {
  assert.ok(isTypable("/a/б в.png"));
  for (const odd of ["/a\nb", "/a\x1b[201~", "/a\x9b"]) assert.ok(!isTypable(odd));
});
