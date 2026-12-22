import { expect, test } from "nsh/test";
import { readActivity } from "./readActivity";

test("TeamsRunActivity needs no directory for aggregate private snapshots without team rows", async () => {
  const calls: string[] = [];
  const snapshot = await readActivity(async (method, params) => {
    calls.push(method);
    if (method === "teams.list") throw new Error("unexpected directory read");
    return { includes_teams: params?.include_teams, pending: [], runs: [] };
  }, "s", undefined, () => true, () => "transient");
  expect(calls.length).toBe(4);
  expect(snapshot?.failed).toBe(false);
  expect(snapshot?.next).toEqual([]);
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
