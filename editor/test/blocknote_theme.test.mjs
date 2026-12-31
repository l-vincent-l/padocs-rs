// Every BlockNote variable our theme sets (editor/blocknote.css) must be one
// that BlockNote defines: an unknown custom property is silently ignored.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ours = fs.readFileSync(path.resolve(__dirname, "../blocknote.css"), "utf8");
const theirs = fs.readFileSync(
  path.resolve(__dirname, "../node_modules/@blocknote/react/src/editor/theme.css"),
  "utf8",
);

const defined = (css) => new Set([...css.matchAll(/(--bn-[\w-]+)\s*:/g)].map((m) => m[1]));

test("the editor theme only sets variables BlockNote defines", () => {
  const known = defined(theirs);
  const set = [...defined(ours)];

  assert.ok(set.length > 0, "no BlockNote variable found in editor/blocknote.css");
  assert.deepEqual(
    set.filter((name) => !known.has(name)),
    [],
    "unknown to BlockNote (renamed in an upgrade?)",
  );
});

test("the editor background follows the page's theme", () => {
  assert.match(ours, /--bn-background-color-editor:\s*var\(--color-base-100\)/);
});

test("comment thread cards constrain width to 350px", () => {
  assert.match(ours, /\.bn-mantine\s+\.bn-thread[\s\S]*width:\s*min\(350px/);
});
