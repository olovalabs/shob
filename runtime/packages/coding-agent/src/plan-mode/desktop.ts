import { LSP_READONLY_ACTIONS } from "../lsp/servers";
import { unwrapHashlineHeaderPath } from "../tools/hashline-header-path";

// Only trusted built-ins are available in desktop Plan. File mutation tools still
// use Shob's canonical-path/symlink checks against the session artifact sandbox.
const planTools = new Set(["read", "find", "grep", "ls", "glob", "lsp", "write", "edit", "ask", "propose"]);
export const isDesktopPlanTool = (name: string): boolean => planTools.has(name);

export function desktopPlanToolRefusal(name: string, input: unknown, builtIn: boolean): string | undefined {
	if (!builtIn || !isDesktopPlanTool(name)) {
		return "Plan mode is read-only. Use the built-in inspection, plan artifact, or proposal tools.";
	}
	const args = input && typeof input === "object" ? input as Record<string, unknown> : {};
	if (name === "write" || name === "edit") {
		const path = typeof args.path === "string" ? unwrapHashlineHeaderPath(args.path) : "";
		if (!/^local:\/\/[A-Za-z0-9_-]+\.md$/i.test(path) || args.move || args.delete) {
			return "Plan mode: only session-local Markdown plan artifacts may be changed.";
		}
	}
	if (name === "lsp") {
		const action = typeof args.action === "string" ? args.action : "";
		if (!LSP_READONLY_ACTIONS.has(action) || args.apply === true ||
			(action === "diagnostics" && (typeof args.file !== "string" || !args.file.trim() || args.file.trim() === "*"))) {
			return "Plan mode: only LSP lookups and file diagnostics are allowed, not workspace checks or edits.";
		}
	}
}
