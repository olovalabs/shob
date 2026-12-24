export const VIBE_TOOL_NAMES = ["vibe_spawn", "vibe_send", "vibe_wait", "vibe_kill", "vibe_list"] as const;
const directorTools = new Set<string>(["read", "todo", ...VIBE_TOOL_NAMES]);

export function isDirectorTool(name: string, builtIn: boolean): boolean {
	return builtIn && directorTools.has(name);
}

/** A task always enters or stays in director mode; only a bare invocation toggles it. */
export function vibeIntent(args: string, active: boolean): { enable: boolean; prompt?: string } {
	switch (args.toLowerCase()) {
		case "": return { enable: !active };
		case "status": return { enable: active };
		case "off": return { enable: false };
		case "on": return { enable: true };
		default: return { enable: true, prompt: args };
	}
}

/** Vibe mode session-level state, mirroring {@link ../plan-mode/state.ts}. */
export interface VibeModeState {
	enabled: boolean;
}
