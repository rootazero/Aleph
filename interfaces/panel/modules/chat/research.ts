import type { PanelSdk } from "../../shell/sdk";

export type ResearchIdentity = {
  generation: number;
  session_key: string;
  study_id: string;
  run_id: string;
  revision: string;
};

export type ResearchSummary = ResearchIdentity & { brief: string };
export type ResearchSnapshot = Omit<ResearchSummary, "generation"> & {
  state: "preparing" | "running" | "pausing" | "paused" | "awaiting_approval" | "complete" | "partial" | "stopped" | "failed";
  reason: string | null;
  questions: { id: string; text: string }[];
  source_scope?: { local_only: boolean; domains: string[] };
  selection_source_ids?: string[];
  sources: { id: string; locator: string; title: string; excerpt: string; digest: string; lead_only: boolean; private: boolean; excluded: boolean; superseded?: boolean }[];
  findings: { id: string; question_id: string; text: string; dependencies: string[]; counterevidence: string[]; stale: boolean;
    kind: "direct" | "inference" | "disputed" | "insufficient" }[];
  decisions: { id: string; kind: "query" | "experiment"; detail: string; destination: string; status: "pending" | "approved" | "denied" }[];
  reports: { id: string; title: string; content: string; private: boolean; stale: boolean }[];
  budget: { queries: number; fetches: number; experiments: number; in_flight?: number };
};

export type ResearchAction =
  | { kind: "pause" | "resume" | "stop" }
  | { kind: "add_question"; text: string }
  | { kind: "edit_question"; id: string; text: string }
  | { kind: "set_scope"; local_only: boolean; domains: string[] }
  | { kind: "decide_queries"; ids: string[]; approve: boolean }
  | { kind: "edit_query"; id: string; terms: string }
  | { kind: "add_source"; locator: string }
  | { kind: "remove_question" | "exclude_source" | "restore_source" | "export_report"; id: string }
  | { kind: "decide_query" | "confirm_experiment"; id: string; approve: boolean };

function decimal(revision: unknown): revision is string {
  return typeof revision === "string" && /^(0|[1-9][0-9]*)$/.test(revision);
}

export function revisionAtLeast(revision: string, minimum: string): boolean {
  return decimal(revision) && decimal(minimum) && (revision.length > minimum.length ||
    (revision.length === minimum.length && revision >= minimum));
}

export function acceptResearchUpdate(active: ResearchIdentity, update: ResearchIdentity): boolean {
  return active.generation === update.generation && active.session_key === update.session_key &&
    active.study_id === update.study_id && !!update.run_id && revisionAtLeast(update.revision, active.revision) &&
    (update.revision !== active.revision || active.run_id === update.run_id);
}

export async function listResearch(sdk: PanelSdk, key: string): Promise<ResearchSummary[]> {
  const { items } = await sdk.invoke("research.list", { session_key: key }) as { items: ResearchSnapshot[] };
  return items.filter(item => item.session_key === key && item.study_id && item.run_id && decimal(item.revision))
    .map(({ session_key, study_id, run_id, revision, brief }) => ({ generation: sdk.generation, session_key, study_id, run_id, revision, brief }));
}
