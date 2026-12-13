import type { Settings } from "../../config/settings";
import type { ShowStatusOptions } from "../../modes/view-model/chrome/status-notice";
import type { AgentSession } from "../../session/agent-session";
import type { SlashCommandSpec, SubcommandDef } from "../types";
import { usage } from "./parse";

type Reply = string | { result: string } | { error: string } | undefined;

/** A confirmation, a result that stays visible regardless of confirmation settings, an error, or `undefined` for invalid arguments. */
export type CommandReply = (
	args: string,
	session: AgentSession,
	settings: Settings,
) => Reply | Promise<Reply>;

/** Emit the command reply, reporting invalid arguments with `usageText`. */
export function replyHandlers(
	usageText: string,
	reply: CommandReply,
	...status: [options?: ShowStatusOptions]
): Pick<SlashCommandSpec, "handle"> {
	return {
		handle: async (command, runtime) => {
			const message = await reply(command.args, runtime.session, runtime.settings);
			if (typeof message === "string") await runtime.output(message, ...status);
			else if (message && "result" in message) await runtime.output(message.result);
			else return usage(message?.error ?? usageText, runtime);
		},
	};
}

/** `""` flips `enabled`, `on`/`off` set it; anything else is `undefined`. */
export function toggleTarget(arg: string, enabled: boolean): boolean | undefined {
	switch (arg) {
		case "":
			return !enabled;
		case "on":
			return true;
		case "off":
			return false;
	}
}

type InlineChoice = Omit<SubcommandDef, "name"> & { inline: true };

/** Opt in only this argument, not its optional trailing operands. */
export function inlineChoice(description: string, usage?: string): InlineChoice {
	return { description, usage, inline: true };
}

/** Subcommand definitions from `name → description` or `name → [description, usage]`, in key order. */
export function subcommands(
	defs: Readonly<Record<string, string | readonly [string, string] | InlineChoice>>,
): SubcommandDef[] {
	const result: SubcommandDef[] = [];
	for (const name in defs) {
		const def = defs[name]!;
		if (typeof def === "string") result.push({ name, description: def });
		else if ("inline" in def) result.push({ name, ...def });
		else result.push({ name, description: def[0], usage: def[1] });
	}
	return result;
}
