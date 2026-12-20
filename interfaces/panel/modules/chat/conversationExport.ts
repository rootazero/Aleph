import { Clipboard, host, platform } from "nsh";
import { MarkdownChunks, PanelModel } from "aleph/panel";
import type { PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";

type ExportSdk = Pick<PanelSdk, "invoke" | "active" | "connectionScope">;
type ExportReceipt = { filename?: unknown; id?: unknown; size?: unknown };
type FileAddress = { session_key: string; id: string; size: number };
type DownloadResult = "saved" | "cancelled" | "download-started";
type MarkdownResult = DownloadResult | "copied" | "copy-requested" | "stale";
type ExportHost = {
  writeText?: typeof Clipboard.writeText;
  saveNativeArtifact?: typeof PanelModel.saveNativeArtifact;
  downloadArtifact?: (file: FileAddress) => Promise<unknown>;
};

export function conversationFileHost(): ExportHost {
  return {
    writeText: text => Clipboard.writeText(text),
    saveNativeArtifact: PanelModel.nativeArtifactSaveAvailable()
      ? (key, id) => PanelModel.saveNativeArtifact(key, id) : undefined,
    downloadArtifact: platform.os === "web" && host.available()
      ? file => host.call("aleph.downloadArtifact", file) : undefined,
  };
}

export async function downloadConversationFile(output: ExportHost, file: FileAddress): Promise<DownloadResult> {
  if (output.saveNativeArtifact) {
    const saved = await output.saveNativeArtifact(file.session_key, file.id);
    return saved ? "saved" : "cancelled";
  }
  const answer = await output.downloadArtifact?.(file) as { ok?: unknown } | null;
  if (answer?.ok !== true) throw new Error("Conversation download failed");
  return "download-started";
}

function requestExport(sdk: Pick<PanelSdk, "invoke">, session_key: string, format: "html" | "markdown") {
  return sdk.invoke("session.export_html", {
    session_key, format, idempotency_key: newIdempotencyKey(),
  }) as Promise<ExportReceipt | null>;
}

export async function exportConversationArtifact(sdk: Pick<PanelSdk, "invoke">, sessionKey: string, format: "html" | "markdown") {
  const result = await requestExport(sdk, sessionKey, format);
  if (typeof result?.filename !== "string" || !result.filename) throw new Error("Invalid export receipt");
  return result.filename;
}

/** `current` must check the conversation key and epoch, including a switch away and back. */
export async function saveConversationMarkdown(
  sdk: ExportSdk, sessionKey: string, action: "copy" | "download", current: () => boolean,
  output = conversationFileHost(),
): Promise<MarkdownResult> {
  const connection = sdk.connectionScope();
  const active = () => sdk.active() && sdk.connectionScope() === connection && current();
  if (!active()) return "stale";
  const available = action === "copy" ? output.writeText : output.saveNativeArtifact ?? output.downloadArtifact;
  if (!available) throw new Error("Conversation export unavailable");
  try {
    const receipt = await requestExport(sdk, sessionKey, "markdown");
    if (!active()) return "stale";
    const { id, filename, size } = receipt ?? {};
    if (typeof id !== "string" || !id.trim() || typeof filename !== "string" || !filename.trim() ||
        typeof size !== "number" || !Number.isSafeInteger(size) || size <= 0 || size > 50 * 1024 * 1024) {
      throw new Error("Invalid Markdown export receipt");
    }
    if (action === "download") {
      if (!active()) return "stale";
      const result = await downloadConversationFile(output, { session_key: sessionKey, id, size });
      return active() ? result : "stale";
    }

    const chunks = new MarkdownChunks(size);
    try {
      for (let offset = 0; offset < size;) {
        if (!active()) return "stale";
        const chunk = await sdk.invoke("artifacts.read_chunk", { session_key: sessionKey, id, offset }) as
          { offset?: unknown; size?: unknown; filename?: unknown; data?: unknown } | null;
        if (!active()) return "stale";
        if (chunk?.offset !== offset || chunk.size !== size || chunk.filename !== filename || typeof chunk.data !== "string") {
          throw new Error("Inconsistent Markdown export chunk");
        }
        const next = chunks.append(chunk.data);
        if (next == null) throw new Error("Incomplete Markdown export");
        offset = next;
      }
      const text = chunks.finish();
      if (text == null) throw new Error("Invalid Markdown encoding");
      if (!active()) return "stale";
      const written = await output.writeText?.(text);
      if (!active()) return "stale";
      if (written === "written") return "copied";
      if (written === "requested") return "copy-requested";
      throw new Error("Clipboard write failed");
    } finally {
      chunks.dispose();
    }
  } catch (error) {
    if (!active()) return "stale";
    throw error;
  }
}
