import { ContextHistory } from "@shob/natives/context-history";
import type { AgentMessage } from "../types";
import { isEstimateCacheable, registerMessageCacheInvalidator } from "./message-cache";

// One ID per settled object across readers. Never stamp the object: spreads
// with different content must not inherit an identity. Zero is a replay barrier.
let identities = new WeakMap<AgentMessage, number>();
let nextId = 1;
registerMessageCacheInvalidator(message => identities.delete(message));

/** One bounded checkpoint stream per policy. Short histories cost less to walk directly. */
export class ContextCheckpoints {
	static accepts(length: number): boolean {
		return length >= 64 && length <= 16_384;
	}

	#index = new ContextHistory();
	#identities = identities;
	#ids = new Uint32Array(0);
	#values = new Float64Array(0);

	resume(messages: readonly AgentMessage[], lookahead: boolean): number {
		const length = messages.length;
		if (nextId + length > 0xffff_ffff) {
			identities = new WeakMap();
			nextId = 1;
		}
		if (this.#identities !== identities) {
			this.#identities = identities;
			this.#index = new ContextHistory();
		}
		if (this.#ids.length < length) {
			const capacity = 2 ** Math.ceil(Math.log2(length));
			this.#ids = new Uint32Array(capacity);
			this.#values = new Float64Array(capacity);
		}
		for (let i = 0; i < length; i++) {
			const message = messages[i];
			let id = identities.get(message);
			if (id === undefined) {
				if (isEstimateCacheable(message)) {
					id = nextId++;
					identities.set(message, id);
				} else {
					id = 0;
				}
			}
			this.#ids[i] = id;
		}
		return this.#index.prefix(this.#ids, length, lookahead);
	}

	checkpoint(prefix: number): number {
		return this.#index.checkpoint(prefix);
	}

	record(index: number, value: number): void {
		this.#values[index] = value;
	}

	commit(prefix: number, length: number): void {
		if (prefix !== length) this.#index.commit(this.#ids, this.#values, prefix, length);
	}
}
