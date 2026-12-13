import type { Theme } from "@oh-my-pi/pi-tui/theme/contract";
import { bold, inverse, strikethrough, underline } from "@oh-my-pi/pi-tui/theme/theme";
import type { ExtensionTheme } from "./render-types";

const kExtensionTheme = Symbol("omp.extensionTheme");

/** pi-tui theme helpers extensions call on their theme. */
const THEME_HELPERS = new Map<PropertyKey, (text: string) => string>([
	["bold", bold],
	["underline", underline],
	["strikethrough", strikethrough],
	["inverse", inverse],
]);

interface ThemeWithFacade extends Theme {
	[kExtensionTheme]?: ExtensionTheme;
}

/**
 * `theme` as extensions receive it: the same theme (methods bound to it) plus
 * the attribute helpers (`bold`, `italic`, …). One facade per theme.
 */
export function extensionTheme(theme: ThemeWithFacade): ExtensionTheme {
	let facade = theme[kExtensionTheme];
	if (!facade) {
		const italicHelper = (text: string): string => theme.style("em", text);
		facade = new Proxy(theme, {
			get(target, prop) {
				if (prop === "italic") return italicHelper;
				const helper = THEME_HELPERS.get(prop);
				if (helper) return helper;
				const value = Reflect.get(target, prop, target);
				return typeof value === "function" ? value.bind(target) : value;
			},
			has: (target, prop) => prop === "italic" || THEME_HELPERS.has(prop) || Reflect.has(target, prop),
		}) as ExtensionTheme;
		theme[kExtensionTheme] = facade;
	}
	return facade;
}

