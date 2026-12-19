import * as fs from "node:fs";
import * as os from "node:os";
import * as path from "node:path";
import packageJson from "../package.json" with { type: "json" };
import { embeddedAddon } from "./embedded-addon.js";

let bindings;
let loadedAddon = null;

export function nativeAddonStatus() {
	return loadedAddon;
}

function matches(bytes, file) {
	return bytes.length === file.size && Bun.hash.xxHash64(bytes).toString(16).padStart(16, "0") === file.hash;
}

function current(target, file) {
	const stat = fs.lstatSync(target, { throwIfNoEntry: false });
	if (!stat?.isFile() || stat.size !== file.size) return false;
	const bytes = process.platform === "win32" ? fs.readFileSync(target) : Bun.mmap(target, { shared: false });
	return matches(bytes, file);
}

function extract(dir, file) {
	const target = path.join(dir, file.filename);
	if (current(target, file)) return target;
	fs.mkdirSync(dir, { recursive: true, mode: 0o700 });
	const bytes = Bun.zstdDecompressSync(fs.readFileSync(file.zstdPath));
	if (!matches(bytes, file)) throw new Error("Invalid embedded Shob native addon");
	const temp = `${target}.${crypto.randomUUID()}.tmp`;
	try {
		fs.writeFileSync(temp, bytes, { flag: "wx", mode: 0o700 });
		fs.renameSync(temp, target);
	} catch (error) {
		// Windows may have locked the identical addon published by another pane.
		if (!current(target, file)) throw error;
	} finally {
		fs.rmSync(temp, { force: true });
	}
	return target;
}

export function loadNative() {
	if (bindings) return bindings;
	const platform = `${process.platform}-${process.arch}`;
	if (embeddedAddon?.platformTag !== platform || embeddedAddon.version !== packageJson.version) {
		throw new Error(`Rebuild the Shob desktop worker for ${platform} with its matching native addon`);
	}
	const { file } = embeddedAddon;
	const override = process.env.SHOB_NATIVES_DIR ?? process.env.PI_NATIVES_DIR;
	const root = override && path.isAbsolute(override) ? override : path.join(os.homedir(), ".shob", "natives");
	const target = extract(path.join(root, embeddedAddon.version, `embedded-${file.hash}`), file);
	const addon = { exports: {} };
	process.dlopen(addon, target);
	if (addon.exports.__shobNativesBuildVersion() !== embeddedAddon.version) {
		throw new Error("Shob native addon version mismatch");
	}
	// Installing Tokio under the dynamic loader lock can deadlock on Windows.
	addon.exports.__shobInstallTokioRuntime();
	addon.exports.__shobSetGrammarDir(path.join(root, "grammars"));
	loadedAddon = { path: target, version: embeddedAddon.version, packageVersion: packageJson.version };
	bindings = addon.exports;
	return bindings;
}
