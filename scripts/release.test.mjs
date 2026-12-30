import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

const run = (script, ...args) => execFileSync("sh", [`scripts/${script}`, ...args], { encoding: "utf8", stdio: "pipe" });

test("a version tag gives the version", () => {
  assert.equal(run("release-version.sh", "v0.1.0"), "0.1.0\n");
  assert.equal(run("release-version.sh", "v12.30.4"), "12.30.4\n");
});

test("any other tag is refused", () => {
  for (const tag of ["", "v1", "v1.2", "0.1.0", "v1.2.3-rc.1", "v1.2.3.4", "v1.2.x", "v1.2.3\nv1.2.3"]) {
    assert.throws(() => run("release-version.sh", tag), { status: 1 }, JSON.stringify(tag));
  }
});

test("the cask names the release's zip, its checksum and the app", () => {
  const cask = run("cask.sh", "0.1.0", "abc123");
  for (const line of [
    'cask "spanwire" do',
    'version "0.1.0"',
    'sha256 "abc123"',
    'url "https://github.com/Spanwire/native/releases/download/v#{version}/Spanwire_#{version}.zip"',
    "depends_on macos: :tahoe",
    'app "Spanwire.app"',
  ]) {
    assert.ok(cask.includes(line), line);
  }
});
