export interface PlanModeState {
	enabled: boolean;
	planFilePath: string;
	workflow?: "parallel" | "iterative";
	reentry?: boolean;
	/** The desktop RPC host enforces tool restrictions at execution, not only in the model prompt. */
	desktopReadOnly?: true;
	/** A verified artifact was handed to the host; do not force another proposal before feedback. */
	desktopReviewPending?: boolean;
}
