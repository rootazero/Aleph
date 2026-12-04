export function groupToolCalls(keys: string[], groupableRun: (key: string) => string | undefined) {
  const visible: string[] = [];
  const groups = new Map<string, string[]>();
  const anchor = new Map<string, string>();
  let currentRun: string | undefined;
  let leader: string | undefined;
  for (const key of keys) {
    const run = groupableRun(key);
    if (!leader || !run || run !== currentRun) {
      visible.push(key);
      leader = run ? key : undefined;
      currentRun = run;
      continue;
    }
    const members = groups.get(leader);
    if (members) members.push(key);
    else groups.set(leader, [leader, key]);
    anchor.set(key, leader);
  }
  return { keys: visible, groups, anchor };
}
