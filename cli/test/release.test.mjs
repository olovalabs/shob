import assert from "node:assert/strict";
import { join } from "node:path";
import { test } from "node:test";
import { releaseTarget } from "../src/release.ts";

for (const [platform, arch, triple] of [
  ["linux", "x64", "x86_64-unknown-linux-gnu"],
  ["linux", "arm64", "aarch64-unknown-linux-gnu"],
  ["darwin", "x64", "x86_64-apple-darwin"],
  ["darwin", "arm64", "aarch64-apple-darwin"],
  ["win32", "x64", "x86_64-pc-windows-msvc"],
  ["win32", "arm64", "aarch64-pc-windows-msvc"],
]) {
  test(`selects the portable package for ${platform}/${arch}`, () => {
    const { asset, archiveMember, binary } = releaseTarget(platform, arch);
    const windows = platform === "win32";
    assert.equal(asset, `shob-${triple}.${windows ? "exe" : "tar.gz"}`);
    assert.equal(archiveMember, windows ? null : `shob-${triple}/shob`);
    assert.ok(binary.endsWith(join("launcher", triple, windows ? "shob.exe" : "shob")));
  });
}

test("does not use a different architecture or OS as a fallback", () => {
  assert.throws(() => releaseTarget("linux", "arm"), /no release for linux\/arm\./);
  assert.throws(() => releaseTarget("freebsd", "arm64"), /no release for freebsd\/arm64\./);
});
