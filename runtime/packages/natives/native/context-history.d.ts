export declare class CodexInputHistory {
	observe(input: string): number;
}

export declare class ContextHistory {
	prefix(ids: Uint32Array, length: number, lookahead: boolean): number;
	checkpoint(prefix: number): number;
	commit(ids: Uint32Array, values: Float64Array, prefix: number, length: number): void;
}
