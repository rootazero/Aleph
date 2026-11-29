// The original Tauri Panel token wall, backed by NSH Storage on Desktop.
// Local Desktop IPC never calls these functions: the OS authenticates it.
import { host, Storage } from "nsh";

export const DEVICE_TOKEN_KEY = "aleph_device_token";
export const GATEWAY_TOKEN_KEY = "aleph_gateway_token";

export type CredentialKind = "bootstrap_ticket" | "device_token" | "token";
export type PairParams = { bootstrap_ticket?: string; device_token?: string; token?: string; device_id?: string };
export type PairResult = { device_id?: string; device_token?: string } | null;
export type PairAnswer = { result?: PairResult; error?: { code: number; message: string } };

export function classifyCredential(secret: string): CredentialKind {
  if (secret.startsWith("aleph-bt-")) return "bootstrap_ticket";
  if (secret.startsWith("aleph-dt-")) return "device_token";
  return "token";
}

export async function pairingParams(secret: string): Promise<PairParams> {
  const kind = classifyCredential(secret);
  if (kind === "bootstrap_ticket") return { bootstrap_ticket: secret };
  // The original Tauri flow sends only the token. Core resolves its device
  // identity; no user-facing or client-asserted Device ID is required.
  if (kind === "device_token") return { device_token: secret };
  return { token: secret };
}

export async function storedPairingParams(): Promise<PairParams | null> {
  const device = await Storage.getItem(DEVICE_TOKEN_KEY);
  if (device) return { device_token: device };
  const legacy = await Storage.getItem(GATEWAY_TOKEN_KEY);
  return legacy ? { token: legacy } : null;
}

export async function persistPairedCredential(secret: string, result: PairResult): Promise<void> {
  const kind = classifyCredential(secret);
  if (kind === "token") {
    await Storage.setItem(GATEWAY_TOKEN_KEY, secret);
    return;
  }
  const token = kind === "bootstrap_ticket" ? result?.device_token : secret;
  if (!token) throw new Error("The Gateway did not return a device token to save");
  await Storage.setItem(DEVICE_TOKEN_KEY, token);
}

export async function clearRejectedCredentials(): Promise<void> {
  await Promise.all([
    Storage.removeItem(DEVICE_TOKEN_KEY),
    Storage.removeItem(GATEWAY_TOKEN_KEY),
  ]);
}

export async function connectRemote(): Promise<PairAnswer | null> {
  const params = await storedPairingParams();
  if (!params) return null;
  const answer = await host.call("aleph.connect", params) as PairAnswer;
  if (answer.error?.code === -32000) await clearRejectedCredentials();
  return answer;
}
