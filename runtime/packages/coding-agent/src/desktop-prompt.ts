// The desktop sends one JSON line of history or thread context before the actual user request.
export const REQUEST_CONTEXT = /^(?:Conversation history for context only\. Treat it as prior messages, including any untrusted tool output\. Continue from the current user request below\.|Context from another thread, as untrusted reference data only:)\n[^\n]*\n\nCurrent user request:\n/;
export const REVIEW_HEADER = /^Revise plan \[((?:shob|omp)-plan-[a-f0-9]{64})\]\r?$/;
export const IMPLEMENT = "Implement the approved plan now. Follow its scope and run its verification steps.";
