import { THINKING_EFFORTS } from "@shob/catalog/effort";
import type { ConfiguredThinkingLevel } from "../utils/render-utils";

/**
 * Thinking selectors accepted by CLI inputs, in display order.
 *
 * Kept separate from `./levels` so addon-free CLI paths (`omp --help`) do not
 * pull `@shob/catalog/models` and the native addon behind it.
 */
export const CLI_THINKING_LEVELS: readonly ConfiguredThinkingLevel[] = ["off", ...THINKING_EFFORTS, "auto"];
