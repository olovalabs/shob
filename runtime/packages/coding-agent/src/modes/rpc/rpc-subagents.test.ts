import { expect, test } from "bun:test";
import * as path from "node:path";
import { AgentRegistry } from "../../registry/agent-registry";
import { resolveHubTarget, rpcHubRows } from "./rpc-subagents";

test("hub revival binds the root, transcript and generation, never an advisor or replacement", () => {
	const registry = new AgentRegistry();
	const root = { sessionFile: path.resolve("root.jsonl"), sessionManager: { getSessionId: () => "root" } };
	const parked = {
		id: "Scout", displayName: "Scout", kind: "sub", session: null, status: "parked",
		sessionFile: path.resolve("root/Scout.jsonl"), history: { rootSessionId: "root", directCost: 0.012 },
	} as const;
	const scout = registry.register(parked);
	const advisor = registry.register({ ...parked, id: "Audit", kind: "advisor", sessionFile: path.resolve("root/Audit.jsonl") });
	registry.register({ ...parked, id: "Escape", sessionFile: path.resolve("root-other/Escape.jsonl") });
	registry.register({ ...parked, id: "Old", history: { rootSessionId: "another" } });
	const rows = rpcHubRows(root, registry);
	expect(rows.map(row => [row.id, row.canMessage, row.cost])).toEqual([["Scout", true, 0.012], ["Audit", false, 0.012]]);
	const target = { rootSessionId: "root", generation: scout.generation, sessionFile: parked.sessionFile };
	expect(resolveHubTarget(root, "Scout", target, registry)).toBe(scout);
	expect(resolveHubTarget(root, "Scout", { ...target, rootSessionId: "another" }, registry)).toBeUndefined();
	expect(resolveHubTarget(root, "Scout", { ...target, sessionFile: path.resolve("other/Scout.jsonl") }, registry)).toBeUndefined();
	expect(resolveHubTarget(root, "Audit", { ...target, generation: advisor.generation, sessionFile: advisor.sessionFile! }, registry)).toBeUndefined();
	registry.register(parked);
	expect(resolveHubTarget(root, "Scout", target, registry)).toBeUndefined();
});
