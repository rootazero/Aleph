import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";

export type CapabilityGroupMember = {
  id: string;
  native_enabled: boolean;
  effective_enabled: boolean;
  provider: string;
  status?: string;
  outcome?: string;
  error?: string;
};

export type CapabilitySetting = {
  id: string;
  kind: string;
  category: string;
  label: string;
  origin: string;
  scope?: string;
  aliases: string[];
  configured_enabled: boolean;
  effective_enabled: boolean;
  runtime_state: string;
  blocked_reason?: string;
  editable: boolean;
  revision: string;
  description?: string;
  param_hint?: string;
  group?: string;
  members?: CapabilityGroupMember[];
};

export type CapabilitySettingReceipt = {
  item: CapabilitySetting;
  outcome: "applied" | "restart_required" | "apply_failed" | "unchanged";
  message?: string;
};

export async function capabilitySettings(sdk: PanelSdk): Promise<CapabilitySetting[]> {
  const result = await sdk.invoke("capabilities.settings.list") as { items?: CapabilitySetting[] };
  if (!Array.isArray(result?.items)) throw new Error("Gateway returned unreadable capability settings.");
  return result.items;
}

export async function setCapabilitySetting(
  sdk: PanelSdk, item: CapabilitySetting, enabled: boolean,
): Promise<CapabilitySettingReceipt> {
  const result = await sdk.invoke("capabilities.settings.set", {
    id: item.id, enabled, revision: item.revision, idempotency_key: newIdempotencyKey(),
  }) as CapabilitySettingReceipt;
  if (result?.item?.id !== item.id || !result.outcome) throw new Error("Gateway returned an unreadable capability receipt.");
  return result;
}

export function capabilityRevisionConflict(error: unknown): boolean {
  if (!(error instanceof RpcError) || typeof error.data !== "object" || error.data === null) return false;
  return "kind" in error.data && error.data.kind === "revision_conflict";
}

export function capabilityReceiptMessage(receipt: CapabilitySettingReceipt, chinese = false): string {
  switch (receipt.outcome) {
    case "applied":
      if (chinese && receipt.message === "Saved; member transitions are in progress") return "已保存。成员正在切换。";
      return receipt.message ?? (chinese ? "已保存。" : "Saved.");
    case "unchanged": return receipt.message ?? (chinese ? "已是最新，无需保存。" : "Already saved.");
    case "restart_required": return receipt.message ?? (chinese ? "已保存。重启 Gateway 后生效。" : "Saved. Restart the Gateway to apply this change.");
    case "apply_failed": return receipt.message ?? (chinese ? "已保存，但 Gateway 未能应用此更改。" : "Saved. The Gateway could not apply this change.");
  }
}
