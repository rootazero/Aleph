import { type ConnectionState, RpcError } from "./sdk";

export type PanelRpcEnvelope = { method: string; params: Record<string, unknown>; voice_binding?: string };
type RpcAnswer = { result?: unknown; error?: { code: number; message: string; data?: unknown } };

export function createPanelRpc(call: (topic: "aleph.rpc", envelope: PanelRpcEnvelope) => Promise<unknown>) {
  return async (method: string, params: Record<string, unknown>, voiceBinding?: string): Promise<unknown> => {
    const envelope: PanelRpcEnvelope = { method, params };
    if (voiceBinding !== undefined) envelope.voice_binding = voiceBinding;
    const answer = (await call("aleph.rpc", envelope)) as RpcAnswer;
    if (answer.error) throw new RpcError(answer.error.code, answer.error.message, answer.error.data);
    return answer.result ?? null;
  };
}

export function readConnection(value: unknown): ConnectionState | null {
  const raw = value as (Omit<ConnectionState, "voice_binding"> & { voice_binding?: unknown }) | null;
  if (!raw || (raw.state !== "connected" && raw.state !== "connecting" && raw.state !== "disconnected" && raw.state !== "unavailable") ||
      typeof raw.endpoint !== "string" || (raw.subject !== null && typeof raw.subject !== "string") || typeof raw.pairing !== "boolean") return null;
  const { state, endpoint, subject, pairing, voice_binding, token_authorization, browser_origin } = raw;
  const connection: ConnectionState = { state, endpoint, subject, pairing };
  if (state === "disconnected" && raw.transportInterrupted === true && endpoint.trim() && subject?.trim()) {
    connection.transportInterrupted = true;
  }
  if (token_authorization === true) connection.token_authorization = true;
  if (state === "connected" && typeof raw.live_events === "boolean") connection.live_events = raw.live_events;
  if (state === "connected" && raw.can_disconnect === true) connection.can_disconnect = true;
  if (state === "connected" && raw.shell_enrollment === true) connection.shell_enrollment = true;
  if (raw.durable_layout_storage === true) connection.durable_layout_storage = true;
  if (raw.native_browser_workspace === true) connection.native_browser_workspace = true;
  if (state === "connected" && typeof raw.max_message_bytes === "number" && raw.max_message_bytes > 0) connection.max_message_bytes = raw.max_message_bytes;
  if (state === "connected" && typeof raw.workspace_v1 === "boolean") connection.workspace_v1 = raw.workspace_v1;
  if (connection.live_events && connection.workspace_v1 && raw.workspace_apps_v1 === true) connection.workspace_apps_v1 = true;
  if (connection.live_events && connection.workspace_v1 && typeof raw.workspace_selection_v2 === "boolean") {
    connection.workspace_selection_v2 = raw.workspace_selection_v2;
  }
  if (connection.live_events && connection.workspace_v1 && typeof raw.workspace_selection_v4 === "boolean") {
    connection.workspace_selection_v4 = raw.workspace_selection_v4;
  }
  if (connection.live_events && connection.workspace_v1 &&
    typeof raw.workspace_selection_v3_paragraph === "boolean" && typeof raw.workspace_selection_v3_time === "boolean" &&
    raw.workspace_selection_v3 === (raw.workspace_selection_v3_paragraph || raw.workspace_selection_v3_time)) {
    connection.workspace_selection_v3 = raw.workspace_selection_v3;
    connection.workspace_selection_v3_paragraph = raw.workspace_selection_v3_paragraph;
    connection.workspace_selection_v3_time = raw.workspace_selection_v3_time;
  }
  if (connection.live_events && connection.workspace_v1 && typeof raw.workspace_design_review_v1 === "boolean") {
    connection.workspace_design_review_v1 = raw.workspace_design_review_v1;
  }
  if (state === "connected" && raw.workspace_tray === true) connection.workspace_tray = true;
  if (typeof browser_origin === "string" && browser_origin) connection.browser_origin = browser_origin;
  return state === "connected" && typeof voice_binding === "string" && voice_binding.trim()
    ? { ...connection, voice_binding }
    : connection;
}

export function connectionChanged(previous: ConnectionState, next: ConnectionState): boolean {
  return next.state !== previous.state || next.endpoint !== previous.endpoint ||
    next.transportInterrupted !== previous.transportInterrupted ||
    next.subject !== previous.subject || next.voice_binding !== previous.voice_binding ||
    next.live_events !== previous.live_events || next.native_browser_workspace !== previous.native_browser_workspace ||
    next.max_message_bytes !== previous.max_message_bytes || next.workspace_v1 !== previous.workspace_v1 ||
    next.workspace_design_review_v1 !== previous.workspace_design_review_v1 ||
    next.workspace_apps_v1 !== previous.workspace_apps_v1 ||
    next.workspace_selection_v3 !== previous.workspace_selection_v3 ||
    next.workspace_selection_v3_paragraph !== previous.workspace_selection_v3_paragraph ||
    next.workspace_selection_v3_time !== previous.workspace_selection_v3_time ||
    next.workspace_selection_v4 !== previous.workspace_selection_v4 ||
    next.workspace_selection_v2 !== previous.workspace_selection_v2 || next.workspace_tray !== previous.workspace_tray;
}
