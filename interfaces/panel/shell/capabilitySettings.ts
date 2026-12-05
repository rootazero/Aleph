import { newIdempotencyKey } from "../modules/chatIdempotency";
import { RpcError, type PanelSdk } from "./sdk";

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

export function capabilityReceiptMessage(receipt: CapabilitySettingReceipt): string {
  switch (receipt.outcome) {
    case "applied": return receipt.message ?? "Saved.";
    case "unchanged": return receipt.message ?? "Already saved.";
    case "restart_required": return receipt.message ?? "Saved. Restart the Gateway to apply this change.";
    case "apply_failed": return receipt.message ?? "Saved. The Gateway could not apply this change.";
  }
}
