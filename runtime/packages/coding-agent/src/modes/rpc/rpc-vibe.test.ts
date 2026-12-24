import { expect, test } from "bun:test";
import { parseSlashCommand } from "../../slash-commands/helpers/parse";
import { isDirectorTool, vibeIntent } from "../../vibe/state";

test("director follow-ups preserve prompts and never toggle workers by prefix", () => {
	const task = "Off board the API\nKeep UserID intact";
	const args = parseSlashCommand(`/vibe ${task}`)!.args;
	for (const active of [true, false]) {
		expect(vibeIntent(args, active)).toEqual({ enable: true, prompt: task });
		expect(vibeIntent("status", active)).toEqual({ enable: active });
		expect(vibeIntent("", active)).toEqual({ enable: !active });
	}
	expect(vibeIntent(parseSlashCommand("/vibe:OFF")!.args, true)).toEqual({ enable: false });
});

test("director guard rejects extension shadows and tools added after the roster was narrowed", () => {
	for (const name of ["read", "vibe_spawn", "vibe_send", "vibe_wait"]) {
		expect(isDirectorTool(name, true)).toBeTrue();
		expect(isDirectorTool(name, false)).toBeFalse();
	}
	for (const name of ["edit", "task", "bash", "vibe_shell", "security_scan"]) {
		expect(isDirectorTool(name, true)).toBeFalse();
	}
});
