import * as path from "node:path";
import { embeddedAddonFiles } from "../../natives/scripts/embed-native";
import { version } from "../../utils/package.json" with { type: "json" };
import { createJsonParsePlugin } from "./json-parse-plugin";
import { createLegacyPiVirtualModulePlugin } from "./extension-module-registry";

const outfile = process.argv[2];
const library = Bun.env.SHOB_NATIVE_LIBRARY;
if (!outfile || !library) throw new Error("Run bun scripts/build-desktop-runtime.ts from the Shob root");

// The parent re-signs the complete worker with the JIT and dlopen entitlements.
if (process.platform === "darwin") Bun.env.BUN_NO_CODESIGN_MACHO_BINARY = "1";
const result = await Bun.build({
	entrypoints: [path.resolve(import.meta.dir, "../src/desktop.ts")],
	root: path.resolve(import.meta.dir, "../../.."),
	// Resolved from the on-demand install, not the worker's bundled graph.
	external: ["@huggingface/transformers", "fastembed", "onnxruntime-node"],
	files: await embeddedAddonFiles(library),
	define: {
		"process.env.PI_COMPILED": JSON.stringify("true"),
		"process.env.PI_DOCS_EMBED": JSON.stringify("[]\nH4sIAAAAAAAC/4uOBQApu0wNAgAAAA=="),
	},
	format: "esm",
	// Keep default release downloads compact. Local builders can trade size
	// for lower startup latency without changing the runtime protocol.
	bytecode: Bun.env.SHOB_RUNTIME_BYTECODE === "1",
	splitting: true,
	// Same-named facade chunks can have identical contents; include their source directories.
	naming: { chunk: "chunks/[dir]/[name]-[hash].[ext]" },
	minify: { identifiers: true, whitespace: true, keepNames: true },
	plugins: [createJsonParsePlugin(), await createLegacyPiVirtualModulePlugin()],
	compile: {
		outfile,
		executablePath: process.execPath,
		execArgv: [`--user-agent=shob/${version}`],
		autoloadBunfig: false,
		autoloadDotenv: false,
		autoloadTsconfig: false,
		autoloadPackageJson: false,
	},
});
if (!result.success) throw new AggregateError(result.logs, "Desktop worker compilation failed");
