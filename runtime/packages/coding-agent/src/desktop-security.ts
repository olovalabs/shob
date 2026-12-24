import { text } from "./desktop-manage";
import { sessionSecurityCoordinator } from "./security/active";
import { SecurityStore } from "./security/store";
import type { AgentSession } from "./session/agent-session";
import { cfgSecurityEnabled } from "./tools/settings";

const PAGE = 12;

/** Never send raw bundles, credential metadata, evidence or local transcript paths to management. */
export async function security(
	session: AgentSession,
	action: string,
	p: Record<string, string>,
	_reload: () => Promise<void>,
	digest: (value: unknown) => string,
) {
	if (!cfgSecurityEnabled.get(session.settings)) {
		return { kind: "security", enabled: false, operations: [], scans: [] };
	}
	const page = Number(p.page ?? "1");
	if (!Number.isSafeInteger(page) || page < 1 || page > 1_000_000) return { fault: "Invalid security page." };
	const offset = (page - 1) * PAGE;
	const cwd = session.sessionManager.getCwd();
	const sessionId = session.sessionId;
	const current = () => !session.isDisposed && !session.isSessionTransitioning && session.sessionId === sessionId &&
		session.sessionManager.getCwd() === cwd && cfgSecurityEnabled.get(session.settings);
	if (!current()) return { fault: "The chat changed. Refresh first." };
	const store = await SecurityStore.openForCwd(cwd);
	if (action === "securityShow") {
		if (!p.id || !/^secscan_[a-zA-Z0-9]+$/.test(p.id)) return { fault: "Invalid scan ID." };
		const bundle = await store.getBundle(p.id);
		if (!bundle || !current()) return { fault: "This scan is no longer available. Refresh first." };
		const total = bundle.findings.length;
		return {
			kind: "security", enabled: true, operations: [], scans: [],
			detail: {
				id: p.id, page, total, more: offset + PAGE < total,
				findings: bundle.findings.slice(offset, offset + PAGE).map(finding => ({
					id: text(finding.id, 96), title: text(finding.title, 200), severity: finding.severity.level,
					disposition: finding.disposition.status, remediation: finding.remediation ? text(finding.remediation, 600) : undefined,
				})),
			},
		};
	}
	if (action !== "security" && action !== "securityCancel") return { fault: "Unknown security action." };
	const coordinator = sessionSecurityCoordinator(cwd, sessionId);
	const key = (op: { operationId: string; scanId: string }) => digest([sessionId, cwd, op.operationId, op.scanId]);
	let note: string | undefined;
	if (action === "securityCancel") {
		const operation = coordinator?.activeOperations().find(op => key(op) === p.key);
		if (!coordinator || !operation || !current() || !(await coordinator.cancel(operation.operationId))) {
			return { fault: "This operation is not running in this chat. Refresh first." };
		}
		note = "Cancellation requested.";
	}
	const { scans, total } = await store.scanHeaders(offset, PAGE);
	if (!current()) return { fault: "The chat changed. Refresh first." };
	const active = coordinator?.activeOperations() ?? [];
	return {
		kind: "security", enabled: true, note,
		pages: { page, total, more: offset + PAGE < total },
		operations: active.slice(0, 32).map(op => ({
			key: key(op), id: op.scanId, phase: op.phase, count: op.findingCount,
		})),
		remaining: Math.max(0, active.length - 32),
		scans: scans.map(scan => ({
			id: scan.id, status: scan.status, producer: text(scan.producer.name, 100), date: text(scan.createdAt, 32),
		})),
	};
}
