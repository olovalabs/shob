import { readFile, realpath } from "node:fs/promises";
import * as path from "node:path";
import { version } from "../package.json" with { type: "json" };

/** Embed Cargo's host cdylib directly, without loading or staging a workspace addon. */
export async function embeddedAddonFiles(library: string): Promise<Record<string, string | Uint8Array>> {
	const platformTag = `${process.platform}-${process.arch}`;
	const filename = `shob_natives.${platformTag}.node`;
	const bytes = await readFile(library);
	const hash = Bun.hash.xxHash64(bytes).toString(16).padStart(16, "0");
	const frame = await Bun.zstdCompress(bytes, { level: 21 });
	const manifest = `import zstdPath from ${JSON.stringify(`./${filename}.zst`)} with { type: "file" };
export const embeddedAddon = {
	platformTag: ${JSON.stringify(platformTag)},
	version: ${JSON.stringify(version)},
	file: { filename: ${JSON.stringify(filename)}, size: ${bytes.length}, hash: ${JSON.stringify(hash)}, zstdPath },
};`;

	// Bun keys the overrides by symlink-resolved source path, not the Cargo output path.
	const dir = await realpath(path.resolve(import.meta.dir, "../native"));
	return {
		[path.join(dir, `${filename}.zst`)]: frame,
		[path.join(dir, "embedded-addon.js")]: manifest,
	};
}
