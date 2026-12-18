import { type DelegationBias, resolveDelegationBias } from "@shob/catalog/compat/delegation";
import type { ToolSession } from "..";

/**
 * Delegation bias of the session's active model, for tool descriptions that
 * nudge toward subagents; `balanced` before a model is bound.
 */
export function sessionDelegationBias(session: ToolSession): DelegationBias {
	const model = session.getActiveModel?.();
	return model ? resolveDelegationBias(model) : "balanced";
}
