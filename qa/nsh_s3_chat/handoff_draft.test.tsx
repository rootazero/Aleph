// Appended to the isolated copy of the baseline App.test.tsx by handoff_bench.py.
test("handoff baseline opens an empty draft", async () => {
  const { session, history } = draftFixture;
  const handlers = gateway({
    "sessions.list": () => ({ sessions: [session], count: 1 }),
    "chat.history": (params) => {
      expect((params as { session_key: string }).session_key).toBe(session.key);
      return history;
    },
  });
  const app = await openPanel({ storage: {}, host: { handlers } });
  const row = `label:Open chat ${session.topic || session.label || session.key}`;
  const hero = "Where shall we start?";
  const messages = history.messages.map(message => message.content);
  const visibleMessages = () => messages.filter(text => app.shows(text)).length;

  await app.waitFor(hero);
  await app.press(row);
  for (const text of messages) await app.waitFor(text);
  const visible = [visibleMessages()];
  expect(app.shows(hero)).toBe(false);
  const before = app.host.calls().length;
  const start = performance.now();
  await app.press("label:Start new conversation");
  await app.waitFor(hero);
  const ns = Math.round((performance.now() - start) * 1e6);
  visible.push(visibleMessages());
  expect(app.value("label:Message")).toBe("");
  const requests = app.host.calls().slice(before).filter(call => call.name === "aleph.rpc")
    .map(call => (call.data as { method: string }).method);
  expect(requests.filter(method => !["agents.teams", "thinking.get"].includes(method))).toEqual([]);
  await app.press(row);
  for (const text of messages) await app.waitFor(text);
  visible.push(visibleMessages());
  expect(visible).toEqual([messages.length, 0, messages.length]);
  console.log(`HANDOFF_DRAFT ${JSON.stringify({ ns, visible })}`);
});
