import { createHash } from "node:crypto";
import type { AxFindResult, DesktopCapabilities, DesktopScreenState, DesktopWindow } from "@shob/natives";
import { createDesktopSession } from "@shob/natives/desktop";

// No eval, images, simulated input or provider graph on this entry point.
export interface LocalSession {
	capabilities: Pick<DesktopCapabilities, "ax" | "backend" | "secureInput" | "displayServer">;
	screenState: DesktopScreenState;
	setRunDeadline(ms: number): void;
	listWindows(): Promise<DesktopWindow[]>;
	axFind(id: string, query: { limit: number; role: string }): Promise<Pick<AxFindResult, "nodes" | "complete">>;
	raiseWindow(id: string): Promise<void>;
	close(): Promise<void>;
}

type Request =
	| { action: "check" }
	| { action: "windows"; filter?: string }
	| { action: "inspect"; key: string }
	| { action: "focus"; key: string };
type Reply = {
	message: string;
	windows?: { key: string; label: string }[];
	access?: { backend: string; ax: boolean; focus: boolean };
};

const invalid = { message: "Invalid desktop command." };
const stale = { message: "The window or session changed. List windows again." };
const protectedDesktop = { message: "Desktop is locked, asleep or using secure input." };
const unavailable = { message: "Desktop unavailable. Check your OS accessibility permissions." };
const uncertain = { message: "Focus not confirmed. Check the window. Shob did not retry." };
const unsafeLabel = /[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/u;

function isLabel(text: unknown): text is string {
	return typeof text === "string" && text.length <= 64 && !!text.trim() && !unsafeLabel.test(text);
}

function valid(value: unknown): value is Request {
	if (!value || typeof value !== "object" || Array.isArray(value)) return false;
	const input = value as Record<string, unknown>;
	const keys = Object.keys(input);
	if (input.action === "check") return keys.length === 1;
	if (input.action === "windows") {
		return keys.every(k => k === "action" || k === "filter") && (!("filter" in input) || isLabel(input.filter));
	}
	if (typeof input.key !== "string" || !/^[a-f0-9]{64}$/.test(input.key)) return false;
	return (input.action === "inspect" || input.action === "focus") && keys.length === 2;
}

function keyFor(win: DesktopWindow): string {
	return createHash("sha256").update(JSON.stringify([win.id, win.pid, win.app, win.title])).digest("hex");
}

function labelFor(win: DesktopWindow): string {
	const clean = (label: string, max: number) =>
		Array.from(label.replace(/[\p{Cc}\p{Cf}\p{Zl}\p{Zp}]/gu, " ").trim()).slice(0, max).join("");
	return [clean(win.app, 16), clean(win.title, 28)].filter(Boolean).join(": ") || "Untitled";
}

async function roster(session: LocalSession): Promise<DesktopWindow[]> {
	return (await session.listWindows()).slice(0, 256).filter(win =>
		win.id && win.id.length <= 512 && !/^(desktop$|display:)/i.test(win.id)
		&& win.app.length <= 512 && win.title.length <= 4096 && win.width > 0 && win.height > 0);
}

async function selected(session: LocalSession, key: string): Promise<DesktopWindow | undefined> {
	const windows = await roster(session);
	const match = windows.find(win => keyFor(win) === key);
	if (!match || windows.some(win => win !== match && win.id === match.id)) return undefined;
	return windows.lastIndexOf(match) === windows.indexOf(match) ? match : undefined;
}

function protectedScreen(session: LocalSession): boolean {
	const { screenLocked, displayAsleep } = session.screenState;
	return screenLocked || displayAsleep || session.capabilities.secureInput;
}

function access(session: LocalSession) {
	const { backend, displayServer, ax } = session.capabilities;
	if (!["wayland", "x11", "quartz", "win32"].includes(backend)) return undefined;
	const wayland = backend === "wayland" || displayServer === "wayland";
	return { backend, ax, focus: !wayland && (backend !== "quartz" || ax) };
}

async function execute(session: LocalSession, request: Request, current?: () => boolean): Promise<Reply> {
	session.setRunDeadline(5000);
	if (protectedScreen(session)) return protectedDesktop;
	if (current && !current()) return stale;
	if (request.action === "check") {
		const status = access(session);
		return status ? { message: "", access: status } : unavailable;
	}
	if (request.action === "windows") {
		const filter = request.filter?.toLowerCase() ?? "";
		const matches = (await roster(session)).filter(win => win.app.toLowerCase().includes(filter));
		if (protectedScreen(session)) return protectedDesktop;
		if (current && !current()) return stale;
		const windows = matches.slice(0, 8).map(win => ({ key: keyFor(win), label: labelFor(win) }));
		if (current) {
			const status = access(session);
			if (!status) return unavailable;
			const message = !windows.length ? "No accessible windows matched."
				: matches.length > 8 ? "Showing the first 8 windows. Narrow the list by app." : "";
			return { message, windows, access: status };
		}
		const message = !windows.length ? "No accessible windows matched. Check OS accessibility permissions."
			: matches.length > 8 ? "First 8. Narrow with @desktop windows <app>." : "Use @desktop inspect <code> or @desktop focus <code>.";
		return { message, windows };
	}

	const win = await selected(session, request.key);
	if (!win || (current && !current())) return stale;
	if (protectedScreen(session)) return protectedDesktop;
	const status = access(session);
	if (!status) return unavailable;
	if (request.action === "inspect") {
		if (!status.ax) return unavailable;
		const { nodes, complete } = await session.axFind(win.id, { role: "button", limit: 16 });
		if (!(await selected(session, request.key)) || (current && !current())) return stale;
		if (protectedScreen(session)) return protectedDesktop;
		const labels = nodes.filter(node => node.role === "button" && isLabel(node.title))
			.slice(0, 8).map(node => "• " + node.title + (!node.enabled ? " (disabled)" : node.focused ? " (focused)" : ""));
		const message = labels.length ? "Accessible buttons (up to 8):\n" + labels.join("\n")
			: complete ? "No named buttons among the first 16 accessible buttons."
			: "Inspection was incomplete. No named buttons found in the accessible portion.";
		return current
			? { message, access: status, windows: [{ key: request.key, label: labelFor(win) }] }
			: { message };
	}

	if (win.focused) return { message: "That window already has focus." };
	if (!status.focus) {
		return status.backend === "quartz" ? unavailable
			: { message: "Wayland requires you to switch windows yourself. You can still inspect accessible buttons." };
	}
	const target = await selected(session, request.key);
	if (!target || (current && !current())) return stale;
	if (protectedScreen(session)) return protectedDesktop;
	if (!access(session)?.focus) return unavailable;
	if (target.focused) return { message: "That window already has focus." };
	// A rejected native call may have dispatched. Observe the same target once; never replay.
	try {
		await session.raiseWindow(win.id);
	} catch {}
	try {
		const after = await selected(session, request.key);
		return after?.focused && !protectedScreen(session) ? { message: "Window focus confirmed." } : uncertain;
	} catch {
		return uncertain;
	}
}

export async function runLocalDesktop(
	input: unknown,
	open: () => LocalSession = () => createDesktopSession({}),
	current?: () => boolean,
): Promise<Reply> {
	if (!valid(input) || (input.action === "check" && !current)) return invalid;
	let session: LocalSession | undefined;
	try {
		session = open();
		return await execute(session, input, current);
	} catch {
		return unavailable;
	} finally {
		await session?.close().catch(() => {});
	}
}

export async function localDesktop(): Promise<void> {
	let reply = invalid;
	try {
		const bytes = new Uint8Array(1024);
		let length = 0;
		for await (const chunk of Bun.stdin.stream()) {
			if (length + chunk.byteLength > bytes.length) throw Error("Oversized desktop request");
			bytes.set(chunk, length);
			length += chunk.byteLength;
		}
		const input: unknown = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(bytes.subarray(0, length)));
		reply = await runLocalDesktop(input);
	} catch {}
	process.stdout.write(JSON.stringify(reply) + "\n");
}
