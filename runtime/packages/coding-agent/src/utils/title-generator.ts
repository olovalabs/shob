/**
 * Generate session titles using a smol, fast model.
 */
import {
	type Api,
	type AssistantMessage,
	completeSimple,
	type Message,
	type Model,
	retryTransientCompletion,
} from "@shob/ai";
import { MarkupHealingScanner } from "@shob/ai/utils/stream-markup-healing";
import { logger, prompt } from "@shob/utils";
import { cfgOffline } from "../config/auxiliary-model-policy";
import type { ModelRegistry } from "../config/model-registry";
import { roleCandidatePool } from "../config/model-roles";
import { formatModelStringWithRouting } from "../config/model-resolver";
import { collectOnlineTinyCandidates, expandOnlineTinyModelFallbacks } from "../tiny/online-candidates";
import type { Settings } from "../config/settings";
import titleMarkerInstruction from "../prompts/system/title-marker-instruction.md" with { type: "text" };
import titleSystemPrompt from "../prompts/system/title-system.md" with { type: "text" };
import { cfgRetryModelFallback } from "../session/settings";
import { isLowSignalTitleInput, isNoTitleSentinel, normalizeGeneratedTitle } from "../tiny/text";
import { tinyTitleClient } from "../tiny/title-client";
import { currentTheme } from "@shob/text-ui/theme/runtime";
import { formatTitleUserMessage } from "../tiny/message-preproc";

const TITLE_SYSTEM_PROMPT = prompt.render(titleSystemPrompt);
const TITLE_MARKER_INSTRUCTION = prompt.render(titleMarkerInstruction);

/** The example replies (`<title>…</title>`) the default title prompt shows, lowercased. */
const TITLE_SYSTEM_EXAMPLE_TITLES = new Set(
	Array.from(TITLE_SYSTEM_PROMPT.matchAll(/<title>([^<\n]+)<\/title>/gi), ([, title]) => title.trim().toLowerCase()),
);

/**
 * Whether `title` repeats an example from the default title prompt. Small title
 * models copy the example closest to their input (a long replan `<chat>` copied
 * the multi-step example into every session), so such a reply names nothing and
 * is discarded. Custom prompts are exempt: short-name prompts such as `/tan`'s
 * show examples that are often the right answer.
 */
function copiesPromptExample(title: string, customSystemPrompt: string | undefined): boolean {
	return customSystemPrompt === undefined && TITLE_SYSTEM_EXAMPLE_TITLES.has(title.trim().toLowerCase());
}

// Cover the "backend ignores `disableReasoning`" case unconditionally: the
// static `model.reasoning` catalog flag can't distinguish a thinking model that
// was declared with `reasoning: false` (e.g. Qwen3 served locally via llama.cpp,
// whose bundled jinja chat template forces `enable_thinking: true`) from one
// that never emits thinking. `maxTokens` is a hard cap, not a target — the
// happy-path completion still returns in a handful of tokens, so raising the
// ceiling costs nothing when thinking is genuinely suppressed and keeps the
// `<title>` marker output reachable when it isn't (issue #4355).
const TITLE_MAX_TOKENS = 1024;

/** Matches the title the model wraps in `<title>...</title>`. */
const TITLE_MARKER_GLOBAL_RE = /<title>([\s\S]*?)<\/title>|<title\s*\/>|<title>\s*$/gi;
const TITLE_VISIBILITY_SENTINEL = "\uE000omp-title-visible\uE000";
const THINKING_TAG_ENVELOPE_RE = /<(think|thinking|reasoning)>\s*[\s\S]*?<\/\1>/gi;
const THINKING_FENCE_ENVELOPE_RE = /```(?:thinking|reasoning)\b[\s\S]*?```/gi;
const LEADING_THINKING_TAG_RE = /^\s*<(think|thinking|reasoning)>\s*[\s\S]*?<\/\1>\s*/i;
const LEADING_THINKING_FENCE_RE = /^\s*```(?:thinking|reasoning)\b[\s\S]*?```\s*/i;
const LEADING_PROSE_THINKING_PREAMBLE_RE =
	/^[ \t]*(?:(?:here(?:['’]s| is)[ \t]+(?:a|the|my)[ \t]+)|my[ \t]+)?(?:thinking|thought|reasoning)[ \t]+process[ \t]*:?[ \t]*(?:\r?\n|$)/i;

function getTitleModels(registry: ModelRegistry, settings: Settings, currentModel?: Model<Api>): Model<Api>[] {
	const offline = cfgOffline.get(settings);
	if (offline && !currentModel?.provider) return [];
	const availableModels = roleCandidatePool("tiny", settings, registry);
	if (availableModels.length === 0) return [];

	const models = collectOnlineTinyCandidates(["tiny", "commit", "smol"], settings, availableModels).map(
		candidate => candidate.model,
	);
	if (offline) {
		const seen = new Set(models.map(formatModelStringWithRouting));
		const sameProviderModels = availableModels.filter(model => model.provider === currentModel?.provider);
		for (const { model } of collectOnlineTinyCandidates(["tiny", "commit", "smol"], settings, sameProviderModels)) {
			const key = formatModelStringWithRouting(model);
			if (seen.has(key)) continue;
			seen.add(key);
			models.push(model);
		}
	}
	if (
		currentModel &&
		(models.length === 0 ||
			(offline && !models.some(model => model.provider === currentModel.provider)) ||
			cfgRetryModelFallback.get(settings) !== false) &&
		!models.some(model => formatModelStringWithRouting(model) === formatModelStringWithRouting(currentModel))
	) {
		// Append currentModel and expand its own chain separately — never merge it
		// into the tiny/commit/smol role collection (that would apply role defaults).
		const seen = new Set(models.map(formatModelStringWithRouting));
		for (const model of expandOnlineTinyModelFallbacks(currentModel, settings, availableModels)) {
			const key = formatModelStringWithRouting(model);
			if (seen.has(key)) continue;
			seen.add(key);
			models.push(model);
		}
	}
	return offline ? models.filter(model => model.provider === currentModel?.provider) : models;
}

/**
 * Receives each title request that ran, with the user-turn text it was sent, for the caller's
 * usage ledger: every attempt a provider billed, and a local model's title, which bills nothing.
 * Must not throw: accounting never fails a title.
 */
export type TitleUsageReporter = (message: AssistantMessage, prompt: string) => void;

/** Hand one title attempt to the caller's ledger. Best-effort: accounting never fails a title. */
function reportTitleAttempt(
	onUsage: TitleUsageReporter | undefined,
	message: AssistantMessage,
	prompt: string,
	context: Record<string, unknown>,
): void {
	try {
		onUsage?.(message, prompt);
	} catch (err) {
		logger.debug("title-generator: usage report failed", {
			...context,
			error: err instanceof Error ? err.message : String(err),
		});
	}
}

/** An assistant message for `model` that no provider metered: an assistant prefill, or a local worker's reply. */
export function unmeteredMessage(model: Model<Api>, text: string): AssistantMessage {
	return {
		role: "assistant",
		content: [{ type: "text", text }],
		api: model.api,
		provider: model.provider,
		model: model.id,
		usage: {
			input: 0,
			output: 0,
			cacheRead: 0,
			cacheWrite: 0,
			totalTokens: 0,
			cost: { input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0 },
		},
		stopReason: "stop",
		timestamp: Date.now(),
	};
}

/**
 * Generate a title for a session based on the first user message.
 *
 * @param firstMessage The first user message
 * @param registry Model registry
 * @param settings Settings used to resolve the smol role
 * @param sessionId Optional session id for sticky API key selection
 * @param currentModel Current model (used to derive title model)
 * @param metadataResolver Optional resolver evaluated after credential selection
 *   to produce request metadata (e.g. user_id for session attribution). Using a
 *   resolver instead of a pre-evaluated value ensures the metadata's account_uuid
 *   reflects the credential actually selected for this request.
 * @param customSystemPrompt Optional title-specific system prompt override
 * @param signal Session-lifecycle cancellation for background title requests
 * @param credentialSourceSessionId Optional foreground session whose selected
 *   OAuth credential should seed an isolated title-request session.
 * @param onUsage Optional reporter for every title attempt the provider billed
 *   and for a local model's title, so the caller can journal the request on
 *   the session's cost ledger.
 */
export async function generateSessionTitle(
	firstMessage: string,
	registry: ModelRegistry,
	settings: Settings,
	sessionId?: string,
	currentModel?: Model<Api>,
	metadataResolver?: (provider: string) => Record<string, unknown> | undefined,
	customSystemPrompt?: string,
	signal?: AbortSignal,
	credentialSourceSessionId?: string,
	onUsage?: TitleUsageReporter,
): Promise<string | null> {
	// Defer titling for greetings / acknowledgements / empty input. The default
	// tiny title model can't reliably decline trivial input, so this happens
	// deterministically before any model is invoked; the caller retries on the
	// next user message while the session stays unnamed.
	if (isLowSignalTitleInput(firstMessage)) {
		logger.debug("title-generator: skipped low-signal input", { titleSessionId: sessionId, reason: "low-signal" });
		return null;
	}

	const models = getTitleModels(registry, settings, currentModel);
	const firstModel = models[0];
	if (!firstModel) {
		logger.warn("title-generator: no title model found", { titleSessionId: sessionId, reason: "no-title-model" });
		return null;
	}

	const titleSystemPrompt = customSystemPrompt?.trim() || undefined;
	if (firstModel.api !== "local-inference") {
		return generateTitleOnlineWithModels(
			firstMessage,
			models,
			registry,
			sessionId,
			metadataResolver,
			signal,
			titleSystemPrompt,
			credentialSourceSessionId,
			onUsage,
		);
	}

	// A local role selection is an explicit no-billing boundary. If the worker
	// fails (download missing, runtime crash, abort, or no output), leave the
	// session untitled rather than advancing into a paid fallback candidate.
	try {
		const started = performance.now();
		let localTitle: string | null;
		if (signal) {
			localTitle = await tinyTitleClient.generate(
				firstModel.id,
				firstMessage,
				titleSystemPrompt ? { signal, systemPrompt: titleSystemPrompt } : { signal },
			);
		} else if (titleSystemPrompt) {
			localTitle = await tinyTitleClient.generate(firstModel.id, firstMessage, {
				systemPrompt: titleSystemPrompt,
			});
		} else {
			localTitle = await tinyTitleClient.generate(firstModel.id, firstMessage);
		}
		if (!localTitle) {
			logger.warn("title-generator: local tiny model produced no title; skipping (no online fallback)", {
				titleSessionId: sessionId,
				model: firstModel.id,
				reason: "local-no-output",
			});
			return null;
		}
		// A null result may never have reached the worker (failed model, abort), so only a
		// produced title is journaled.
		reportTitleAttempt(
			onUsage,
			{ ...unmeteredMessage(firstModel, localTitle), duration: Math.round(performance.now() - started) },
			formatTitleUserMessage(firstMessage),
			{ titleSessionId: sessionId, model: firstModel.id },
		);
		if (copiesPromptExample(localTitle, titleSystemPrompt)) {
			logger.debug("title-generator: local tiny model copied a prompt example; skipping", {
				titleSessionId: sessionId,
				model: firstModel.id,
				title: localTitle,
				reason: "copied-example",
			});
			return null;
		}
		return localTitle;
	} catch (err) {
		logger.warn("title-generator: local tiny model errored; skipping (no online fallback)", {
			titleSessionId: sessionId,
			model: firstModel.id,
			error: err instanceof Error ? err.message : String(err),
		});
		return null;
	}
}

async function generateTitleOnlineWithModels(
	firstMessage: string,
	models: Model<Api>[],
	registry: ModelRegistry,
	sessionId?: string,
	metadataResolver?: (provider: string) => Record<string, unknown> | undefined,
	signal?: AbortSignal,
	customSystemPrompt?: string,
	credentialSourceSessionId?: string,
	onUsage?: TitleUsageReporter,
): Promise<string | null> {
	const titleSystemPrompt = customSystemPrompt?.trim() || undefined;
	// The model is always asked to wrap the title in `<title>...</title>` and
	// the title is parsed from text. A forced `set_title` tool call was the old
	// scheme, but hosts that ignore or reject forced `tool_choice` then echoed
	// the prompt's `{"title": ...}` JSON example verbatim as the session title;
	// markers work uniformly everywhere.
	const systemPrompt = titleSystemPrompt ? [titleSystemPrompt, TITLE_MARKER_INSTRUCTION] : [TITLE_SYSTEM_PROMPT];
	const userMessage = formatTitleUserMessage(firstMessage);

	for (const model of models) {
		const modelName = `${model.provider}/${model.id}`;
		const modelContext = {
			titleSessionId: sessionId,
			provider: model.provider,
			id: model.id,
			model: modelName,
		};
		logger.debug("title-generator: start", modelContext);

		if (signal?.aborted) {
			logger.debug("title-generator: aborted before attempt", {
				...modelContext,
				reason: "aborted",
			});
			return null;
		}

		try {
			if (credentialSourceSessionId && sessionId && credentialSourceSessionId !== sessionId) {
				const foregroundCredential = registry.authStorage.oauth
					.accounts(model.provider, credentialSourceSessionId)
					.find(account => account.active);
				if (foregroundCredential) {
					registry.authStorage.sessions.pin(model.provider, sessionId, foregroundCredential.credentialId);
				}
			}
			const apiKey = await registry.getApiKey(model, sessionId);
			if (!apiKey) {
				logger.warn("title-generator: no API key", { ...modelContext, reason: "missing-api-key" });
				continue;
			}
			if (signal?.aborted) {
				logger.debug("title-generator: aborted after credential", {
					...modelContext,
					reason: "aborted",
				});
				return null;
			}
			// Resolve metadata after getApiKey so the session-sticky credential for this
			// request is already recorded; metadataResolver can then return the correct
			// account_uuid rather than the snapshot-at-call-site value.
			const metadata = metadataResolver?.(model.provider);

			// Title generation is a 3-7 word task, but the ceiling has to survive
			// backends that ignore `disableReasoning` (see TITLE_MAX_TOKENS above).
			const maxTokens = TITLE_MAX_TOKENS;
			logger.debug("title-generator: request", { ...modelContext, maxTokens });

			const messages: Message[] = [{ role: "user", content: userMessage, timestamp: Date.now() }];
			// Open the `<title>` marker as a trailing assistant turn on hosts that continue it
			// verbatim. Some Ollama chat templates (LFM2.5) open a reasoning channel regardless
			// of the disable flag, burning the whole output budget on thinking and never emitting
			// a title. Committing the marker first skips the reasoning channel entirely.
			if (model.supportsAssistantPrefill) messages.push(unmeteredMessage(model, "<title>"));

			const response = await retryTransientCompletion(
				async () => {
					const message = await completeSimple(
						model,
						{
							systemPrompt,
							messages,
						},
						{
							apiKey: registry.resolver(model, sessionId),
							sessionId,
							maxTokens,
							disableReasoning: true,
							// Greedy decode: titling is extraction, not generation. Backends that
							// default temperature high (e.g. Ollama's 0.8) otherwise garble names
							// from the message ("hashline" → "HasHroshi"). Providers whose models
							// reject sampling params drop this via `supportsSamplingParams`.
							temperature: 0,
							metadata,
							signal,
						},
					);
					// Every attempt that reached the provider was billed, failures included,
					// so a transient retry must not discard the attempt it replaced.
					reportTitleAttempt(onUsage, message, userMessage, modelContext);
					return message;
				},
				{ signal, provider: model.provider, baseUrl: model.baseUrl },
			);

			if (response.stopReason === "aborted" || signal?.aborted) {
				logger.debug("title-generator: aborted", {
					...modelContext,
					reason: "aborted",
					stopReason: response.stopReason,
				});
				return null;
			}

			if (response.stopReason === "error") {
				logger.warn("title-generator: response error", {
					...modelContext,
					reason: "provider-response-error",
					stopReason: response.stopReason,
					errorMessage: response.errorMessage,
				});
				continue;
			}

			const extractedTitle = extractGeneratedTitle(response.content);
			const normalized = normalizeGeneratedTitle(extractedTitle, firstMessage);
			const copiedExample = normalized !== null && copiesPromptExample(normalized, titleSystemPrompt);
			const title = copiedExample ? null : normalized;

			if (!title) {
				logger.debug("title-generator: no title returned", {
					...modelContext,
					reason:
						extractedTitle === null ? "model-returned-none" : copiedExample ? "copied-example" : "invalid-title",
					usage: response.usage,
					stopReason: response.stopReason,
				});
				if (extractedTitle === null) return null;
				continue;
			}

			logger.debug("title-generator: success", {
				...modelContext,
				title,
				usage: response.usage,
				stopReason: response.stopReason,
			});

			return title;
		} catch (err) {
			if (signal?.aborted || (err instanceof Error && (err.name === "AbortError" || err.name === "TimeoutError"))) {
				logger.debug("title-generator: aborted", {
					...modelContext,
					reason: "aborted",
					error: err instanceof Error ? err.message : String(err),
				});
				return null;
			}
			logger.warn("title-generator: error", {
				...modelContext,
				reason: "exception",
				error: err instanceof Error ? err.message : String(err),
			});
		}
	}
	return null;
}

function extractGeneratedTitle(contentBlocks: AssistantMessage["content"]): string | null {
	let textTitle = "";
	for (const content of contentBlocks) {
		if (content.type === "text") {
			textTitle += content.text;
		}
	}
	// Stay lenient: prefer the first closed title marker in visible text, then
	// fall back to a plain sentence after stripping only known leading leaked
	// thinking envelopes plus any stray/unclosed title tag fragment. Reject a
	// prose thinking preamble only on the markerless path: a later marked title
	// remains authoritative.
	// A closed marker with nothing in it (`<title/>`) or the sentinel is a decline
	// (null); an unclosed trailing `<title>` is a cut-off reply, not a decline.
	const marked = extractVisibleMarkedTitle(textTitle);
	let candidate: string;
	if (marked) {
		candidate = marked.content;
	} else {
		candidate = stripLeadingLeakedThinkingMarkup(textTitle)
			.replace(/<\/?title>/gi, "")
			.trim();
		if (LEADING_PROSE_THINKING_PREAMBLE_RE.test(candidate)) return "";
	}
	const title = unwrapJsonTitle(candidate);
	if (marked?.closed && !title.trim()) return null;
	return isNoTitleSentinel(title) ? null : title;
}

function extractVisibleMarkedTitle(text: string): { content: string; closed: boolean } | undefined {
	TITLE_MARKER_GLOBAL_RE.lastIndex = 0;
	let marker: RegExpExecArray | null = TITLE_MARKER_GLOBAL_RE.exec(text);
	while (marker !== null) {
		if (isVisibleTitleMarker(text, marker.index)) {
			return { content: marker[1]?.trim() ?? "", closed: !/^<title>\s*$/i.test(marker[0]) };
		}
		marker = TITLE_MARKER_GLOBAL_RE.exec(text);
	}
	return undefined;
}

function isVisibleTitleMarker(text: string, markerIndex: number): boolean {
	if (isInsideKnownThinkingEnvelope(text, markerIndex)) return false;
	return stripLeakedThinkingMarkup(`${text.slice(0, markerIndex)}${TITLE_VISIBILITY_SENTINEL}`).endsWith(
		TITLE_VISIBILITY_SENTINEL,
	);
}

function isInsideKnownThinkingEnvelope(text: string, index: number): boolean {
	return (
		isInsideEnvelopeMatchedBy(THINKING_TAG_ENVELOPE_RE, text, index) ||
		isInsideEnvelopeMatchedBy(THINKING_FENCE_ENVELOPE_RE, text, index)
	);
}

function isInsideEnvelopeMatchedBy(pattern: RegExp, text: string, index: number): boolean {
	pattern.lastIndex = 0;
	let marker = pattern.exec(text);
	while (marker !== null) {
		const start = marker.index;
		const end = start + marker[0].length;
		if (index > start && index < end) return true;
		if (start > index) return false;
		marker = pattern.exec(text);
	}
	return false;
}

function stripLeadingLeakedThinkingMarkup(text: string): string {
	let current = text;
	while (true) {
		const withoutTag = current.replace(LEADING_THINKING_TAG_RE, "");
		const withoutFence = withoutTag.replace(LEADING_THINKING_FENCE_RE, "");
		if (withoutFence === current) return current;
		current = withoutFence;
	}
}

function stripLeakedThinkingMarkup(text: string): string {
	const healer = new MarkupHealingScanner();
	let visible = "";
	for (const event of [...healer.feed(text), ...healer.flush()]) {
		if (event.type === "text") visible += event.text;
	}
	return visible;
}

/**
 * Unwrap a JSON-shaped response (`{"title": "..."}`, optionally code-fenced)
 * into the bare title. Models occasionally emit the structured shape they were
 * trained on for title tasks instead of plain text; without this the raw JSON
 * became the session title.
 */
function unwrapJsonTitle(candidate: string): string {
	const text = candidate
		.replace(/^```(?:json)?\s*/i, "")
		.replace(/```$/, "")
		.trim();
	if (!text.startsWith("{")) return candidate;
	try {
		const parsed: unknown = JSON.parse(text);
		if (parsed && typeof parsed === "object" && "title" in parsed && typeof parsed.title === "string") {
			return parsed.title.trim();
		}
	} catch {
		// Truncated/malformed JSON: salvage the quoted title value if present.
		const quoted = /"title"\s*:\s*("(?:[^"\\]|\\.)*")/.exec(text);
		if (quoted) {
			const salvaged: unknown = JSON.parse(quoted[1]);
			if (typeof salvaged === "string") return salvaged.trim();
		}
	}
	return candidate;
}

/**
 * Whether the effective symbol preset is `nerd`: under `nf+emoji` title icons,
 * the title fork then asks the model for a Nerd Fonts glyph to head the title.
 */
export function nerdGlyphsActive(): boolean {
	return currentTheme().symbols.preset === "nerd";
}
