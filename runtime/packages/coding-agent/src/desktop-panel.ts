import { runLocalDesktop } from "./desktop-local";
import { COMPUTER_PRELUDE, switchPrelude } from "./eval/mentionable-preludes";
import type { AgentSession } from "./session/agent-session";
import { approvalRestrictions, resolveApproval, resolveApprovalFromContext } from "./tools/approval";
import { revokeComputerControlForOwner } from "./tools/computer/owner-state";

const REVIEW_MS = 120_000;
type Digest = (value: unknown) => string;
type Params = Record<string, string>;

interface Target {
	key: string;
	focusable: boolean;
}

interface View {
	identity: string;
	policy: string;
	nonce: string;
	expires: number;
	windows: Map<string, Target>;
	computer?: string;
}

// The latest view owns at most eight window choices. No titles or AX content are retained here.
const views = new WeakMap<AgentSession, View>();
const stale = "This desktop review is no longer current. Refresh or list windows again.";
const busy = "Wait for this turn to finish before using the desktop panel.";

function identity(session: AgentSession, digest: Digest): string {
	return digest([
		session.getEvalKernelOwnerId(), session.sessionManager.getSessionId(), session.sessionId,
		session.sessionManager.getCwd(),
	]);
}

function policy(session: AgentSession, p: Params) {
	const settings = session.settings;
	const { approvalMode, userPolicies } = resolveApprovalFromContext({ settings });
	const restrictions = approvalRestrictions(settings, session.sessionManager.getCwd());
	const read = resolveApproval({ name: "computer", approval: "read" }, undefined, approvalMode, userPolicies, undefined, restrictions).policy;
	const exec = resolveApproval({ name: "computer", approval: "exec" }, undefined, approvalMode, userPolicies, undefined, restrictions).policy;
	const control = resolveApproval({ name: "computer.control", approval: "exec" }, undefined, approvalMode, userPolicies).policy;
	const planning = p.planning === "true" || session.getPlanModeState()?.enabled === true;
	const trusted = (p.permission === "ask" || p.permission === "auto" || p.permission === "full") &&
		(p.planning === "true" || p.planning === "false");
	const configured = COMPUTER_PRELUDE.setting.get(settings);
	const sessionBlock = !trusted ? "Desktop permissions are unavailable in this chat."
		: session.isStreaming || session.isCompacting ? busy : undefined;
	const observationBlock = sessionBlock ?? (read === "deny" ? "Desktop observation is blocked by your computer tool policy." : undefined);
	const focusBlock = observationBlock ?? (planning ? "Window focus is unavailable in Plan mode."
		: p.permission === "full" ? "Switch out of Full access to focus windows from Shob."
		: exec === "deny" || control === "deny" ? "Window focus is blocked by your computer tool policy." : undefined);
	const optInBlock = focusBlock ?? (read !== "prompt" || exec !== "prompt"
		? "To enable agent computer use, set the computer tool’s approval policy to prompt for both reads and actions (tools.approval.computer: prompt)."
		: undefined);
	return {
		configured,
		observationBlock,
		focusBlock,
		computerBlock: configured ? sessionBlock : optInBlock,
		revision: JSON.stringify([p.permission, p.planning, planning, read, exec, control, configured]),
	};
}

export async function desktop(
	session: AgentSession, action: string, p: Params, _reload: () => Promise<void>, digest: Digest,
): Promise<Record<string, unknown>> {
	const initial = policy(session, p);
	const prior = views.get(session);
	const sessionIdentity = identity(session, digest);
	const review = prior && prior.identity === sessionIdentity && prior.policy === initial.revision &&
		performance.now() < prior.expires ? prior : undefined;
	let target: Target | undefined;
	let enable = false;

	switch (action) {
		case "desktop": break;
		case "desktopWindows":
			if (initial.observationBlock) return { fault: initial.observationBlock };
			break;
		case "desktopInspect":
		case "desktopFocus": {
			const block = action === "desktopFocus" ? initial.focusBlock : initial.observationBlock;
			if (block) return { fault: block };
			target = review?.windows.get(p.key ?? "");
			if (!target) return { fault: stale };
			if (action === "desktopFocus" && !target.focusable) return { fault: "This window cannot be identified by its label." };
			break;
		}
		case "desktopComputer":
			if (initial.computerBlock) return { fault: initial.computerBlock };
			enable = !initial.configured;
			if (!review?.computer || p.revision !== review.computer || p.value !== (enable ? "on" : "off")) {
				return { fault: stale };
			}
			break;
		default: return { fault: "Unknown desktop action." };
	}

	const view: View = {
		identity: sessionIdentity, policy: initial.revision, nonce: crypto.randomUUID(), expires: 0,
		windows: new Map(),
	};
	views.set(session, view);
	const owns = () => views.get(session) === view && identity(session, digest) === sessionIdentity;
	const current = () => owns() && !session.isStreaming && !session.isCompacting &&
		policy(session, p).revision === initial.revision;
	const filter = p.filter?.trim();
	const request = action === "desktopWindows" ? (filter ? { action: "windows", filter } : { action: "windows" })
		: target ? { action: action === "desktopFocus" ? "focus" : "inspect", key: target.key }
		: (action === "desktop" && !initial.observationBlock) || enable ? { action: "check" }
		: undefined;
	const result = request ? await runLocalDesktop(request, undefined, current)
		: { message: initial.observationBlock ?? "", access: undefined, windows: undefined };
	let message = result.message;
	if (action === "desktopComputer") {
		if (enable && !result.access) return { fault: message };
		if (!current()) return { fault: stale };
		if (!switchPrelude(session, COMPUTER_PRELUDE, enable)) {
			return { fault: "The computer prelude is unavailable in this chat." };
		}
		if (!enable) await revokeComputerControlForOwner(session.getEvalKernelOwnerId());
		message = enable ? "Agent computer use is enabled for this chat." : "Agent computer use is off for this chat.";
	}

	if (!owns()) return { fault: stale };
	const state = policy(session, p);
	if (result.windows?.length && (state.observationBlock || state.revision !== initial.revision)) return { fault: stale };
	const listed = result.windows ?? [];
	const windows = listed.map((window, index) => {
		const token = digest([view.nonce, "window", window.key]);
		const focusable = target?.focusable ??
			(window.label !== "Untitled" && !listed.some((other, i) => index !== i && other.label === window.label));
		view.windows.set(token, { key: window.key, focusable });
		return { key: token, label: window.label, focusable };
	});
	view.policy = state.revision;
	view.expires = performance.now() + REVIEW_MS;
	const computerBlock = state.computerBlock ?? (!state.configured && !result.access
		? "Check desktop availability before enabling agent computer use." : undefined);
	if (!computerBlock) view.computer = digest([view.nonce, "computer", state.configured]);

	return {
		kind: "desktop",
		access: result.access,
		status: action === "desktopInspect" && windows[0] ? "" : message,
		inspection: action === "desktopInspect" && windows[0] ? { label: windows[0].label, body: message } : undefined,
		windows,
		listBlocked: state.observationBlock,
		focusBlocked: state.focusBlock,
		computerConfigured: state.configured,
		computerActive: state.configured && session.getEvalPreludes().some(prelude => prelude.name === COMPUTER_PRELUDE.name),
		computerBlocked: computerBlock,
		computerRevision: view.computer,
	};
}
