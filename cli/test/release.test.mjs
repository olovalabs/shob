import assert from "node:assert/strict";
import { mkdtemp, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { ensureBinary, releaseTarget } from "../src/release.ts";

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
  assert.throws(() => releaseTarget("linux", "arm"), /unsupported platform linux\/arm\./);
  assert.throws(() => releaseTarget("freebsd", "arm64"), /unsupported platform freebsd\/arm64\./);
});

test("distinguishes missing assets from unverifiable assets", async (t) => {
  const directory = await mkdtemp(join(tmpdir(), "shob-launcher-"));
  t.after(() => rm(directory, { recursive: true, force: true }));
  const target = { ...releaseTarget("linux", "arm64"), binary: join(directory, "shob") };
  const release = { tag_name: "v1.2.3", assets: [] };
  const fetch = t.mock.method(globalThis, "fetch", async (url) => {
    assert.equal(url, "https://api.github.com/repos/olovalabs/shob/releases/latest");
    const response = Response.json(release);
    Object.defineProperty(response, "url", { value: url });
    return response;
  });

  await assert.rejects(ensureBinary(target), /Shob v1\.2\.3 does not include shob-aarch64-unknown-linux-gnu\.tar\.gz/);
  release.assets.push({ name: target.asset, size: 128 });
  await assert.rejects(ensureBinary(target), /cannot verify .* invalid size or SHA-256 metadata/);
  const intelMac = { ...releaseTarget("darwin", "x64"), binary: join(directory, "shob") };
  await assert.rejects(ensureBinary(intelMac), /does not include an Intel Mac download.*native ARM64 Node\.js/);
  assert.equal(fetch.mock.callCount(), 3);
  assert.deepEqual(await readdir(directory), []);
});
