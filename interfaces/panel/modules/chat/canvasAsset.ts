import type { CanvasModel } from "aleph/panel";
import type { PanelSdk } from "../../shell/sdk";

type AssetChunk = { mime_type: string; data: string; offset: number; next_offset: number; size: number };
export type AssetLimits = { chunk: number; uploadChunk: number; max: number; htmlMax: number; images: [string, string][] };
export type CanvasAsset = { kind: "html" | "image"; id: string };

export async function readCanvasAsset(sdk: Pick<PanelSdk, "invoke">, model: CanvasModel, assetLimits: AssetLimits,
  canvasId: string, asset: CanvasAsset, active: () => boolean) {
  const parts: string[] = [];
  let mime = "";
  let size = 0;
  let offset = 0;
  do {
    if (!active()) return;
    const part = await sdk.invoke("canvas.asset.read_chunk", {
      canvas_id: canvasId, asset_id: asset.id, offset,
    }) as AssetChunk;
    if (!active()) return;
    if (offset === 0) {
      mime = part.mime_type;
      size = part.size;
      const validMime = asset.kind === "html" ? mime === "text/html" : /^image\/[a-z0-9.+-]+$/.test(mime);
      const sizeLimit = asset.kind === "html" ? assetLimits.htmlMax : assetLimits.max;
      if (!validMime || !Number.isSafeInteger(size) || size <= 0 || size > sizeLimit) {
        throw new Error("Invalid Canvas asset metadata");
      }
    }
    const length = Math.min(assetLimits.chunk, size - offset);
    if (part.mime_type !== mime || part.size !== size || part.offset !== offset ||
        part.next_offset !== offset + length || typeof part.data !== "string" ||
        part.data.length !== 4 * Math.ceil(length / 3)) {
      throw new Error("Invalid Canvas asset chunk");
    }
    parts.push(part.data);
    offset = part.next_offset;
  } while (offset < size);
  const encoded = parts.join("");
  if (asset.kind === "image") return `data:${mime};base64,${encoded}`;
  const html = model.decodeHtml(encoded);
  if (typeof html !== "string") throw new Error("Invalid Canvas HTML encoding");
  return html;
}
