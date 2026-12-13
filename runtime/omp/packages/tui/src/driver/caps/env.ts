/** Environment-derived color and symbol settings for headless exports and extension themes. */
import type { ThemeCapabilities } from "../../theme/runtime";
import { type Env, isSsh } from "../mux/detect";
import { emojiSupportFor, type TerminalId, TERMINAL_PROFILES } from "./identity";

/** Whether the background is dark according to `COLORFGBG` (`fg;bg`), or null when it says nothing. */
export function darkFromColorFgBg(env: Env): boolean | null {
	const value = env.COLORFGBG;
	if (!value) return null;
	const bg = Number(value.split(";").at(-1));
	if (!Number.isInteger(bg) || bg < 0 || bg > 15) return null;
	return !(bg === 7 || bg >= 9);
}

/**
 * Whether SGR 3 (`CSI 3 m`) renders as italic rather than standout (reverse video).
 * `screen` and `screen-*` terminfo entries map `smso=\E[3m` with no `sitm`, so GNU screen
 * and tmux/byobu panes using `screen*` paint SGR 3 as reverse video instead of italics.
 */
export function italicsDefault(env: Env): boolean {
	const term = (env.TERM ?? "").toLowerCase();
	if (/^screen([-.]|$)/.test(term)) return false;
	const byobuTerm = (env.BYOBU_TERM ?? "").toLowerCase();
	// tmux/GNU screen still choose smso vs sitm from default-terminal / BYOBU_TERM even if shellrc overrides TERM.
	if (byobuTerm && /^screen([-.]|$)/.test(byobuTerm) && (env.TMUX || env.STY)) return false;
	return true;
}

export function capabilitiesFromEnv(env: Env, id: TerminalId): ThemeCapabilities {
	const colorterm = env.COLORTERM?.toLowerCase();
	// `WT_SESSION` also counts where the profile is not Windows Terminal's (SSH, a multiplexer inside it).
	// A local Windows console draws 24-bit color (conhost since Windows 10 1703, and Windows Terminal) but sets
	// neither `TERM` nor `COLORTERM`; Windows Terminal omits `WT_SESSION` when it adopts a console started elsewhere.
	const truecolor =
		TERMINAL_PROFILES[id].trueColor ||
		colorterm === "truecolor" ||
		colorterm === "24bit" ||
		Boolean(env.WT_SESSION) ||
		(process.platform === "win32" && !isSsh(env));
	const colors = truecolor ? 16_777_216 : (env.TERM ?? "").includes("256") ? 256 : 16;
	return {
		truecolor,
		colors,
		dark: darkFromColorFgBg(env) ?? true,
		emoji: emojiSupportFor(id, env),
		styledUnderlines: TERMINAL_PROFILES[id].styledUnderlines,
		italics: italicsDefault(env),
	};
}
