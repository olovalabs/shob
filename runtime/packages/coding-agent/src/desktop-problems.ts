import * as path from "node:path";
import { ptree } from "@oh-my-pi/pi-utils";
import { detectProjectTypes, type ProjectType } from "./lsp/workspace-diagnostics";

const OUTPUT_LIMIT = 2 * 1024 * 1024;
const RESULT_LIMIT = 500;

type Problem = { file: string; line: number; column: number; warning: boolean; message: string };

export function parseProblem(text: string, language: ProjectType["type"]): Problem | undefined {
	const source = text.trim();
	// The location suffix, not the first colon, separates a Windows path from its line number.
	const match = language === "typescript"
		? /^(.+?)\((\d+),(\d+)\): (error|warning) (.+)$/i.exec(source)
		: language === "go"
			? /^(.+?):(\d+)(?::(\d+))?: ()(.+)$/.exec(source)
			: /^(.+?):(\d+):(\d+)(?:: | - )(error|warning)\b[: ]*(.+)$/i.exec(source);
	if (!match) return;
	return {
		file: match[1]!, line: Number(match[2]), column: Number(match[3] ?? 1),
		warning: match[4]?.toLowerCase() === "warning", message: match[5]!.slice(0, 1024),
	};
}

async function collect(stream: ReadableStream<Uint8Array>, controller: AbortController): Promise<string> {
	const decoder = new TextDecoder();
	let text = "";
	let remaining = OUTPUT_LIMIT;
	for await (const chunk of stream) {
		remaining -= chunk.length;
		if (remaining < 0) {
			controller.abort(new Error("Checker output exceeded 2 MiB. Narrow the project root."));
			throw controller.signal.reason;
		}
		text += decoder.decode(chunk, { stream: true });
	}
	return text + decoder.decode();
}

async function check(cwd: string, project: ProjectType, signal: AbortSignal) {
	let command = project.command;
	if (!command) throw new Error("No Cargo.toml, tsconfig.json, go.mod, go.work, pyproject.toml or pyrightconfig.json here.");
	if (project.type === "rust") command = [...command, "--workspace", "--all-targets", "--color=never", "--quiet"];
	if (project.type === "typescript") {
		const local = path.join(cwd, "node_modules", "typescript", "bin", "tsc");
		command = await Bun.file(local).exists() ? ["node", local] : ["tsc"];
		command.push("--noEmit", "--pretty", "false");
	}
	signal.throwIfAborted();
	const limit = new AbortController();
	using child = ptree.spawn(command, {
		cwd, detached: true, stderr: "full", signal: AbortSignal.any([signal, limit.signal]),
	});
	const [stdout, stderr, code] = await Promise.all([
		collect(child.stdout, limit), collect(child.stderr!, limit), child.exited,
	]);
	return { output: `${stdout}\n${stderr}`.trim(), code };
}

export async function problems(cwd: string, signal: AbortSignal) {
	const items: Problem[] = [];
	const notes: string[] = [];
	let total = 0;
	const projects = await detectProjectTypes(cwd, signal);
	for (const project of projects) {
		try {
			const { output, code } = await check(cwd, project, signal);
			let errors = 0;
			for (const match of output.matchAll(/[^\r\n]+/g)) {
				const issue = parseProblem(match[0], project.type);
				if (!issue) continue;
				if (!issue.warning) errors++;
				total++;
				if (items.length < RESULT_LIMIT) {
					issue.file = path.relative(cwd, path.resolve(cwd, issue.file));
					items.push(issue);
				}
			}
			if (code !== 0 && !errors) notes.push(`${project.description}: ${output.slice(-1024) || `exit ${code}`}`);
		} catch (error) {
			signal.throwIfAborted();
			notes.push(`${project.description}: ${String(error).slice(0, 1024)}`);
		}
	}
	items.sort((a, b) => a.file.localeCompare(b.file) || a.line - b.line || a.column - b.column);
	return { items, total, source: projects.map(p => p.type).join(" · "), note: notes.join("\n") };
}
