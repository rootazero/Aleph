
// Appended by qa/panel_altitude/context_opening.sh, never committed into App.test.tsx.
// Times opening Context until the request breakdown is visible: 5 warmups, 30 samples.
test("BENCH context opening", async () => {
  const { handlers } = chatGateway({
    "context.breakdown": () => ({
      session_key: "s-1", turn: 7, dynamic_bytes_sent: 20,
      layers: [{ name: "identity", zone: "stable", bytes: 100, tokens: 25 }],
      tools: [{ name: "Edit", schema_bytes: 70, description_bytes: 30 }],
      messages: { tool_results: 9, reasoning: 0, other: 2 },
    }),
  });
  const app = await openChat(handlers);
  const samples: number[] = [];
  for (let run = 0; run < 35; run += 1) {
    const started = performance.now();
    await openChatView(app, "Context");
    await app.waitFor("Last measured request · turn 7");
    const elapsed = performance.now() - started;
    if (run >= 5) samples.push(elapsed);
    await app.press("id:workspace-close");
    await app.waitFor("id:workspace-close", { state: "gone" });
  }
  console.log(`CONTEXT_OPENING_MS ${JSON.stringify(samples.map((value) => Number(value.toFixed(2))))}`);
}, 120_000); // Allow 35 full picker and Context layouts in debug builds.
