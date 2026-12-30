import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdtempSync, mkdirSync, readFileSync, readdirSync, writeFileSync, rmSync, chmodSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const git = (cwd, ...args) =>
  execFileSync("git", ["-c", "user.name=t", "-c", "user.email=t@t", ...args], { cwd, encoding: "utf8", stdio: "pipe" }).trim();
const sha = (c) => c.repeat(40);

// gh as the scripts call it: it records every call and answers from the environment.
const fakeGh = `#!/bin/sh
echo "$*" >> "$GH_LOG"
case "$1 $2" in
  "run list")
    case "$*" in
      *"release.yml --status waiting"*) echo "$GH_WAITING" ;;
      *waiting*) ;;
      *) echo 7 ;;
    esac ;;
  "api repos/Spanwire/web/compare/main..."*) echo "$GH_ON_MAIN" ;;
  "api "*) echo "$GH_STANDS" ;;
  "run view")
    [ -z "$GH_MOVE_MAIN" ] || git -C "$GH_MOVE_MAIN" push -q origin HEAD:main
    echo "completed $GH_CI" ;;
  "pr list") echo "$GH_PR" ;;
  "workflow run") [ "$3" != "$GH_BROKEN" ] || exit 1 ;;
esac
`;

// The repository as a workflow finds it: a clone of a bare origin whose main has the scripts and web/ at one web commit.
function repo(t, pinned = sha("a")) {
  const dir = mkdtempSync(join(tmpdir(), "pin-"));
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  git(dir, "init", "-q", "--bare", "-b", "main", "origin.git");
  git(dir, "clone", "-q", "origin.git", "work");
  const work = join(dir, "work");
  mkdirSync(join(work, "scripts"));
  mkdirSync(join(work, "web"));
  for (const name of readdirSync("scripts").filter((n) => n.endsWith(".sh"))) {
    copyFileSync(join("scripts", name), join(work, "scripts", name));
  }
  writeFileSync(join(work, "web", "VERSION"), `Spanwire/web@${pinned}\n`);
  git(work, "add", ".");
  git(work, "commit", "-qm", "start");
  git(work, "push", "-q", "origin", "HEAD:main");
  mkdirSync(join(dir, "bin"));
  writeFileSync(join(dir, "bin", "gh"), fakeGh);
  chmodSync(join(dir, "bin", "gh"), 0o755);
  const log = join(dir, "gh.log");
  writeFileSync(log, "");
  const run = (script, args = [], env = {}) =>
    execFileSync("sh", [`scripts/${script}`, ...args], {
      cwd: work,
      encoding: "utf8",
      stdio: "pipe",
      env: {
        ...process.env,
        PATH: `${join(dir, "bin")}:${process.env.PATH}`,
        GH_LOG: log,
        GH_CI: "success",
        GH_ON_MAIN: "identical",
        GH_STANDS: "ahead",
        GH_WAITING: "",
        GH_PR: "",
        GH_BROKEN: "",
        GH_MOVE_MAIN: "",
        PIN_POLL_SECONDS: "0",
        SHIP_POLL_SECONDS: "0",
        SHIP_TRIES: "2",
        ...env,
      },
    });
  const calls = () => readFileSync(log, "utf8");
  const origin = (...args) => git(join(dir, "origin.git"), ...args);
  return { dir, work, run, calls, origin };
}

const build = (work, commit) => writeFileSync(join(work, "web", "VERSION"), `Spanwire/web@${commit}\n`);
// The version.json of the deployed site, as a file.
function deployed(dir, body) {
  writeFileSync(join(dir, "version.json"), body);
  return { SPANWIRE_VERSION_URL: `file://${join(dir, "version.json")}` };
}
test("a pin is needed only for a web commit main does not have", (t) => {
  const { run } = repo(t);
  assert.equal(run("pin.sh", ["needed", sha("a")]), "false\n");
  assert.equal(run("pin.sh", ["needed", sha("b")]), "true\n");
});

test("a green pin is pushed, gets a pull request, runs CI and is merged at that commit", (t) => {
  const { work, run, calls, origin } = repo(t);
  build(work, sha("b"));
  run("pin.sh", ["publish", sha("b")]);
  const head = origin("rev-parse", "native-694-web-pin");
  assert.equal(origin("show", `${head}:web/VERSION`), `Spanwire/web@${sha("b")}`);
  assert.match(calls(), /^pr create --head native-694-web-pin --base main --title NATIVE #694: The page at Spanwire\/web@bbbbbbb /m);
  assert.match(calls(), /^workflow run ci.yml --ref native-694-web-pin$/m);
  assert.match(calls(), new RegExp(`^pr merge native-694-web-pin --squash --match-head-commit ${head}$`, "m"));
});

test("an open pin pull request is refreshed, not doubled", (t) => {
  const { work, run, calls } = repo(t);
  build(work, sha("b"));
  run("pin.sh", ["publish", sha("b")], { GH_PR: "12" });
  assert.match(calls(), /^pr edit 12 /m);
  assert.doesNotMatch(calls(), /^pr create/m);
});

test("the pin only moves forward, and only along web's main", (t) => {
  const { run } = repo(t);
  assert.equal(run("pin.sh", ["needed", sha("b")], { GH_ON_MAIN: "behind" }), "true\n");
  assert.equal(run("pin.sh", ["needed", sha("b")], { GH_STANDS: "behind" }), "false\n");
  assert.throws(() => run("pin.sh", ["needed", sha("b")], { GH_ON_MAIN: "diverged" }), { status: 1 });
});

test("a red pin is not merged", (t) => {
  const { work, run, calls } = repo(t);
  build(work, sha("b"));
  assert.throws(() => run("pin.sh", ["publish", sha("b")], { GH_CI: "failure" }), { status: 1 });
  assert.doesNotMatch(calls(), /^pr merge/m);
});

test("a pin tested on an older main is tested again on the new one before it is merged", (t) => {
  const { dir, work, run, calls, origin } = repo(t);
  git(dir, "clone", "-q", "origin.git", "other");
  git(join(dir, "other"), "commit", "-qm", "meanwhile", "--allow-empty");
  build(work, sha("b"));
  // The fake pushes the other commit during each CI run; only the first push changes main.
  assert.match(run("pin.sh", ["publish", sha("b")], { GH_MOVE_MAIN: join(dir, "other") }), /main moved/);
  assert.equal(calls().match(/^workflow run ci.yml/gm).length, 2);
  assert.equal(calls().match(/^pr merge/gm).length, 1);
  assert.equal(origin("rev-parse", "native-694-web-pin^"), origin("rev-parse", "main"));
});

test("what is not the deployed web UI is refused", (t) => {
  const { dir, run } = repo(t);
  assert.match(run("check-deployed.sh", [], deployed(dir, `{"commit":"${sha("a")}","committedAt":"2026-12-30T00:00:00Z"}`)), /deployed/);
  for (const body of [`{"commit":"${sha("b")}"}`, "<!doctype html>", "{}", '{"commit":"main"}']) {
    assert.throws(() => run("check-deployed.sh", [], deployed(dir, body)), { status: 1 }, body);
  }
  assert.throws(() => run("check-deployed.sh", [], { SPANWIRE_VERSION_URL: `file://${join(dir, "nowhere")}` }), { status: 1 });
});

test("the next version is a patch bump of the highest release", () => {
  const next = (tags) => execFileSync("sh", ["scripts/next-version.sh"], { input: tags, encoding: "utf8" });
  assert.equal(next("v0.1.0\nv0.1.9\nv0.1.10\nnightly\nv0.2.0-rc.1\n"), "v0.1.11\n");
  assert.equal(next(""), "v0.1.0\n");
});

// A release v0.1.0 of the first web commit, and main pinned at a second one, with a native change on top.
function released(t) {
  const r = repo(t);
  const { work } = r;
  git(work, "tag", "-a", "v0.1.0", "-m", "first");
  git(work, "push", "-q", "origin", "v0.1.0");
  build(work, sha("b"));
  git(work, "commit", "-qam", "pin b");
  git(work, "commit", "-qm", "native change", "--allow-empty");
  git(work, "push", "-q", "origin", "HEAD:main");
  // The run is for `commit`; the site serves `serving`.
  const ship = (commit, env = {}, serving = commit) =>
    r.run("ship.sh", [commit], { ...deployed(r.dir, `{"commit":"${serving}"}`), ...env });
  return { ...r, ship };
}

const started = (calls) =>
  calls()
    .split("\n")
    .filter((c) => c.startsWith("workflow run"));

test("the deployed commit is tagged on the newest main with its pin, and both releases start on the tag, once", (t) => {
  const { ship, calls, origin } = released(t);
  ship(sha("b"));
  assert.equal(origin("rev-parse", "v0.1.1^{commit}"), origin("rev-parse", "main"));
  assert.equal(origin("cat-file", "-t", "v0.1.1"), "tag");
  assert.deepEqual(started(calls), ["workflow run release.yml --ref v0.1.1", "workflow run testflight.yml --ref v0.1.1 -f upload=true"]);
  assert.match(ship(sha("b")), /v0.1.1 carries/);
  assert.equal(origin("tag"), "v0.1.0\nv0.1.1");
  assert.equal(started(calls).length, 2);
});

test("an older web commit is released from the main commit that pinned it", (t) => {
  const { ship, origin } = released(t);
  ship(sha("b"));
  ship(sha("a"));
  assert.equal(origin("rev-parse", "v0.1.2^{commit}"), origin("rev-parse", "v0.1.0^{commit}"));
});

test("a release still waiting for approval is cancelled for the newer one", (t) => {
  const { ship, calls } = released(t);
  ship(sha("b"), { GH_WAITING: "41" });
  assert.match(calls(), /^run cancel 41$/m);
});

test("nothing is released while the site serves another commit, or one main never pinned", (t) => {
  const { dir, ship, run, calls, origin } = released(t);
  assert.throws(() => ship(sha("b"), {}, sha("a")), { status: 1 });
  assert.throws(() => run("ship.sh", [sha("b")], deployed(dir, "<!doctype html>")), { status: 1 });
  assert.throws(() => run("ship.sh", [sha("b")], { SPANWIRE_VERSION_URL: `file://${join(dir, "nowhere")}` }), { status: 1 });
  assert.throws(() => ship(sha("c")), { status: 1 });
  assert.equal(origin("tag"), "v0.1.0");
  assert.equal(calls(), "");
});

test("a release that can't be started does not hold back the upload, and fails the run", (t) => {
  const { ship, calls } = released(t);
  assert.throws(() => ship(sha("b"), { GH_BROKEN: "release.yml" }), { status: 1 });
  assert.match(calls(), /^workflow run testflight.yml /m);
});
