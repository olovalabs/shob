// Strip macOS malloc-stack-logging vars in the parent entrypoint, before any
// subprocess/worker spawn. libmalloc reads MallocStackLogging /
// MallocStackLoggingNoCompact during malloc bootstrap (pre-main) in every child
// and warns when they're present but set to "off"; a child cannot suppress its
// own warning, so the only fix is to keep them out of the inherited env here.
// (They must be unset, not set — presence is the trigger.)
try {
	delete process.env.MallocStackLogging;
	delete process.env.MallocStackLoggingNoCompact;
} catch {}
import type * as WorkerThreads from "node:worker_threads";
import type { MessagePort } from "node:worker_threads";
import type * as Postmortem from "@shob/utils/postmortem";
import { getProfileFromEnv, setProfile } from "@shob/utils/dirs";
import { materializeDatalessFiles } from "@shob/utils/dataless-files";
import {
	declareWorkerHostEntry,
	installWorkerInbox,
	isWorkerHostSelector,
	SHELL_PROCESS_SELECTOR,
} from "@shob/utils/worker-host";
import { installSqliteLockShim } from "@shob/natives/sqlite-locks";
import { version } from "../package.json" with { type: "json" };
import {
	COMPUTER_WORKER_ARG,
	PARENT_WATCHDOG_WORKER_ARG,
	MNEMOPI_STORE_WORKER_ARG,
	JUDGMENT_CACHE_WORKER_ARG,
	SESSION_LEASE_WORKER_ARG,
	SUBAGENT_WORKER_ARG,
	TRANSCRIPT_INDEX_WORKER_ARG,
} from "./cli/worker-selectors";
import type * as JsProcessEntry from "./eval/js/process-entry";
import type { WorkerInbound as JsWorkerInbound, WorkerOutbound as JsWorkerOutbound } from "./eval/js/worker-protocol";
import { DAEMON_WORKER_ARG } from "./daemon/protocol";
import { MNEMOPI_EMBED_WORKER_ARG } from "./native-memory/embed-protocol";
import { listenForPerfWindows } from "./perf/thread-listener";
import { startParentWatchdog } from "./subprocess/parent-watchdog";
import { captureProgramResumeToken } from "./utils/program-resume-token";

// Capture OSC7577_TOKEN into memory and remove it from process.env before any
// subprocess, worker, or tool can inherit it.
captureProgramResumeToken();

function getWorkerParentPort(): MessagePort | null {
	const workerThreads: typeof WorkerThreads = require("node:worker_threads");
	return workerThreads.parentPort;
}
const TINY_WORKER_ARG = "__shob_worker_tiny_inference";
const STATS_SYNC_WORKER_ARG = "__shob_worker_stats_sync";
const STATS_SPOTLIGHT_WORKER_ARG = "__shob_worker_stats_spotlight";
const TAB_WORKER_ARG = "__shob_worker_tab";
const JS_EVAL_WORKER_ARG = "__shob_worker_js_eval";
const JS_EVAL_PROCESS_ARG = "__shob_worker_js_eval_process";
const STT_WORKER_ARG = "__shob_worker_stt";
const TTS_WORKER_ARG = "__shob_worker_tts";

async function runWorkerEntrypoint(arg: string | undefined): Promise<boolean> {
	if (arg === TINY_WORKER_ARG) {
		await runTinyWorker();
		return true;
	}
	if (arg === STATS_SYNC_WORKER_ARG || arg === STATS_SPOTLIGHT_WORKER_ARG) {
		// The stats workers handle messages via `self.onmessage`, assigned during
		// this *async* dynamic import. Bun flushes the worker's initial message
		// buffer when the entry module's top-level evaluation finishes — before
		// this dispatch completes — so anything the parent posted right after
		// spawning (the smoke ping, the first parse or build request) would be dropped.
		// Park early events and replay them once the module's handler is live.
		// Worker-thread entries using `parentPort` need the same sync-prefix
		// buffering; the computer/tab/eval cases install that inbox below.
		const scope = globalThis as unknown as { onmessage: ((event: MessageEvent) => void) | null };
		const pending: MessageEvent[] = [];
		const buffer = (event: MessageEvent): void => {
			pending.push(event);
		};
		scope.onmessage = buffer;
		if (arg === STATS_SYNC_WORKER_ARG) await import("@shob/stats/sync-worker");
		else await import("@shob/stats/spotlight-worker");
		const handler = scope.onmessage;
		if (handler && handler !== buffer) {
			for (const event of pending) handler.call(scope, event);
		}
		return true;
	}
	// Bun flushes messages the parent posted before spawn once this entry's
	// top-level evaluation completes. Install a buffering inbox synchronously
	// before binding the selected worker's real handler so the parent's
	// synchronous `init` survives. The dynamically imported tab/eval modules
	// consume the same inbox after their module evaluation begins.
	if (arg === TAB_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./tools/browser/tab-worker-entry");
		return true;
	}
	if (arg === COMPUTER_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		const { startComputerWorker } = await import("./tools/computer/worker-entry");
		startComputerWorker();
		return true;
	}
	if (arg === JS_EVAL_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./eval/js/worker-entry");
		return true;
	}
	if (arg === SUBAGENT_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./thread/subagent-worker-entry");
		return true;
	}
	if (arg === JS_EVAL_PROCESS_ARG) {
		// This selector is the synchronous bootstrap boundary: keep the evaluator
		// runtime and postmortem/inspector graph out of ordinary startup without
		// putting an await ahead of the subprocess message handler.
		const { startJsEvalProcess }: typeof JsProcessEntry = require("./eval/js/process-entry");
		// The .js subpath is the package's unconditional export for synchronous loading.
		const { interceptUnhandledRejections }: typeof Postmortem = require("@shob/utils/postmortem.js");
		// The JS evaluator forwards user-controlled payloads (tool-call args,
		// display outputs); a non-serializable one must fail that cell, not
		// SIGKILL the kernel and erase the eval session's state.
		await runIpcSubprocessWorker<JsWorkerInbound, JsWorkerOutbound>(
			transport => startJsEvalProcess(transport, interceptUnhandledRejections),
			{ rethrowConnectedSendErrors: true },
		);
		return true;
	}
	if (arg === STT_WORKER_ARG) {
		const { runSttWorker } = await import("./stt/asr-worker");
		await runSttWorker();
		return true;
	}
	if (arg === TTS_WORKER_ARG) {
		const { runTtsWorker } = await import("./tts/tts-worker");
		await runTtsWorker();
		return true;
	}
	if (arg === MNEMOPI_EMBED_WORKER_ARG) {
		const { startMnemopiEmbedWorker } = await import("./native-memory/embed-worker");
		await startMnemopiEmbedWorker();
		return true;
	}
	if (arg === MNEMOPI_STORE_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./native-memory/store-worker");
		return true;
	}
	if (arg === JUDGMENT_CACHE_WORKER_ARG) {
		// Only the selected worker host may load this module: it binds the worker's parent port.
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./judgment/cache-worker");
		return true;
	}
	if (arg === SESSION_LEASE_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		require("./session/lease-worker");
		return true;
	}
	if (arg === TRANSCRIPT_INDEX_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./session/transcript-index-worker");
		return true;
	}
	if (arg === PARENT_WATCHDOG_WORKER_ARG) {
		const parentPort = getWorkerParentPort();
		if (parentPort) installWorkerInbox(parentPort);
		await import("./subprocess/parent-watchdog-worker");
		return true;
	}
	if (arg === DAEMON_WORKER_ARG) {
		// Worker selectors must dispatch before the normal command graph loads.
		const { startDaemonFromEnvironment } = await import("./daemon/server");
		await startDaemonFromEnvironment();
		return true;
	}
	return false;
}

/**
 * Boot a subprocess-isolated transformers.js worker over the parent's IPC
 * channel and block until the parent disconnects. The tiny-model, STT, and TTS
 * workers each run `onnxruntime-node` (loaded transitively by
 * `@huggingface/transformers`) in a child address space because its NAPI
 * finalizer segfaults Bun on shutdown (issue #1606); the parent `SIGKILL`s the
 * child so that finalizer never runs in either process. This wires `process`
 * IPC to the worker's typed transport, keeps the event loop alive while the
 * worker is idle, and hard-kills the process on parent `disconnect` or — via
 * the off-main-thread {@link startParentWatchdog} — parent exit.
 */
async function runIpcSubprocessWorker<In, Out>(
	start: (transport: {
		send(message: Out): void;
		sendAndFlush(message: Out): Promise<void>;
		onMessage(handler: (message: In) => void): () => void;
	}) => void,
	options?: {
		/**
		 * Rethrow send failures while the IPC channel is still connected instead
		 * of shutting down. A connected-channel failure means this particular
		 * message could not be serialized (e.g. a JS eval cell passed a function
		 * into tool args, a DataCloneError under advanced serialization) — the
		 * caller must see that error, exactly as Worker `postMessage` would
		 * deliver it, rather than losing the whole worker and its state.
		 * Channel-gone failures still shut down.
		 */
		rethrowConnectedSendErrors?: boolean;
	},
): Promise<void> {
	const { promise: shuttingDown, resolve: shutdown } = Promise.withResolvers<void>();
	type IpcSend = (this: NodeJS.Process, message: unknown, callback?: (error: Error | null) => void) => boolean;
	// `process.send` only exists when spawned with an IPC channel; the parent
	// always spawns us that way. If it's missing, the parent vanished and
	// there's no one to talk to.
	const ipcSend = (): IpcSend | undefined => (process as NodeJS.Process & { send?: IpcSend }).send;
	if (!ipcSend()) {
		// Intentional fall-through: shutdown() only resolves the promise;
		// the await + SIGKILL tail below is what actually exits.
		shutdown();
	}
	const send = (message: Out): void => {
		const sender = ipcSend();
		if (!sender) {
			shutdown();
			return;
		}
		try {
			sender.call(process, message);
		} catch (error) {
			if (options?.rethrowConnectedSendErrors && process.connected) throw error;
			shutdown();
		}
	};
	const sendAndFlush = (message: Out): Promise<void> => {
		const sender = ipcSend();
		if (!sender) {
			shutdown();
			return Promise.resolve();
		}
		const { promise, resolve } = Promise.withResolvers<void>();
		try {
			sender.call(process, message, () => resolve());
		} catch {
			shutdown();
			resolve();
		}
		return promise;
	};
	start({
		send,
		sendAndFlush,
		onMessage(handler) {
			const wrap = (data: unknown): void => handler(data as In);
			process.on("message", wrap);
			return () => {
				process.off("message", wrap);
			};
		},
	});
	const initialParentPid = process.ppid;
	if (process.platform === "win32" && initialParentPid <= 0) {
		shutdown();
	} else if (initialParentPid > 0) {
		startParentWatchdog(initialParentPid);
	}
	const keepalive = setInterval(() => {}, 2 ** 30);
	// Parent went away (crashed, SIGKILL, etc.) — commit suicide so we don't
	// linger as an orphan. SIGKILL via `process.kill` keeps us symmetrical with
	// the parent's hard-kill on shutdown: skip every JS/native finalizer.
	process.on("disconnect", () => shutdown());
	try {
		await shuttingDown;
	} finally {
		clearInterval(keepalive);
	}
	process.kill(process.pid, "SIGKILL");
}

/**
 * Hidden subcommand that boots the ONNX tiny-model worker for one model over
 * stdin/stdout; the daemon's `infer` units host it, shared by every omp
 * process on the machine. It exists so `onnxruntime-node` (loaded transitively by
 * `@huggingface/transformers`) never runs in an omp address space — its NAPI
 * finalizer segfaults Bun on Windows (issue #1606).
 */
async function runTinyWorker(): Promise<void> {
	const { startTinyWorkerFromEnvironment } = await import("./tiny/worker");
	await startTinyWorkerFromEnvironment();
}

// Select the host before evaluating its modules: worker entries bind IPC handlers,
// and the desktop services must not snapshot environment or open stores until
// profile, SQLite and network initialization is complete.
// Worker entrypoints install their inbox before the first await: Bun flushes
// messages as soon as the entry module finishes evaluating.
async function start(selector: string | undefined, args: string[]): Promise<void> {
	declareWorkerHostEntry();
	if (selector === SHELL_PROCESS_SELECTOR) {
		const { runShellProcess } = await import("./exec/shell-process-worker");
		return runShellProcess(args);
	}
	if (selector === "local-desktop" && !args.length) {
		return (await import("./desktop-local")).localDesktop();
	}
	if (selector === "pdf-page" && !args.length) {
		// Only the isolated renderer loads the native addon on this path; version does not need it.
		return (await import("./desktop-media")).pdfPage();
	}
	setProfile(getProfileFromEnv());
	if (isWorkerHostSelector(selector)) {
		if (!Bun.isMainThread) listenForPerfWindows(selector);
		if (!(await runWorkerEntrypoint(selector))) throw new Error("Unknown worker selector");
		return;
	}
	if (selector === "version" && !args.length) {
		process.stdout.write(`shob/${version}\n`);
		return;
	}
	if (selector === "devtools" && !args.length) {
		materializeDatalessFiles();
		installSqliteLockShim();
		Bun.env.PI_NO_TITLE = "1";
		// The debugger and LSP clients must see the selected profile and SQLite shim on first import.
		return (await import("./desktop-devtools")).devtools();
	}
	if (selector !== "rpc" && selector !== "skills" && selector !== "complete" && selector !== "providers") {
		throw new Error("Unknown desktop worker request");
	}
	materializeDatalessFiles();
	installSqliteLockShim();
	Bun.env.PI_NO_TITLE = "1";
	if (selector === "rpc") Bun.env.PI_NO_PTY = "1";
	const { installGlobalProxyFetch } = await import("@shob/ai/utils/proxy");
	installGlobalProxyFetch();
	switch (selector) {
		case "providers":
			if (args.length) throw new Error("Unexpected providers arguments");
			return (await import("./desktop-providers")).default();
		case "skills":
			return (await import("./desktop-skills")).listSkills(args);
		case "complete":
			return (await import("./desktop-complete")).complete(args);
		case "rpc":
			return (await import("./desktop-rpc")).rpc(args);
	}
}

const postmortem: typeof Postmortem = require("@shob/utils/postmortem.js");
postmortem.installProcessHandlers();
postmortem.registerStdioDisconnectHandling();
const selector = process.argv[2];
const entry = start(selector, process.argv.slice(3));
postmortem.reportUnsettledEntry(entry, () => selector);
entry.catch(error => {
	process.stderr.write((error instanceof Error ? error.message : String(error)) + "\n");
	return postmortem.quit(1);
});
