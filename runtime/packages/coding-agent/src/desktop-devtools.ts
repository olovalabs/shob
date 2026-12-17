import { stat } from "node:fs/promises";
import * as path from "node:path";
import { resolveLaunchOverrides, selectLaunchAdapter } from "./dap/config";
import { dapSessionManager as dap } from "./dap/session";
import type { DapScopesResponse, DapVariablesResponse } from "./dap/types";
import { problems } from "./desktop-problems";
import {
	getOrCreateClient, reconcileFileFromDisk, reconcileOpenFilesFromDisk, sendRequest, shutdownAll,
	supportsMethod, waitForProjectLoaded, workspaceDocumentPath,
} from "./lsp/client";
import { describeMissingServers, getConfig } from "./lsp/config";
import { normalizeLocationResult } from "./lsp/diagnostics";
import { getLspServersForFile, isProjectAwareLspServer } from "./lsp/servers";
import type { Location, LocationLink, SymbolInformation } from "./lsp/types";
import { fileToUri, uriToFile } from "./lsp/uri";
import { findSymbolInFile, resolveSymbolColumn } from "./lsp/utils";

const cwd = process.cwd();
const REQUEST_LIMIT = 64 * 1024;
const RESPONSE_LIMIT = 2 * 1024 * 1024;
const MAX_LOCATIONS = 500;
const MAX_VARIABLES = 100;
const MAX_FRAMES = 48;
const MAX_BREAKPOINTS = 32;

type Position = { file: string; line: number; column: number };
type Lookup = { action: "definition" | "references" | "symbols"; symbol: string } & Position;
type Breakpoint = { file: string; line: number; verified?: boolean; message?: string };
type Debug =
	| { action: "launch"; program: string; adapter: string; args: string[]; breakpoints: Breakpoint[] }
	| { action: "breakpoint"; file: string; line: number; remove: boolean }
	| { action: "frame"; id: number }
	| { action: "variables" | "scope"; id: number; name: string }
	| { action: "continue" | "stepIn" | "stepOver" | "stepOut" | "pause" | "stop" | "poll" | "back" };
type Request = Lookup | Debug | { action: "problems" };

function message(error: unknown) {
	return (error instanceof Error ? error.message : String(error)).slice(0, 1024);
}

async function lookup(req: Lookup, signal: AbortSignal) {
	const file = path.resolve(cwd, req.file);
	const info = await stat(file);
	if (!info.isFile() || info.size > 8 * 1024 * 1024) throw new Error("Choose a source file up to 8 MiB.");
	const config = getConfig(cwd);
	const workspace = req.action === "symbols";
	const method = workspace ? "workspace/symbol" : `textDocument/${req.action}`;
	const failures: string[] = [];
	for (const [name, server] of getLspServersForFile(config, file)) {
		if (!isProjectAwareLspServer(server)) continue;
		signal.throwIfAborted();
		const client = await getOrCreateClient(server, cwd, 25_000, signal).catch(error => {
			failures.push(`${name}: ${message(error)}`);
		});
		if (!client) continue;
		if (client.serverCapabilities && !supportsMethod(client, workspace ? "workspaceSymbolProvider" : `${req.action}Provider`, method)) {
			failures.push(`${name} does not support ${method}.`);
			continue;
		}
		const target = await workspaceDocumentPath(client.cwd, file);
		await reconcileFileFromDisk(client, target, signal);
		await waitForProjectLoaded(client, signal);
		await reconcileOpenFilesFromDisk(client, signal, undefined, "close");
		const items: (Position & { message: string })[] = [];
		let total = 0;
		function add(location: Location, label: string) {
			if (!location.range || !location.uri.startsWith("file:")) return;
			total++;
			if (items.length >= MAX_LOCATIONS) return;
			const { line, character } = location.range.start;
			items.push({ file: path.relative(cwd, uriToFile(location.uri)), line: line + 1, column: character + 1, message: label.slice(0, 512) });
		}
		if (workspace) {
			const matches = await sendRequest(client, method, { query: req.symbol }, signal) as SymbolInformation[] | null;
			for (const match of matches ?? []) add(match.location, match.name);
		} else {
			const position = req.symbol && !req.line ? await findSymbolInFile(target, req.symbol) : {
				line: req.line,
				character: req.symbol ? await resolveSymbolColumn(target, req.line, req.symbol) : req.column - 1,
			};
			const matches = await sendRequest(client, method, {
				textDocument: { uri: fileToUri(target) }, position: { ...position, line: position.line - 1 },
				...(req.action === "references" ? { context: { includeDeclaration: true } } : {}),
			}, signal) as Location | Location[] | LocationLink | LocationLink[] | null;
			for (const loc of normalizeLocationResult(matches)) add(loc, req.symbol);
		}
		items.sort((a, b) => a.file.localeCompare(b.file) || a.line - b.line || a.column - b.column);
		return { source: `${name} · ${req.action}`, total, items, note: "" };
	}
	throw new Error(failures.join("\n") || describeMissingServers(config, file) || "No language server for this file.");
}

let breakpoints: Breakpoint[] = [];
let selected: number | undefined;
const trail: { id: number; name: string }[] = [];

async function setPoint(point: Breakpoint, remove: boolean, signal: AbortSignal) {
	const absolute = path.resolve(cwd, point.file);
	const file = path.relative(cwd, absolute);
	if (!remove && breakpoints.length >= MAX_BREAKPOINTS) throw new Error("Limit of 32 breakpoints reached.");
	const { breakpoints: records } = remove
		? await dap.removeBreakpoint(absolute, point.line, signal)
		: await dap.setBreakpoint(absolute, point.line, undefined, signal);
	breakpoints = breakpoints.filter(p => p.file !== file);
	for (const p of records) breakpoints.push({ file, line: p.line, verified: p.verified, message: p.message?.slice(0, 256) });
}

async function launch(req: Extract<Debug, { action: "launch" }>, signal: AbortSignal) {
	const program = path.resolve(cwd, req.program);
	const kind = (await stat(program)).isDirectory() ? "directory" : "file";
	const selection = selectLaunchAdapter(program, cwd, req.adapter || undefined, kind);
	if (selection.kind === "none") throw new Error("No matching adapter. Specify an installed adapter such as gdb, lldb-dap or debugpy.");
	if (selection.kind === "unavailable") throw new Error(`${selection.adapterName} requires ${selection.command} on PATH.`);
	const { adapter } = selection;
	if (kind === "directory" && !adapter.acceptsDirectoryProgram) throw new Error(`${adapter.name} requires a program file.`);
	if (req.breakpoints.length > MAX_BREAKPOINTS) throw new Error("Limit of 32 breakpoints reached.");
	await dap.launch({ adapter, cwd, program, args: req.args, extraLaunchArguments: {
		...resolveLaunchOverrides(adapter, program, kind), stopOnEntry: true,
	} }, signal);
	breakpoints = [];
	for (const point of req.breakpoints) await setPoint(point, false, signal);
}

async function inspect(signal: AbortSignal) {
	const stack = await dap.stackTrace(MAX_FRAMES, signal);
	const frames = stack.stackFrames.slice(0, MAX_FRAMES).map(f => ({
		id: f.id, name: f.name.slice(0, 256), line: Math.max(1, f.line || 1), column: Math.max(1, f.column || 1),
		file: f.source?.path ? path.relative(cwd, path.resolve(cwd, f.source.path)) : "",
	}));
	if (!frames.some(f => f.id === selected)) selected = frames[0]?.id;
	let warning = "";
	const scopeList: DapScopesResponse["scopes"] = selected === undefined ? [] : await dap.scopes(selected, signal)
		.then(result => result.scopes, cause => {
			warning = message(cause);
			return [];
		});
	const scopes = scopeList.slice(0, 24).map(s => ({ name: s.name.slice(0, 120), id: s.variablesReference }));
	if (!trail.length) {
		const local = scopeList.find(s => s.presentationHint === "locals") ?? scopeList.find(s => !s.expensive);
		if (local) trail.push({ name: local.name.slice(0, 120), id: local.variablesReference });
	}
	const ref = trail.at(-1)?.id;
	const result = ref ? await dap.customRequest("variables", { variablesReference: ref, start: 0, count: MAX_VARIABLES }, signal)
		.then(result => result.body as DapVariablesResponse, cause => {
			warning = message(cause);
		}) : undefined;
	const variables = (result?.variables ?? []).slice(0, MAX_VARIABLES).map(v => ({
		id: v.variablesReference, name: v.name.slice(0, 256), value: v.value.slice(0, 1024), kind: v.type?.slice(0, 96),
	}));
	return { frames, selected, scopes, trail: trail.map(t => t.name), variables, warning };
}

async function debug(req: Debug, signal: AbortSignal) {
	let error = "";
	try {
		switch (req.action) {
			case "breakpoint": await setPoint(req, req.remove, signal); break;
			case "back": trail.pop(); break;
			case "frame": selected = req.id; trail.length = 0; break;
			case "scope": case "variables":
				if (req.action === "scope") trail.length = 0;
				if (trail.length >= 16) throw new Error("Variable depth limit reached.");
				trail.push({ id: req.id, name: req.name });
				break;
			default:
				selected = undefined;
				trail.length = 0;
				if (req.action === "launch") await launch(req, signal);
				else if (req.action === "stop") await dap.terminate(signal, 1_500);
				else if (req.action === "pause") await dap.pause(signal, 3_000);
				else if (req.action !== "poll") await dap[req.action](signal, 800);
		}
	} catch (cause) {
		error = message(cause);
		if (req.action === "launch" && !dap.getActiveSession()) throw cause;
	}
	const session = dap.getActiveSession();
	const details = session?.status === "stopped" ? await inspect(signal).catch(cause => {
		error ||= message(cause);
	}) : undefined;
	return {
		status: session?.status ?? "terminated", adapter: session?.adapter ?? "", reason: session?.stopReason ?? "",
		exit: session?.exitCode, output: session ? dap.getOutput(4096).output : "", breakpoints, error: error || details?.warning || "", ...details,
	};
}

async function run(req: Request, lifetime: AbortSignal) {
	const signal = AbortSignal.any([lifetime, AbortSignal.timeout(req.action === "problems" ? 120_000 : 60_000)]);
	switch (req.action) {
		case "problems": return { results: await problems(cwd, signal) };
		case "definition": case "references": case "symbols": return { results: await lookup(req, signal) };
		default: return { debug: await debug(req, signal) };
	}
}

// One in-flight request. Keep draining stdin so closing the panel cancels even a busy worker.
export async function devtools(): Promise<void> {
	const lifetime = new AbortController();
	let pending: Promise<void> | undefined;
	let line = "";
	const decoder = new TextDecoder();
	try {
		for await (const chunk of Bun.stdin.stream()) {
			line += decoder.decode(chunk, { stream: true });
			if (line.length > REQUEST_LIMIT || pending) throw new Error("Invalid developer tools request.");
			if (!line.endsWith("\n")) continue;
			const req: Request = JSON.parse(line);
			line = "";
			pending = run(req, lifetime.signal).then(result => JSON.stringify(result), error => JSON.stringify({ error: message(error) })).then(reply => {
				pending = undefined;
				if (lifetime.signal.aborted) return;
				if (Buffer.byteLength(reply) > RESPONSE_LIMIT) reply = JSON.stringify({ error: "Result exceeds 2 MiB. Narrow your query." });
				process.stdout.write(`${reply}\n`);
			});
		}
	} finally {
		lifetime.abort();
		await pending;
		await Promise.allSettled([dap.terminate(undefined, 1000), shutdownAll()]);
	}
}
