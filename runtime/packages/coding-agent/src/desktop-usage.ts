import { resolveUsedFraction, type Usage, type UsageLimit, type UsageReport, usageSubscriptionPlan } from "@shob/ai";
import { providerDisplayName } from "@shob/catalog/compat/auth";
import { sanitizeText } from "@shob/utils";
import { usageRefreshIntervalMs } from "./config/model-settings";
import { text } from "./desktop-manage";
import { sessionTreeAiu } from "./modes/agent-hub-runtime";
import type { AgentSession } from "./session/agent-session";
import { formatAiuCredits } from "./session/aiu-billing";
import { sessionSpend, spendSinceFork } from "./session/session-spend";
import {
	collapseSharedUsageReports,
	formatLimitTitle,
	isCriticalAllowance,
	shownWindowLabel,
	summarizeUsageResetCredits,
	usageUnavailable,
} from "./session/usage-display";
import { codexUsagePlan, reportMatchesActiveAccount, sessionActiveAccount } from "./slash-commands/helpers/active-oauth-account";

const MODEL_ROWS = 12;
const QUOTA_ROWS = 16;
const count = new Intl.NumberFormat("en-US", { maximumFractionDigits: 6 }).format;
const times = new Intl.DateTimeFormat(undefined, { dateStyle: "medium", timeStyle: "short" });

function line(value: string): string {
	return sanitizeText(text(value, 160).replace(/[\r\n\t]+/g, " ")).toWellFormed();
}

function dollars(value: number): string {
	if (value > 0 && value < 0.000001) return "<$0.000001";
	return `$${value.toFixed(6).replace(/(\.\d\d\d*?)0+$/, "$1")}`;
}

function localTime(ms: number | undefined): string | undefined {
	if (!ms || !Number.isFinite(new Date(ms).getTime())) return undefined;
	return times.format(ms);
}

type Tokens = Pick<Usage, "input" | "output" | "cacheRead" | "cacheWrite" | "totalTokens">;

function tokenBuckets(usage: Tokens, cost?: Usage["cost"]) {
	const prompt = usage.input + usage.cacheRead + usage.cacheWrite;
	const bucket = (key: "input" | "output" | "cacheRead" | "cacheWrite") =>
		cost ? `${count(usage[key])}  ·  ${dollars(cost[key])}` : count(usage[key]);
	return {
		total: count(usage.totalTokens),
		input: bucket("input"), output: bucket("output"), read: bucket("cacheRead"), write: bucket("cacheWrite"),
		cacheShare: prompt > 0 ? usage.cacheRead / prompt : undefined,
	};
}

interface ModelTotals extends Tokens {
	model: string;
	calls: number;
	missing: number;
	reasoning: number;
	hasReasoning: boolean;
	cost: Usage["cost"];
}

function accumulator(model: string): ModelTotals {
	return {
		model, calls: 0, missing: 0, input: 0, output: 0, cacheRead: 0, cacheWrite: 0, totalTokens: 0,
		reasoning: 0, hasReasoning: false,
		cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
	};
}

// Match the session index across compactions, including side calls. Task results are rollups, not model calls.
function modelBreakdown(session: AgentSession) {
	const entries = session.sessionManager.getEntriesView();
	const rows = new Map<string, ModelTotals>();
	const other = accumulator("Other models");
	let missing = 0;
	for (let i = entries.length - 1; i >= 0; i--) {
		const entry = entries[i]!;
		const call = entry.type === "model_usage" ? entry
			: entry.type === "message" && entry.message.role === "assistant" ? entry.message : undefined;
		if (!call) continue;
		const key = `${call.provider}/${call.model}`;
		let row = rows.get(key);
		if (!row) {
			if (rows.size < MODEL_ROWS) {
				row = accumulator(line(key));
				rows.set(key, row);
			} else row = other;
		}
		row.calls++;
		const usage = call.usage;
		if (!usage || usage.tokensMissing) {
			missing++;
			row.missing++;
			continue;
		}
		row.input += usage.input;
		row.output += usage.output;
		row.cacheRead += usage.cacheRead;
		row.cacheWrite += usage.cacheWrite;
		row.totalTokens += usage.totalTokens;
		if (usage.reasoningTokens !== undefined) {
			row.reasoning += usage.reasoningTokens;
			row.hasReasoning = true;
		}
		row.cost.input += usage.cost.input;
		row.cost.output += usage.cost.output;
		row.cost.cacheRead += usage.cost.cacheRead;
		row.cost.cacheWrite += usage.cost.cacheWrite;
		row.cost.total += usage.cost.total;
	}
	const models = [...rows.values()];
	if (other.calls) models.push(other);
	return {
		missing,
		models: models.map(row => ({
			model: row.model, calls: row.calls, missing: row.missing,
			tokens: tokenBuckets(row, row.cost), cost: dollars(row.cost.total),
			reasoning: row.hasReasoning ? count(row.reasoning) : undefined,
		})),
	};
}

function sessionTotals(session: AgentSession) {
	const usage = session.sessionManager.getUsageStatistics();
	const tree = session.getSubagentTreeSpend();
	const baseline = session.sessionManager.getForkBaseline();
	const spend = sessionSpend(usage.cost, usage.subagentCost, tree.cost, sessionTreeAiu(usage, tree));
	const current = spendSinceFork(spend, baseline);
	const overhead = usage.orchestrationInput + usage.orchestrationOutput + usage.orchestrationCacheRead;
	return {
		tokens: tokenBuckets(usage),
		overhead: overhead > 0 ? count(overhead) : undefined,
		premium: usage.premiumRequests > 0 ? count(usage.premiumRequests) : undefined,
		cost: dollars(spend.own + spend.subagents),
		subagents: spend.subagents > 0 ? dollars(spend.subagents) : undefined,
		sinceFork: baseline ? dollars(current.own + current.subagents) : undefined,
		credits: spend.aiu ? formatAiuCredits(spend.aiu, 4) : undefined,
		unknownCharges: spend.aiu?.unknownCalls ?? 0,
		...modelBreakdown(session),
	};
}

function quota(limit: UsageLimit) {
	const title = formatLimitTitle(limit);
	const window = shownWindowLabel(title, limit.window?.label ?? limit.scope.windowId);
	const { used, remaining, limit: cap, unit } = limit.amount;
	const fraction = resolveUsedFraction(limit)
		?? (remaining !== undefined && cap !== undefined && cap > 0 ? Math.max(0, 1 - remaining / cap) : undefined);
	const suffix = unit === "percent" ? "%" : unit === "unknown" ? "" : ` ${unit}`;
	const amount = (value: number) => unit === "usd" ? dollars(value) : `${count(value)}${suffix}`;
	const parts: string[] = [];
	if (fraction !== undefined) {
		const tenths = Math.round(fraction * 1000);
		parts.push(`${count(tenths / 10)}% used`);
		if (remaining === undefined || unit === "percent") parts.push(`${count(Math.max(0, 1000 - tenths) / 10)}% left`);
	}
	if (unit !== "percent" || fraction === undefined) {
		if (used !== undefined) parts.push(`${amount(used)} used`);
		if (cap !== undefined) parts.push(`${amount(cap)} limit`);
		if (remaining !== undefined) parts.push(`${amount(remaining)} left`);
	}
	const reset = localTime(limit.window?.resetsAt);
	// An explicitly allowed spend cap can still round to 100%.
	const exhausted = limit.status === "exhausted" ||
		((!limit.status || limit.status === "unknown") && fraction !== undefined && fraction >= 1);
	if (exhausted) parts.push("Exhausted");
	return {
		title: line(window ? `${title} · ${window}` : title),
		amount: parts.join(" · ") || "Amount unavailable", fraction,
		exhausted, warning: limit.status === "warning" || isCriticalAllowance(limit),
		reset: reset ? `${line(limit.window?.resetLabel ?? "Resets")} ${reset}` : undefined,
		note: limit.notes?.slice(0, 3).map(line).join(" · ") || undefined,
	};
}

function account(report: UsageReport, number: number, active: boolean, start: number, end: number) {
	const plan = usageSubscriptionPlan(report) ?? codexUsagePlan(report);
	const credits = summarizeUsageResetCredits(report.resetCredits);
	const expiry = credits?.soonestExpiry && localTime(Date.parse(credits.soonestExpiry));
	return {
		title: line(`${providerDisplayName(report.provider)} · Account ${number}${plan ? ` · ${plan}` : ""}`),
		active, checked: localTime(report.fetchedAt),
		note: report.notes?.slice(0, 3).map(line).join(" · ") || undefined,
		resets: credits?.bankedCount
			? `${credits.bankedCount} saved resets · ${credits.redeemableCount} usable now${expiry ? ` · First expiry ${expiry}` : ""}`
			: undefined,
		limits: report.limits.slice(start, end).map(quota),
	};
}

function providerPage(session: AgentSession, reports: UsageReport[], requestedPage: number) {
	const provider = session.model?.provider;
	const identity = provider && sessionActiveAccount(session.modelRegistry.authStorage, provider, session.sessionId);
	const display = collapseSharedUsageReports(reports);
	const total = display.reduce((sum, report) => sum + Math.max(1, report.limits.length), 0);
	const page = Math.min(requestedPage, Math.max(1, Math.ceil(total / QUOTA_ROWS)));
	const offset = (page - 1) * QUOTA_ROWS;
	const accounts = [];
	let cursor = 0;
	let matched = false;
	let found = false;
	// Show this pane's provider first without mutating the session's cached reports.
	for (const current of [true, false]) {
		for (const [index, report] of display.entries()) {
			if ((report.provider === provider) !== current) continue;
			const active = current && !!identity && reportMatchesActiveAccount(report, identity);
			found ||= current;
			matched ||= active;
			const end = cursor + Math.max(1, report.limits.length);
			if (cursor < offset + QUOTA_ROWS && end > offset) {
				accounts.push(account(report, index + 1, active, Math.max(0, offset - cursor), offset + QUOTA_ROWS - cursor));
			}
			cursor = end;
		}
	}
	let unavailable: string | undefined;
	if (provider && !found) unavailable = `${line(providerDisplayName(provider))}: ${usageUnavailable(provider)}. The provider may not expose quotas for this login.`;
	else if (identity && !matched) unavailable = "No quota could be attributed to this pane’s active account.";
	else if (!total) unavailable = "No provider quotas reported.";
	return { page, total, more: offset + QUOTA_ROWS < total, accounts, unavailable };
}

async function loadQuotas(session: AgentSession, action: string, page: number) {
	if (action === "usagePage") return providerPage(session, session.cachedUsageReports ?? [], page);
	const signal = AbortSignal.timeout(8_000);
	let reports: UsageReport[] | null;
	try {
		if (action === "usageRefresh" || usageRefreshIntervalMs(session.settings) === null) {
			await session.modelRegistry.authStorage.usage.invalidate(undefined, signal);
		}
		reports = await session.fetchUsageReports(signal);
	} catch {
		return {
			page: 1, total: 0, more: false, accounts: [],
			unavailable: signal.aborted ? "Quota request timed out. Retry to check provider limits."
				: "Provider quotas unavailable. Check your connection and sign-in, then retry.",
		};
	}
	return providerPage(session, reports ?? [], 1);
}

export async function usage(
	session: AgentSession, action: string, p: Record<string, string>,
	_reloadPluginState: () => Promise<void>, _digest: (value: unknown) => string,
) {
	if (action !== "usage" && action !== "usageRefresh" && action !== "usagePage") return { fault: "Unknown usage action." };
	const page = Number(p.page ?? "1");
	if (!Number.isSafeInteger(page) || page < 1) return { fault: "Invalid quota page." };
	const sessionId = session.sessionId;
	const [quotas] = await Promise.all([loadQuotas(session, action, page), session.hydratePersistedSubagents()]);
	if (session.sessionId !== sessionId) return { fault: "This chat changed. Refresh first." };
	const model = session.model;
	const tier = model && session.effectiveServiceTier(model);
	const active = session.isFastModeActive();
	const multiplier = active && (tier === "priority" || tier === "ultrafast") ? model?.serviceTierCost?.[tier] : undefined;
	const configured = session.configuredThinkingLevel();
	const effective = session.thinkingLevel;
	const limit = session.getUsageLimitState();
	const reset = limit?.resetsAtSec && localTime(limit.resetsAtSec * 1000);
	return {
		kind: "usage", model: model && line(`${model.provider}/${model.id}`),
		reasoning: configured && effective && configured !== effective ? `${configured} · ${effective}` : effective ?? configured ?? "Default",
		fast: { active, enabled: session.isFastModeEnabled(), supported: session.isFastModeSupported(), tier, multiplier },
		limit: limit ? `${limit.stage === "wrap_up" ? "Wrap-up allowance" : "Low-priority service"}${reset ? ` · Resets ${reset}` : ""}` : undefined,
		...sessionTotals(session), ...quotas,
	};
}
