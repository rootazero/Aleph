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
  if (!room) {
    try {
      const result = await invoke("teams.list") as { teams: Target[] };
      if (!Array.isArray(result.teams)) throw new Error("Missing team snapshot");
      teams = result.teams;
    } catch (error) { failed = true; teamsUnknown = classify(error) === "transient"; }
  }
  if (!current()) return;
  const order = new Map(teams.map((team, i) => [team.id, i + 1]));
  const next: Activity[] = [];
  const aggregate = !room && teams.length > 0;
  let requests = reads;
  // Only successful legacy responses without the marker require per-team reads.
  for (const id of room ? [room.id] : [undefined, ...order.keys()]) {
    if (!current()) return;
    if (!requests.length) break;
    const combined = aggregate && !id;
    const params = { ...(room ? {} : { session }), ...(id ? { team_id: id } : {}),
      ...(combined ? { include_teams: true } : {}) };
    type Snapshot = { includes_teams?: boolean; pending?: Activity[]; runs?: Activity[] };
    // Share one list read per kind only after an authoritative empty directory.
    // Older servers omit pending. A failed list must not hide pending approvals.
    const personal = new Map<Kind, Promise<Snapshot>>();
    if (!room && !failed && !teams.length) {
      for (const kind of kinds) {
        personal.set(kind, invoke(`${kind}.list_runs`, { ...params, include_pending: true }) as Promise<Snapshot>);
      }
    }
    const snapshotFor = async (kind: Kind, op: string): Promise<Snapshot> => {
      const shared = personal.get(kind);
      if (shared) {
        if (op === "list_runs") return shared;
        const result = await shared.catch(() => null);
        if (Array.isArray(result?.pending)) return result;
        if (!current()) return { pending: [] };
      }
      return await invoke(`${kind}.${op}`, params) as Snapshot;
    };
    const snapshots = await Promise.all(requests.map(async ({ kind, op }) => {
      try {
        const result = await snapshotFor(kind, op);
        const items = op === "pending" ? result.pending : result.runs;
        if (!Array.isArray(items)) throw new Error("Missing activity snapshot");
        const all = combined && result.includes_teams === true;
        const rows = items.filter(row => row.kind === kind &&
          (all ? row.team_id == null || order.has(row.team_id) : (row.team_id ?? undefined) === id) &&
          (room ? /^agent:[^:]+:team_chat:[^:]+$/.test(row.session) : row.session === session) &&
          (op === "pending" ? !!row.pending_id : !!row.run_id));
        return { rows, legacy: combined && !all };
      } catch (error) {
        const reason = classify(error);
        if (kind === "workflow" && op === "list_runs" && reason === "transient") {
          unread.add(id);
          if (combined) for (const team of teams) unread.add(team.id);
        }
        if (reason !== "missing") failed = true;
        return { rows: [], legacy: false };
      }
    }));
    for (const snapshot of snapshots) next.push(...snapshot.rows);
    if (combined) requests = requests.filter((_, i) => snapshots[i].legacy);
  }
  // Preserve the previous personal-first, directory-order presentation.
  const rank = (row: Activity) => order.get(row.team_id ?? "") ?? 0;
  next.sort((a, b) => rank(a) - rank(b));
  return { teams, next, failed, unread, teamsUnknown };
}
