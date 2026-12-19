import type { AudioDevice } from "@shob/natives";
import { listHostAudioDevices } from "./live/devices";
import {
	cfgLiveEndpoint,
	cfgLiveIdleStopMinutes,
	cfgLiveProvider,
	cfgLiveVoice,
	liveHostDeviceChoice,
} from "./live/settings";
import type { RpcDictationBridge } from "./modes/rpc/rpc-dictation";
import type { RpcLiveBridge } from "./modes/rpc/rpc-live";
import type { RpcDictationFrame, RpcLiveFrame, RpcLiveTranscriptFrame } from "./modes/rpc/rpc-types";
import type { AgentSession } from "./session/agent-session";
import { cfgSttEnabled } from "./stt/settings";
import { isDictationAvailable } from "./stt/stt-controller";

export interface VoiceControllers {
	live: RpcLiveBridge;
	dictation: RpcDictationBridge;
	changing: boolean;
}

// The view renews its lease only while visible. Losing the close request cannot leave a hot microphone.
const LEASE_MS = 6_000;
const MAX_DICTATION_MS = 5 * 60_000;
const MAX_DRAFT = 16_384;
const captures = new WeakMap<RpcLiveBridge, Capture>();

function audioError(message: string, live: boolean): string {
	// Errors can contain private endpoint URLs, provider responses or config commands.
	if (/microphone|audio device|permission|denied|capture device/i.test(message)) {
		return "Could not use the audio device. Check microphone permission and refresh the device list.";
	}
	if (/login|sign in|auth|credential|api key|401|403/i.test(message)) {
		return "Check the voice provider account and credentials in Settings.";
	}
	if (/offline/i.test(message)) return "The selected voice provider is unavailable in offline mode.";
	if (live && /voice .*not available/i.test(message)) return "That voice is unavailable. Try the account default.";
	return live
		? "Live call failed. Check the Live provider, connection and audio devices."
		: "Dictation failed. Check microphone permissions, the dictation model and provider access.";
}

class Capture {
	readonly turns: RpcLiveTranscriptFrame[] = [];
	readonly lease: NodeJS.Timeout;
	limit?: NodeJS.Timeout;
	active = true;
	muted = false;
	input = 0;
	output = 0;
	text = "";
	phase: string;
	issue?: string;
	closing = false;

	constructor(
		readonly session: string,
		readonly id: string,
		readonly live: boolean,
		readonly audio: VoiceControllers,
	) {
		this.phase = live ? "connecting" : "starting";
		this.lease = setTimeout(() => {
			this.issue = "Voice stopped because the panel disconnected.";
			this.stop(true);
		}, LEASE_MS);
	}

	end(error?: string): void {
		if (!this.active) return;
		clearTimeout(this.lease);
		clearTimeout(this.limit);
		this.active = false;
		this.input = this.output = 0;
		this.muted = false;
		if (error) {
			this.issue = audioError(error, this.live);
			this.text = "";
		}
		if (this.live) this.phase = this.issue ? "stopped" : "ended";
		else this.phase = this.text ? "draft ready" : this.issue ? "stopped" : "no speech detected";
	}

	liveFrame(frame: RpcLiveFrame, idle?: number): void {
		if (!this.active) return;
		switch (frame.type) {
			case "live_phase":
				if (!this.closing) this.phase = frame.phase;
				break;
			case "live_levels":
				this.input = frame.input;
				this.output = frame.output;
				break;
			case "live_transcript": {
				const index = this.turns.findIndex(turn => turn.role === frame.role && turn.turn === frame.turn);
				const turn = frame.text.length > 1_024 ? { ...frame, text: `…${frame.text.slice(-1_024)}` } : frame;
				if (index >= 0) this.turns[index] = turn;
				else {
					if (this.turns.length === 12) this.turns.shift();
					this.turns.push(turn);
				}
				break;
			}
			case "live_end":
				this.end(frame.error);
				if (idle && !this.issue) this.phase = `ended after ${idle} min idle`;
		}
	}

	dictationFrame(frame: RpcDictationFrame): void {
		if (!this.active) return;
		if (frame.type === "dictation_state") {
			this.phase = frame.state;
			if (frame.state === "recording") this.limit = setTimeout(() => this.stop(false), MAX_DICTATION_MS);
			return;
		}
		this.text = frame.text.slice(0, MAX_DRAFT);
		if (frame.type === "dictation_end") {
			if (frame.text.length > MAX_DRAFT) this.issue = "The draft exceeds the panel limit. Only the beginning is shown.";
			this.end(frame.error);
		}
	}

	stop(discard: boolean): void {
		if (!this.active) return;
		if (!this.live && (discard || this.phase === "starting")) {
			this.audio.dictation.cancelDesktop(this.id);
			this.end();
			this.text = "";
			this.phase = "cancelled";
			return;
		}
		if (this.closing) return;
		this.closing = true;
		this.phase = "stopping";
		const stop = this.live ? this.audio.live.stop() : this.audio.dictation.stop();
		void stop.then(() => this.end(), error => this.end(String(error)));
	}

	snapshot() {
		return {
			id: this.id,
			live: this.live,
			active: this.active,
			closing: this.closing,
			muted: this.muted,
			phase: this.phase,
			issue: this.issue,
			input: Math.round(this.input * 100),
			output: Math.round(this.output * 100),
			text: this.text,
			turns: this.turns,
		};
	}
}

/** Discard both an active panel capture and any uninserted draft when leaving the session. */
export function discardDesktopVoice(live: RpcLiveBridge): void {
	const capture = captures.get(live);
	if (!capture) return;
	capture.stop(true);
	captures.delete(live);
}

function choices(devices: readonly AudioDevice[]) {
	return devices
		.filter(device => device.id && device.id.length <= 1024)
		.slice(0, 64)
		.map(device => ({ id: device.id, name: device.name.slice(0, 120).replace(/\p{Cc}/gu, " ") }));
}

export async function voice(
	session: AgentSession,
	action: string,
	p: Record<string, string>,
	_reloadPluginState: () => Promise<void>,
	digest: (value: unknown) => string,
	audio: VoiceControllers,
) {
	const { settings } = session;
	const sessionId = session.sessionManager.getSessionId();
	let capture = captures.get(audio.live);
	if (capture && capture.session !== sessionId) {
		discardDesktopVoice(audio.live);
		capture = undefined;
	}
	const owned = p.session === sessionId && capture?.id === p.id;
	if ((action !== "voice" || p.id) && p.session !== sessionId) {
		return { fault: "This chat changed. Refresh Voice." };
	}
	if (action === "voice") {
		if (owned && capture?.active && !audio.changing) capture.lease.refresh();
	} else if (action === "voiceStop" || action === "voiceMute" || action === "voiceClear") {
		if (!owned || !capture) return { fault: "That recording has changed. Refresh Voice." };
		if (action === "voiceStop") {
			if (p.discard === "yes") {
				discardDesktopVoice(audio.live);
				capture = undefined;
			} else {
				capture.stop(false);
			}
		} else if (action === "voiceMute" && capture.active && capture.live && !capture.closing && !audio.changing) {
			if (p.muted !== "yes" && p.muted !== "no") return { fault: "Choose mute or unmute." };
			capture.muted = audio.live.setMuted(p.muted === "yes").muted;
		} else if (action === "voiceClear" && !capture.active) {
			captures.delete(audio.live);
			capture = undefined;
		}
	} else if (capture?.active || audio.changing || audio.live.active || audio.dictation.active) {
		return { fault: "Wait for the current recording or session change to finish." };
	} else if (!["voiceEnable", "voiceLive", "voiceDictate"].includes(action)) {
		return { fault: "Unknown voice action." };
	}
	if (capture?.active) {
		return owned ? { kind: "voice", sessionId, capture: capture.snapshot() } : { kind: "voice", sessionId };
	}

	const devices = listHostAudioDevices();
	const inputs = choices(devices.inputs);
	const outputs = choices(devices.outputs);
	const host = liveHostDeviceChoice(settings);
	const endpoint = cfgLiveEndpoint.get(settings)?.trim();
	const provider = endpoint ? new URL(endpoint).origin : cfgLiveProvider.get(settings);
	const idle = cfgLiveIdleStopMinutes.get(settings);
	const enabled = cfgSttEnabled.get(settings);
	const revision = digest([
		host, endpoint, provider, cfgLiveVoice.get(settings), idle, settings.getModelRole("dictation"), enabled,
	]);
	if (action === "voiceEnable") {
		if (p.revision !== revision) return { fault: "Dictation settings changed. Refresh Voice." };
		if (p.enabled !== "yes" && p.enabled !== "no") return { fault: "Choose a dictation preference." };
		cfgSttEnabled.set(settings, p.enabled === "yes");
		await settings.flush();
		return voice(session, "voice", {}, _reloadPluginState, digest, audio);
	}
	const available = isDictationAvailable(settings, session.modelRegistry, session.model?.provider);
	if (action === "voiceLive" || action === "voiceDictate") {
		if (p.record !== "yes" || !p.id || p.id.length > 128 || p.revision !== revision) {
			return { fault: "Review the current recording settings before starting." };
		}
		const live = action === "voiceLive";
		if (!live && !available) return { fault: "Enable speech-to-text and choose an available dictation model." };
		if ((p.input && !inputs.some(device => device.id === p.input)) ||
			(live && p.output && !outputs.some(device => device.id === p.output))) {
			return { fault: "The selected audio device is unavailable. Refresh and choose another device." };
		}
		if ((p.voice?.length ?? 0) > 128 || (p.instructions?.length ?? 0) > 4096) {
			return { fault: "Shorten the voice name or instructions." };
		}
		const current = new Capture(sessionId, p.id, live, audio);
		captures.set(audio.live, current);
		// A permission prompt can remain open indefinitely. Return immediately so Stop can cancel startup.
		const start = live
			? audio.live.start({
				voice: p.voice, instructions: p.instructions?.trim() || undefined,
				route: { kind: "host", inputDevice: p.input || undefined, outputDevice: p.output || undefined },
			}, (frame, idle) => current.liveFrame(frame, idle))
			: audio.dictation.start(p.id, p.input || undefined, frame => current.dictationFrame(frame), level => {
				current.input = level;
			});
		void start.catch(error => {
			if (!current.closing) current.end(String(error));
		});
		return { kind: "voice", sessionId, capture: current.snapshot() };
	}
	return {
		kind: "voice", sessionId, capture: owned ? capture?.snapshot() : undefined,
		setup: {
			revision, inputs, outputs, input: host.inputDevice ?? "", output: host.outputDevice ?? "", provider, idle,
			enabled, available, busy: audio.live.active || audio.dictation.active || audio.changing,
		},
	};
}
