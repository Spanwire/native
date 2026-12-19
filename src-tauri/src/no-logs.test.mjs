// The app logs nothing (Spanwire/spanwire#320): a local station's data, what its door says and what the page sends it, must not end up in
// a log. So no log crate or plugin, no print outside the acceptance build's reports, and no console in the bridge.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";

const src = new URL("./", import.meta.url);
const read = (name) => readFileSync(new URL(name, src), "utf8");
const rust = readdirSync(src).filter((f) => f.endsWith(".rs"));

/** The lines of `text` that match `pattern`, as "file:line: text". */
function hits(file, text, pattern) {
  return text
    .split("\n")
    .map((line, i) => ({ line, at: `${file}:${i + 1}` }))
    .filter(({ line }) => pattern.test(line) && !line.trim().startsWith("//"))
    .map(({ line, at }) => `${at}: ${line.trim()}`);
}

test("the app takes in no log crate or plugin", () => {
  const cargo = readFileSync(new URL("../Cargo.toml", src), "utf8");
  assert.deepEqual(hits("Cargo.toml", cargo, /^\s*(log|tracing\S*|env_logger|simplelog|fern|tauri-plugin-log)\s*=/), []);
});

test("the Rust code prints nothing but the acceptance build's reports", () => {
  const prints = rust.flatMap((f) => hits(f, read(f), /\b(e?print(ln)?!|dbg!|log::|tracing::)/));
  assert.ok(rust.includes("main.rs"));
  assert.deepEqual(
    prints.filter((p) => !/println!\("ACCEPTANCE /.test(p)),
    [],
  );
});

test("the bridge writes nothing to the console", () => {
  assert.deepEqual(hits("bridge.js", read("bridge.js"), /\bconsole\./), []);
});
