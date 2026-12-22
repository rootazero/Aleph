import { expect, open, test } from "nsh/test";
import { RpcError } from "../../shell/sdk";
import { encodeBase64 } from "./draftAttachments";
import { exportConversationArtifact, saveConversationMarkdown } from "./ConversationFiles";

const chunkBytes = 700 * 1024;
const receipt = { id: "document", filename: "conversation.md", size: 1 };
const chunk = { filename: receipt.filename, size: 1, offset: 0, data: "eA==" };
const current = () => true;

function gateway(invoke: (method: string, params?: Record<string, unknown>) => Promise<unknown>) {
  const connection = {};
  return { active: current, connectionScope: () => connection, invoke };
}

async function failure(action: Promise<unknown>) {
  try { await action; } catch (error) { return error; }
  throw new Error("Expected a rejected export");
}

test("conversation markdown uses the system clipboard and web download host", async () => {
  const app = await open("./conversationExport.fixture.tsx", {
    platform: "web", host: { handlers: { "aleph.downloadArtifact": { ok: true } } },
  });
  await app.waitFor("copy-requested download-started");
  expect(app.clipboard()).toBe("Hello");
  expect(app.host.calls().filter(call => call.name === "aleph.downloadArtifact").map(call => call.data))
    .toEqual([{ session_key: "chat", id: "file", size: 5 }]);
});

test("conversation markdown copies every page with Chinese and emoji split across chunks", async () => {
  const text = "earliest\n" + "x".repeat(chunkBytes - 10) + "中" + "y".repeat(chunkBytes - 4) + "🙂\nlatest";
  const bytes = new TextEncoder().encode(text);
  const offsets: number[] = [];
  const sdk = gateway(async (method, params) => {
    expect(params?.session_key).toBe("chat");
    if (method === "session.export_html") {
      expect(params?.format).toBe("markdown");
      expect(typeof params?.idempotency_key).toBe("string");
      return { ...receipt, size: bytes.length };
    }
    expect(method).toBe("artifacts.read_chunk");
    expect(params?.id).toBe(receipt.id);
    const offset = params?.offset as number;
    offsets.push(offset);
    return { filename: receipt.filename, size: bytes.length, offset,
      data: encodeBase64(bytes.subarray(offset, offset + chunkBytes)) };
  });
  const copied: string[] = [];
  const result = await saveConversationMarkdown(sdk, "chat", "copy", current, {
    writeText: async text => { copied.push(text); return "written"; },
  });
  expect(result).toBe("copied");
  expect(offsets).toEqual([0, chunkBytes, 2 * chunkBytes]);
  expect(copied.length).toBe(1);
  expect(copied[0] === text).toBe(true);
});

test("conversation markdown keeps filename-only legacy export but refuses unusable receipts", async () => {
  const old = { filename: receipt.filename, url: "/v1/artifacts/not-an-id" };
  for (const format of ["html", "markdown"] as const) {
    expect(await exportConversationArtifact(gateway(async () => old), "chat", format)).toBe(receipt.filename);
  }
  const writes: string[] = [];
  for (const result of [null, old, { ...receipt, id: " " }, { ...receipt, filename: "" },
    ...[0, -1, 0.5, "1", 50 * 1024 * 1024 + 1].map(size => ({ ...receipt, size }))]) {
    const sdk = gateway(async () => result);
    await failure(saveConversationMarkdown(sdk, "chat", "download", current, {
      saveNativeArtifact: async () => { writes.push("save"); return true; },
    }));
  }
  expect(writes).toEqual([]);
});

test("conversation markdown refuses invalid chunk sequence, data and total before writing", async () => {
  const copied: string[] = [];
  for (const reply of [null, { ...chunk, offset: 1 }, { ...chunk, filename: "other.md" }, { ...chunk, size: 2 },
    ...["", "eA=", "AB==", "!AAA", "eHg=", "/w==", "5A=="].map(data => ({ ...chunk, data }))]) {
    const sdk = gateway(async method => method === "session.export_html" ? receipt : reply);
    await failure(saveConversationMarkdown(sdk, "chat", "copy", current, {
      writeText: async text => { copied.push(text); return "written"; },
    }));
  }
  expect(copied).toEqual([]);
});

test("conversation markdown rejects short and repeated chunks without another read", async () => {
  for (const first of ["eA==", encodeBase64(new Uint8Array(chunkBytes))]) {
    const size = chunkBytes * 2;
    let reads = 0;
    const sdk = gateway(async method => {
      if (method === "session.export_html") return { ...receipt, size };
      if (++reads > 2) throw new Error("Read past invalid offset");
      return { ...chunk, size, data: first };
    });
    const writes: string[] = [];
    await failure(saveConversationMarkdown(sdk, "chat", "copy", current, {
      writeText: async () => { writes.push("copy"); return "written"; },
    }));
    expect(reads).toBe(first === "eA==" ? 1 : 2);
    expect(writes).toEqual([]);
  }
});

test("conversation markdown late export cannot cross accounts or a return to the same session", async () => {
  for (const change of ["connection", "session", "return", "inactive"]) {
    for (const stage of ["download", "copy", "chunk"]) {
      let resolve!: (value: unknown) => void;
      let waiting!: () => void;
      const started = new Promise<void>(done => { waiting = done; });
      let epoch = 1, key = "chat", active = true, connection = {};
      const sdk = gateway(async method => {
        if (stage === "chunk" && method === "session.export_html") return receipt;
        return new Promise(done => { resolve = done; waiting(); });
      });
      sdk.connectionScope = () => connection;
      sdk.active = () => active;
      const writes: string[] = [];
      const result = saveConversationMarkdown(sdk, key, stage === "download" ? "download" : "copy",
        () => key === "chat" && epoch === 1, {
          writeText: async () => { writes.push("copy"); return "written"; },
          saveNativeArtifact: async () => { writes.push("save"); return true; },
        });
      await started;
      if (change === "connection") connection = {};
      if (change === "session") key = "other";
      if (change === "return") { key = "other"; epoch++; key = "chat"; }
      if (change === "inactive") active = false;
      resolve(stage === "chunk" ? chunk : receipt);
      expect(await result).toBe("stale");
      expect(writes).toEqual([]);
    }
  }
});

test("conversation markdown makes no request for a stale scope and discards late errors", async () => {
  let live = false;
  let calls = 0;
  const sdk = gateway(async () => {
    calls++;
    live = false;
    throw new RpcError(403, "Denied");
  });
  const run = () => saveConversationMarkdown(sdk, "chat", "copy", () => live, { writeText: async () => "written" });
  expect(await run()).toBe("stale");
  expect(calls).toBe(0);
  live = true;
  expect(await run()).toBe("stale");
  expect(calls).toBe(1);
});

test("conversation markdown waits for native save and distinguishes cancellation and web handoff", async () => {
  const sdk = gateway(async method => { expect(method).toBe("session.export_html"); return receipt; });
  const saved: string[] = [];
  for (const accepted of [true, false]) {
    let settle!: (accepted: boolean) => void;
    let opened!: () => void;
    const dialog = new Promise<void>(resolve => { opened = resolve; });
    const result = saveConversationMarkdown(sdk, "chat", "download", current, {
      saveNativeArtifact: (key, id) => new Promise(resolve => {
        settle = accepted => { if (accepted) saved.push(key, id); resolve(accepted); };
        opened();
      }),
    });
    await dialog;
    expect(await Promise.race([result, Promise.resolve("pending")])).toBe("pending");
    settle(accepted);
    expect(await result).toBe(accepted ? "saved" : "cancelled");
  }
  expect(saved).toEqual(["chat", "document"]);
  const downloads: unknown[] = [];
  expect(await saveConversationMarkdown(sdk, "chat", "download", current, {
    downloadArtifact: async data => { downloads.push(data); return { ok: true }; },
  })).toBe("download-started");
  expect(downloads).toEqual([{ session_key: "chat", id: "document", size: 1 }]);
});

test("conversation markdown never reports stale writes, denied export or failed delivery as saved", async () => {
  const denied = new RpcError(403, "Denied");
  const reject = async () => { throw denied; };
  const sdk = gateway(async method => method === "session.export_html" ? receipt : chunk);
  expect(await failure(saveConversationMarkdown(gateway(reject), "chat", "copy", current, { writeText: reject }))).toBe(denied);
  expect(await saveConversationMarkdown(sdk, "chat", "copy", current, { writeText: async () => "requested" })).toBe("copy-requested");
  await failure(saveConversationMarkdown(sdk, "chat", "copy", current, { writeText: async () => "failed" }));
  await failure(saveConversationMarkdown(sdk, "chat", "download", current, { downloadArtifact: async () => ({ ok: "true" }) }));
  await failure(saveConversationMarkdown(sdk, "chat", "download", current, { saveNativeArtifact: reject }));
  await failure(saveConversationMarkdown(sdk, "chat", "download", current, {}));
  for (const action of ["copy", "download"] as const) {
    let live = true;
    expect(await saveConversationMarkdown(sdk, "chat", action, () => live, {
      writeText: async () => { live = false; return "written"; },
      saveNativeArtifact: async () => { live = false; return true; },
    })).toBe("stale");
  }
});
