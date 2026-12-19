import { expect, test } from "bun:test";
import type { AxNode, DesktopWindow } from "@shob/natives";
import { runLocalDesktop, type LocalSession } from "./desktop-local";

function fixture() {
	const window: DesktopWindow = {
		id: "atspi::1.31:/org/a11y/atspi/accessible/1",
		app: "Fixture",
		title: "Notes\n\u202Eexample",
		pid: 123,
		x: 0, y: 0, width: 500, height: 400, focused: false,
	};
	const button: AxNode = {
		ref: "e10", role: "button", nativeRole: "AXButton",
		enabled: true, focused: false, childCount: 0,
		title: "Find next", value: "PRIVATE FIELD VALUE", description: "PRIVATE DESCRIPTION",
	};
	const events: string[] = [];
	const session: LocalSession = {
		capabilities: { ax: true, backend: "x11", secureInput: false },
		screenState: { screenLocked: false, displayAsleep: false },
		setRunDeadline: () => {},
		listWindows: async () => {
			events.push("list");
			return [window];
		},
		axFind: async (target, query) => {
			events.push("query");
			expect(target).toBe(window.id);
			expect(query).toEqual({ role: "button", limit: 16 });
			return { nodes: [button], complete: true };
		},
		raiseWindow: async id => {
			events.push("raise " + id);
			window.focused = true;
		},
		close: async () => { events.push("close"); },
	};
	const run = (input: unknown) => runLocalDesktop(input, () => session);
	const list = async () => {
		const result = await run({ action: "windows" });
		const id = result.windows![0]!;
		expect(id.key).toMatch(/^[a-f0-9]{64}$/);
		expect(id.label).not.toMatch(/[\n\u202e]/u);
		expect(JSON.stringify(result)).not.toContain(window.id);
		events.length = 0;
		return id.key;
	};
	return { button, window, events, run, list, session };
}

test("rejects invalid, oversized and extra actions before opening a desktop session", async () => {
	for (const input of [null, { action: "eval" }, { action: "windows", capture: true },
		{ action: "windows", filter: "a".repeat(1000) }, { action: "inspect", key: "desktop" },
		{ action: "focus", key: "a".repeat(64), control: "Find\nSend" }]) {
		const reply = await runLocalDesktop(input, () => { throw Error("unexpected open"); });
		expect(reply.message).toMatch(/Invalid/);
	}
});

test("lists bounded metadata and inspects only the selected window, never field values", async () => {
	const { session, window, list, events, run } = fixture();
	const key = await list();
	const reply = await run({ action: "inspect", key });
	expect(reply.message).toContain("Find next");
	expect(JSON.stringify(reply)).not.toContain("PRIVATE");
	expect(events.some(e => e.startsWith("raise "))).toBeFalse();
	session.listWindows = async () => Array.from({ length: 40 }, (_, i) => ({ ...window, id: String(i + 1) }));
	expect((await run({ action: "windows" })).windows).toHaveLength(8);
	expect((await run({ action: "windows", filter: "unmatched" })).windows).toHaveLength(0);
});

test("stale or ambiguous window identifiers, secure input and locked screens fail closed", async () => {
	const { session, window, list, events, run } = fixture();
	const key = await list();
	window.pid = 124;
	await run({ action: "focus", key });
	window.pid = 123;
	session.screenState.screenLocked = true;
	await run({ action: "focus", key });
	session.screenState.screenLocked = false;
	session.capabilities.secureInput = true;
	await run({ action: "focus", key });
	session.capabilities.secureInput = false;
	session.listWindows = async () => [window, { ...window }];
	await run({ action: "focus", key });
	expect(events.some(e => e.startsWith("raise "))).toBeFalse();
});

test("editable fields, raw errors and invalid selectors are never shown or focused", async () => {
	const { list, run, events, button, window, session } = fixture();
	const key = await list();
	button.role = "textfield";
	expect((await run({ action: "inspect", key })).message).not.toContain("Find next");
	expect((await run({ action: "focus", key, control: "Find next" })).message).toMatch(/Invalid/);
	expect(events).not.toContain("raise " + window.id);
	session.axFind = async () => ({ nodes: [], complete: false });
	expect((await run({ action: "inspect", key })).message).toMatch(/incomplete/i);
	session.axFind = async () => { throw Error("PRIVATE"); };
	expect((await run({ action: "inspect", key })).message).not.toContain("PRIVATE");
});

test("a protected screen while listing or selecting cannot leak titles or start an AX query", async () => {
	const { session, events, run, list, window } = fixture();
	const key = await list();
	session.listWindows = async () => {
		session.screenState.displayAsleep = true;
		return [window];
	};
	expect((await run({ action: "windows" })).windows).toBeUndefined();
	session.screenState.displayAsleep = false;
	await run({ action: "inspect", key });
	expect(events).not.toContain("query");
});

test("reused native ids and stale panel authorization cannot raise a window", async () => {
	const { session, events, run, list, window } = fixture();
	const key = await list();
	session.listWindows = async () => [window, { ...window, title: "Other target" }];
	await run({ action: "focus", key });
	let current = true;
	session.listWindows = async () => {
		current = false;
		return [window];
	};
	await runLocalDesktop({ action: "focus", key }, () => session, () => current);
	expect(events).not.toContain("raise " + window.id);
});

test("panel permission check never lists windows or exposes display addresses", async () => {
	const { session, events, run } = fixture();
	session.capabilities.displayServer = "PRIVATE";
	expect((await run({ action: "check" })).message).toMatch(/Invalid/);
	const result = await runLocalDesktop({ action: "check" }, () => session, () => true);
	expect(result.access).toEqual({ backend: "x11", ax: true, focus: true });
	expect(JSON.stringify(result)).not.toContain("PRIVATE");
	expect(events).toEqual(["close"]);
	session.capabilities.secureInput = true;
	expect((await runLocalDesktop({ action: "check" }, () => session, () => true)).access).toBeUndefined();
});

test("an ambiguous dispatch is observed once and never repeated", async () => {
	const { list, run, events, session, window } = fixture();
	const key = await list();
	session.raiseWindow = async () => {
		events.push("sent");
		throw Error("AxUnconfirmed PRIVATE");
	};
	const reply = await run({ action: "focus", key });
	expect(reply.message).toMatch(/not confirmed/i);
	expect(reply.message).not.toContain("PRIVATE");
	expect(events.filter(e => e === "sent")).toHaveLength(1);
	expect(events.slice(events.indexOf("sent"))).toEqual(["sent", "list", "close"]);
	session.raiseWindow = async () => {
		window.focused = true;
		throw Error("AxUnconfirmed PRIVATE");
	};
	expect((await run({ action: "focus", key })).message).toBe("Window focus confirmed.");
});

test("Wayland window raise is refused, other backends verify the selected window", async () => {
	const { list, run, events, session, window } = fixture();
	const key = await list();
	session.capabilities.backend = "wayland";
	expect((await run({ action: "focus", key })).message).toContain("Wayland");
	expect(events).not.toContain("raise " + window.id);
	session.capabilities.backend = "win32";
	await run({ action: "focus", key });
	expect(events.filter(e => e === "raise " + window.id)).toHaveLength(1);
	expect(events.slice(events.indexOf("raise " + window.id))).toContain("list");
});
