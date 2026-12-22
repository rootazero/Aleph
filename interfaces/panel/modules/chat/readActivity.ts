type Kind = "workflow" | "swarm";
export type Question = { question: string; choices: string[]; room: boolean };
type Step = { clarification?: Question; step_id: string; task_id: string; subject: string; owner?: string; status: string; result?: string; review_id?: string; require_grounding?: boolean };
export type Activity = {
  kind: Kind; session: string; parent_run?: string; team_id?: string; pending_id?: string; run_id?: string; request_id: string;
  preview?: { destination: string; completion: string; actors: string[]; reviews: string[]; composition: string[] };
  proposal?: { step: string; name: string; input: string; token: string; budget?: { rounds: number; dispatches: number } };
  controls?: { request_id: string }[];
  can_pause?: boolean; can_resume?: boolean;
  name?: string; goal?: string; request?: { input?: string; args?: Record<string, string>; role_mapping?: Record<string, string> }; steps: Step[];
  budget?: [string, number, number][] | { rounds: number; dispatches: number };
  swarm?: { state: string; reason?: string; feedback?: string; summary?: string; rounds_left: number; dispatches_left: number };
};
export type Target = { id: string; name: string };
const kinds: Kind[] = ["workflow", "swarm"];

const reads = kinds.flatMap(kind => ["pending", "list_runs"].map(op => ({ kind, op })));

export async function readActivity(
  invoke: (method: string, params?: Record<string, unknown>) => Promise<unknown>,
  session: string, room: Target | undefined, current: () => boolean,
  classify: (error: unknown) => "missing" | "transient" | "denied",
) {
  let teams = room ? [room] : [];
  let failed = false;
  let teamsUnknown = false;
  const unread = new Set<string | undefined>();
  const next: Activity[] = [];
  const targets: (string | undefined)[] = [room?.id];
  let requests = reads;
  // Only successful legacy responses without the marker require per-team reads.
  for (const id of targets) {
    if (!current()) return;
    if (!requests.length) break;
    const combined = !room && id === undefined;
    const params = { ...(room ? {} : { session }), ...(id ? { team_id: id } : {}),
      ...(combined ? { include_teams: true } : {}) };
    const snapshots = await Promise.all(requests.map(async ({ kind, op }) => {
      try {
        const result = await invoke(`${kind}.${op}`, params) as { includes_teams?: boolean; pending?: Activity[]; runs?: Activity[] };
        const items = op === "pending" ? result.pending : result.runs;
        if (!Array.isArray(items)) throw new Error("Missing activity snapshot");
        const all = combined && result.includes_teams === true;
        const rows = items.filter(row => row.kind === kind &&
          (all || (row.team_id ?? undefined) === id) &&
          (room ? /^agent:[^:]+:team_chat:[^:]+$/.test(row.session) : row.session === session) &&
          (op === "pending" ? !!row.pending_id : !!row.run_id));
        return { rows, legacy: combined && !all };
      } catch (error) {
        const reason = classify(error);
        if (kind === "workflow" && op === "list_runs" && reason === "transient") {
          unread.add(id);
          if (combined) teamsUnknown = true;
        }
        if (reason !== "missing") failed = true;
        return { rows: [], legacy: false };
      }
    }));
    if (!current()) return;
    if (combined) {
      requests = requests.filter((_, i) => snapshots[i].legacy);
      // Personal-only results need no directory. Confirm every team before exposing its rows.
      if (requests.length || snapshots.some(snapshot => snapshot.rows.some(row => row.team_id != null))) {
        try {
          const result = await invoke("teams.list") as { teams: Target[] };
          if (!Array.isArray(result.teams)) throw new Error("Missing team snapshot");
          teams = result.teams;
          if (requests.length) targets.push(...new Set(teams.map(team => team.id)));
        } catch (error) {
          failed = true;
          teamsUnknown ||= classify(error) === "transient";
        }
        if (!current()) return;
      }
    }
    for (const snapshot of snapshots) next.push(...snapshot.rows);
  }
  // Preserve the previous personal-first, directory-order presentation.
  const order = new Map(teams.map((team, i) => [team.id, i + 1]));
  const visible = next.filter(row => row.team_id == null || order.has(row.team_id));
  const rank = (row: Activity) => order.get(row.team_id ?? "") ?? 0;
  visible.sort((a, b) => rank(a) - rank(b));
  return { teams, next: visible, failed, unread, teamsUnknown };
}
