import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...args], { cwd, encoding: "utf8", stdio: "pipe" });
const push = (tap, version) => execFileSync("sh", ["scripts/push-cask.sh", tap, version, "abc"], { encoding: "utf8", stdio: "pipe" });

// A tap as the workflow finds it: a bare repository and a clone of it.
function tap(t) {
  const dir = mkdtempSync(join(tmpdir(), "tap-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  git(dir, "init", "-q", "--bare", "-b", "main", "origin.git");
  git(dir, "clone", "-q", "origin.git", "one");
  writeFileSync(join(dir, "one", "README.md"), "tap\n");
  git(join(dir, "one"), "add", ".");
  git(join(dir, "one"), "commit", "-qm", "start");
  git(join(dir, "one"), "push", "-q", "origin", "HEAD:main");
  git(dir, "clone", "-q", "origin.git", "two");
  return { dir, one: join(dir, "one"), two: join(dir, "two"), cask: () => git(join(dir, "origin.git"), "show", "main:Casks/spanwire.rb") };
}

test("the cask reaches the tap although another release pushed to it meanwhile", (t) => {
  const { one, two, cask } = tap(t);
  mkdirSync(join(two, "Casks"));
  writeFileSync(join(two, "Casks", "station.rb"), "station\n");
  git(two, "add", ".");
  git(two, "commit", "-qm", "station");
  git(two, "push", "-q", "origin", "HEAD:main");
  push(one, "0.1.0");
  assert.match(cask(), /version "0.1.0"/);
});

test("an older version never replaces a newer cask", (t) => {
  const { one, two, cask } = tap(t);
  push(one, "0.10.0");
  assert.match(push(two, "0.9.0"), /newer/);
  assert.match(cask(), /version "0.10.0"/);
});

test("the same release again changes nothing", (t) => {
  const { one, cask } = tap(t);
  push(one, "0.1.0");
  push(one, "0.1.0");
  assert.match(cask(), /version "0.1.0"/);
});
