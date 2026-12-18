#!/usr/bin/env bun
import { createReadStream } from "node:fs";
import { mkdir, mkdtemp, rename, rm, writeFile } from "node:fs/promises";
import { availableParallelism } from "node:os";
import { join, resolve } from "node:path";
import { version as agentVersion } from "../runtime/packages/coding-agent/package.json" with { type: "json" };

if (process.argv.length !== 2) throw new Error("Usage: bun scripts/build-desktop-runtime.ts");
if (Bun.version !== "1.4.5") throw new Error("Bun 1.4.5 is required");

const root = resolve(import.meta.dir, "..");
const runtime = join(root, "runtime");
const target = join(root, "target", "shob-desktop");
const native = process.env.SHOB_RUNTIME_NATIVE_TARGET ?? join(target, "native");
const tmp = join(target, "tmp");
await mkdir(tmp, { recursive: true });

// Run rustup's proxies in the vendored workspace so rust-toolchain.toml selects
// the native addon's pinned nightly, independently of Shob's stable toolchain.
const env: NodeJS.ProcessEnv = { ...process.env, TMPDIR: tmp, TEMP: tmp, TMP: tmp };
delete env.RUSTUP_TOOLCHAIN;
delete env.CARGO_BUILD_TARGET;

function run(cmd: string[], extra: Record<string, string> = {}, capture = false): string {
	const result = Bun.spawnSync(cmd, {
		cwd: runtime,
		env: { ...env, ...extra },
		stdout: capture ? "pipe" : "inherit",
		stderr: "inherit",
	});
	if (!result.success) throw new Error(`${cmd[0]} failed (${result.signalCode ?? result.exitCode})`);
	return result.stdout?.toString().trim() ?? "";
}

const host = run(["rustc", "--print", "host-tuple"], {}, true);
const arch = process.arch === "x64" ? "x86_64" : process.arch === "arm64" ? "aarch64" : undefined;
const platforms: Partial<Record<NodeJS.Platform, { suffix: string; library: string }>> = {
	darwin: { suffix: "apple-darwin", library: "libshob_natives.dylib" },
	linux: { suffix: "unknown-linux-gnu", library: "libshob_natives.so" },
	win32: { suffix: "pc-windows-msvc", library: "shob_natives.dll" },
};
const platform = platforms[process.platform];
if (!arch || !platform || host !== `${arch}-${platform.suffix}`) {
	throw new Error(`Unsupported or mismatched hosts: Bun ${process.platform}-${process.arch}, Rust ${host}`);
}

const output = join(target, host);
await mkdir(output, { recursive: true });
const scratch = await mkdtemp(join(output, ".build-"));
try {
	run([process.execPath, "install", "--frozen-lockfile", "--ignore-scripts"]);
	// MSVC's static CRT makes the addon usable without a separate Redistributable.
	// An explicit target keeps that flag away from host build scripts and macros.
	const windows = process.platform === "win32";
	const cargo = ["cargo", "build", "--locked", "--profile", "desktop", "--package", "shob-natives", "--lib"];
	if (windows) cargo.push("--target", host);
	run(cargo, {
		CARGO_TARGET_DIR: native,
		CARGO_BUILD_JOBS: env.CARGO_BUILD_JOBS ?? String(Math.min(6, availableParallelism())),
		CMAKE_GENERATOR: "Ninja",
		PCRE2_SYS_STATIC: "1",
		...(windows ? { RUSTFLAGS: `${env.RUSTFLAGS ?? ""} -Ctarget-feature=+crt-static` } : {}),
	});

	const name = windows ? "shob-worker.exe" : "shob-worker";
	const worker = join(scratch, name);
	// Start a fresh Bun process after install, with the vendored bunfig loaders.
	run([process.execPath, "--no-install", "packages/coding-agent/scripts/build-binary.ts", worker], {
		SHOB_NATIVE_LIBRARY: join(native, windows ? host : "", "desktop", platform.library),
	});
	if (process.platform === "darwin") {
		run(["codesign", "--force", "--sign", "-", "--entitlements", "scripts/macos-entitlements.plist", worker]);
	}
	const version = run([worker, "version"], {
		HOME: scratch,
		USERPROFILE: scratch,
		SHOB_CODING_AGENT_DIR: join(scratch, "agent"),
		SHOB_NATIVES_DIR: join(scratch, "natives"),
	}, true);
	if (version !== `shob/${agentVersion}`) throw new Error(`Unexpected desktop worker version: ${version}`);

	const hash = new Bun.CryptoHasher("sha256");
	for await (const chunk of createReadStream(worker)) hash.update(chunk);
	const digest = hash.digest("hex");
	const checksum = "shob-worker.sha256";
	await writeFile(join(scratch, checksum), digest);
	await rename(worker, join(output, name));
	await rename(join(scratch, checksum), join(output, checksum));
	console.log(`${digest}  ${join(output, name)}`);
} finally {
	await rm(scratch, { recursive: true, force: true });
}
