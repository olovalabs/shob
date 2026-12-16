import { createHash } from "node:crypto";
import type { AxNode, DesktopCapabilities, DesktopScreenState, DesktopWindow } from "@oh-my-pi/pi-natives";
import { createDesktopSession } from "@oh-my-pi/pi-natives/desktop";

// No eval, images, simulated input or provider graph on this entry point.
export interface LocalSession {
	capabilities: Pick<DesktopCapabilities, "ax" | "backend" | "secureInput" | "displayServer">;
	screenState: DesktopScreenState;
	setRunDeadline(ms: number): void;
	listWindows(): Promise<DesktopWindow[]>;
	axQuery(id: string, query: { limit: number; role: string }): Promise<AxNode[]>;
	raiseWindow(id: string): Promise<void>;
	close(): Promise<void>;
}

type Request =
	| { action: "windows"; filter?: string }
	| { action: "inspect"; key: string }
	| { action: "focus"; key: string };
type Reply = { message: string; windows?: { key: string; label: string }[] };

const invalid = { message: "Invalid desktop command." };
const stale = { message: "The window changed or closed. Run @desktop windows again." };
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
	const matches = (await roster(session)).filter(win => keyFor(win) === key);
	return matches.length === 1 ? matches[0] : undefined;
}

function protectedScreen(session: LocalSession): boolean {
	const { screenLocked, displayAsleep } = session.screenState;
	return screenLocked || displayAsleep || session.capabilities.secureInput;
}

async function execute(session: LocalSession, request: Request): Promise<Reply> {
	session.setRunDeadline(5000);
	if (protectedScreen(session)) return { message: "Desktop is locked, asleep or using secure input." };
	if (request.action === "windows") {
		const filter = request.filter?.toLowerCase() ?? "";
		const matches = (await roster(session)).filter(win => win.app.toLowerCase().includes(filter));
		const windows = matches.slice(0, 8).map(win => ({ key: keyFor(win), label: labelFor(win) }));
		const message = !windows.length ? "No accessible windows matched. Check OS accessibility permissions."
			: matches.length > 8 ? "First 8. Narrow with @desktop windows <app>." : "Use @desktop inspect <code> or @desktop focus <code>.";
		return { message, windows };
	}

	const win = await selected(session, request.key);
	if (!win) return stale;
	const caps = session.capabilities;
	if (request.action === "inspect") {
		if (!caps.ax) return unavailable;
		const nodes = await session.axQuery(win.id, { role: "button", limit: 16 });
		if (!(await selected(session, request.key)) || protectedScreen(session)) return stale;
		const labels = nodes.filter(node => node.role === "button" && isLabel(node.title))
			.slice(0, 8).map(node => "• " + node.title + (!node.enabled ? " (disabled)" : node.focused ? " (focused)" : ""));
		return { message: labels.length ? "Accessible buttons (up to 8):\n" + labels.join("\n")
			: "No named buttons among the first 16 accessible buttons." };
	}

	if (win.focused) return { message: "That window already has focus." };
	if (caps.backend === "wayland" || caps.displayServer === "wayland") {
		return { message: "Wayland requires you to switch windows yourself. You can still inspect accessible buttons." };
	}
	if (!(await selected(session, request.key)) || protectedScreen(session)) return stale;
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
): Promise<Reply> {
	if (!valid(input)) return invalid;
	let session: LocalSession | undefined;
	try {
		session = open();
		return await execute(session, input);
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
