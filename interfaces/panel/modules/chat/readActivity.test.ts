import { expect, test } from "nsh/test";
import { readActivity } from "./readActivity";

test("TeamsRunActivity combines personal snapshots and still filters the session and target", async () => {
  const calls: string[] = [];
  const snapshot = await readActivity(async (method, params) => {
    calls.push(method);
    if (method === "teams.list") return { teams: [] };
    if (params?.include_pending !== true) throw new Error("expected a combined read");
    const kind = method.split(".")[0];
    return { runs: [{ kind, session: "s", run_id: `${kind}-run` }], pending: [
      { kind, session: "s", pending_id: `${kind}-pending` },
      { kind, session: "other", pending_id: "wrong" },
      { kind, session: "s", team_id: "missing", pending_id: "hidden" },
    ] };
  }, "s", undefined, () => true, () => "transient");
  expect(calls).toEqual(["teams.list", "workflow.list_runs", "swarm.list_runs"]);
  expect(snapshot?.next.map(row => row.pending_id ?? row.run_id)).toEqual([
    "workflow-pending", "workflow-run", "swarm-pending", "swarm-run",
  ]);
  expect(snapshot?.failed).toBe(false);
});

test("TeamsRunActivity reads pending separately on a legacy or failed personal list", async () => {
  const snapshot = await readActivity(async method => {
    if (method === "teams.list") return { teams: [] };
    if (method === "workflow.list_runs") throw new Error("temporary");
    if (method === "swarm.list_runs") return { runs: [] };
    const kind = method.split(".")[0];
    return { pending: [{ kind, session: "s", pending_id: kind }] };
  }, "s", undefined, () => true, () => "transient");
  expect(snapshot?.next.map(row => row.pending_id)).toEqual(["workflow", "swarm"]);
  expect(snapshot?.unread.has(undefined)).toBe(true);
  expect(snapshot?.failed).toBe(true);
});

test("TeamsRunActivity still reads personal runs when Teams is unavailable", async () => {
  const calls: string[] = [];
  const snapshot = await readActivity(async (method, params) => {
    calls.push(method);
    if (method === "teams.list" || params?.include_teams) throw new Error("Teams unavailable");
    return { pending: [], runs: [{ kind: "workflow", session: "s", run_id: "private" }] };
  }, "s", undefined, () => true, () => "denied");
  expect(snapshot?.next.map(row => row.run_id)).toEqual(["private"]);
  expect(calls[0]).toBe("teams.list");
  expect(calls.length).toBe(5);
});

test("TeamsRunActivity drops revoked retry targets even during a transient workflow failure", async () => {
  const snapshot = await readActivity(async method => {
    if (method === "teams.list") return { teams: [{ id: "retained", name: "Retained" }] };
    if (method === "workflow.list_runs") throw new Error("temporary");
    return { includes_teams: true, pending: [], runs: [
      { kind: "swarm", session: "s", team_id: "retained", run_id: "visible" },
    ] };
  }, "s", undefined, () => true, () => "transient");
  expect(snapshot?.teamsUnknown).toBe(false);
  expect(snapshot?.unread.has("retained")).toBe(true);
  expect(snapshot?.unread.has("revoked")).toBe(false);
});

test("TeamsRunActivity hides team rows when the directory cannot confirm them", async () => {
  const snapshot = await readActivity(async method => {
    if (method === "teams.list") throw new Error("unavailable");
    return { includes_teams: true, pending: [], runs: [
      { kind: "workflow", session: "s", run_id: "private" },
      { kind: "workflow", session: "s", run_id: "hidden", team_id: "blue" },
    ] };
  }, "s", undefined, () => true, () => "transient");
  expect(snapshot?.failed).toBe(true);
  expect(snapshot?.teamsUnknown).toBe(true);
  expect(snapshot?.next.map(row => row.run_id)).toEqual(["private"]);
});
