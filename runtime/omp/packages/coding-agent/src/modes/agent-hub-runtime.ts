import { type AgentCostSnapshot, type AgentTreeSpend, aggregateCost } from "./view-model/overlays/agent-hub-projection";
import type { ObservableSession, SessionObserverRegistry } from "../task/session-observer-registry";
import { type AgentRef, MAIN_AGENT_ID } from "../registry/agent-registry";
import { isSessionTreeRef } from "../registry/persisted-agents";
import { type AiuTotals, sessionAiu } from "../session/aiu-billing";
import type { UsageStatistics } from "../session/session-entries";

/**
 * Agent Hub spend (dollars and AI credits) for the main session's subagent tree
 * (descendants included). Excludes the main session's own advisors, which the
 * status line bills separately. With `rootSessionId`, a ref whose record names
 * its main session (`history.rootSessionId`, written at spawn and restore)
 * counts when that is `rootSessionId`, with or without a transcript (a run with
 * no session keeps its subagents' transcripts outside any session tree). Any
 * other ref with a transcript counts only inside `rootSessionFile`'s artifacts
 * tree (the process-global registry keeps earlier sessions' agents); a
 * file-less one counts only while this session's observer tracks it, so
 * without `observers` only transcript-backed refs count.
 */
export function sumSubagentTreeCost(args: {
	refs: readonly AgentRef[];
	observers?: SessionObserverRegistry;
	rootSessionFile: string | undefined;
	/** Id of the main session whose tree is summed; undefined for a subagent's own tree. */
	rootSessionId?: string;
	sessionCosts: WeakMap<object, AgentCostSnapshot>;
}): AgentTreeSpend {
	const { observers, rootSessionFile, rootSessionId, sessionCosts } = args;
	const rows: AgentRef[] = [];
	const observedById = new Map<string, ObservableSession>();
	// Multi-session hosts (ACP, SDK) register each root as `kind: "main"` under
	// its own id, not `MAIN_AGENT_ID`. A root and its advisors are billed apart
	// from the tree, and a root's transcript always belongs to itself. A `main`
	// session that names this tree's root (a security scan) is a member, not a root.
	const mainIds = new Set([MAIN_AGENT_ID]);
	for (const ref of args.refs) {
		if (ref.kind === "main" && (rootSessionId === undefined || ref.history?.rootSessionId !== rootSessionId)) {
			mainIds.add(ref.id);
		}
	}
	for (const ref of args.refs) {
		if (mainIds.has(ref.id)) continue;
		if (ref.kind === "advisor" && mainIds.has(ref.parentId ?? MAIN_AGENT_ID)) continue;
		const observed = observers?.getSession(ref.id);
		const refRootSessionId = ref.history?.rootSessionId;
		const inTree =
			rootSessionId !== undefined && refRootSessionId !== undefined
				? refRootSessionId === rootSessionId
				: ref.sessionFile
					? Boolean(rootSessionFile) && isSessionTreeRef(ref, rootSessionFile)
					: observed !== undefined;
		if (!inTree) continue;
		rows.push(ref);
		if (observed) observedById.set(ref.id, observed);
	}
	return aggregateCost({ rows, observedById, sessionCosts });
}

/**
 * A session's server-reported AI credits: its own recorded calls (`usage`, its usage index) plus
 * its subagent tree's (`tree`, from {@link sumSubagentTreeCost}). Undefined until a call reported
 * a charge or missed its frame.
 */
export function sessionTreeAiu(
	usage: Pick<UsageStatistics, "aiuNano" | "aiuUnknownCalls">,
	tree: AgentTreeSpend,
): AiuTotals | undefined {
	return sessionAiu({ nano: usage.aiuNano, unknownCalls: usage.aiuUnknownCalls }, tree.aiu);
}
