import { Canvas, cleanup, Image, Path2D, Picker, signal, Text, View, type CanvasRenderingContext2D, type GestureResponderEvent } from "nsh";
import { Button, Input } from "nsh/base";
import { CanvasModel } from "aleph/panel";
import { RpcError, type PanelSdk } from "../../shell/sdk";
import { newIdempotencyKey } from "../chatIdempotency";
import { encodeBase64 } from "./draftAttachments";

type Shape = {
  id: string; type: string; x: number; y: number; w: number; h: number; z: string;
  text?: string; title?: string; form?: string; d?: string; closed?: boolean; asset_id?: string;
  natural_w?: number; natural_h?: number;
  points?: [number, number, number][];
};
type Document = { canvas: { id: string; title: string; revision: number; shapes: Shape[] } };
type AssetChunk = { mime_type: string; data: string; offset: number; next_offset: number; size: number };
type UploadResult = { next_offset: number; asset_id: string | null };
type AssetLimits = { chunk: number; uploadChunk: number; max: number; images: [string, string][] };
type Batch = { canvas_id: string; base_revision: number; ops: unknown[] };

type Drag = { shape: Shape; x: number; y: number };


function drawShape(cx: CanvasRenderingContext2D, shape: Shape, selected: boolean, image?: string) {
  const { x, y, w, h } = shape;
  cx.lineWidth = 1.5;
  cx.strokeStyle = "#465164";
  cx.fillStyle = shape.type === "note" ? "#fff0ae" : "#e4ebf6";
  if (image) {
    cx.drawImage(image, x, y, w, h);
  } else if (shape.type === "path" && shape.d) {
    cx.save();
    cx.translate(x, y);
    const path = new Path2D(shape.d);
    if (shape.closed) cx.fill(path);
    cx.stroke(path);
    cx.restore();
  } else if (shape.type === "ink" && shape.points?.length) {
    cx.beginPath();
    const [[firstX, firstY], ...points] = shape.points;
    cx.moveTo(x + firstX, y + firstY);
    for (const [nextX, nextY] of points) cx.lineTo(x + nextX, y + nextY);
    cx.stroke();
  } else if (shape.type === "geo" && shape.form === "ellipse") {
    cx.beginPath();
    cx.ellipse(x + w / 2, y + h / 2, w / 2, h / 2, 0, 0, Math.PI * 2);
    cx.fill();
    cx.stroke();
  } else if (shape.type !== "text") {
    if (shape.type !== "frame") cx.fillRect(x, y, w, h);
    cx.strokeRect(x, y, w, h);
  }
  const label = shape.text ?? shape.title;
  if (label) {
    cx.fillStyle = "#172235";
    cx.font = "14px sans-serif";
    cx.textBaseline = "top";
    for (const [index, line] of label.split("\n").slice(0, Math.max(1, Math.floor((h - 16) / 18))).entries()) {
      cx.fillText(line, x + 8, y + 8 + index * 18);
    }
  }
  if (selected) {
    cx.strokeStyle = "#386be1";
    cx.lineWidth = 2;
    cx.strokeRect(x - 3, y - 3, w + 6, h + 6);
  }
}

export function CanvasEditor(props: { canvasId: string; sdk: PanelSdk; close(): void }) {
  const model = new CanvasModel();
  const document = signal<Document | null>(null);
  const images = signal(new Map<string, string>());
  const failedImages = signal(new Set<string>());
  const assetLimits = model.assetLimits() as AssetLimits;
  const uploading = signal(false);
  const selection = signal<string | null>(null);
  const preview = signal<Shape | null>(null);
  const notice = signal<string | null>(null);
  const ready = signal(false);
  const saving = signal(false);
  const editingText = signal<string | null>(null);
  const offset = signal({ x: 0, y: 0 });
  let drag: Drag | null = null;
  let mounted = true;
  let frame = { width: 400, height: 300 };
  const active = () => mounted && props.sdk.active();
  const params = () => ({ canvas_id: props.canvasId });
  const publish = () => {
    document.set(model.document() as Document | null);
    void loadImages();
  };
  const selected = () => document()?.canvas.shapes.find((shape) => shape.id === selection()) ?? null;
  const ordered = () => [...(document()?.canvas.shapes ?? [])].sort((left, right) => {
    if (left.z !== right.z) return left.z < right.z ? -1 : 1;
    return left.id < right.id ? -1 : Number(left.id !== right.id);
  });
  cleanup(() => { mounted = false; });

  let loadingImages = false;
  const imageIds = () => new Set((document()?.canvas.shapes ?? []).flatMap((shape) =>
    shape.type === "image" && shape.asset_id ? [shape.asset_id] : []));

  async function readImage(id: string) {
    const parts: string[] = [];
    let mime = "";
    let size = 0;
    let offset = 0;
    do {
      if (!active() || !imageIds().has(id)) return;
      const part = await props.sdk.invoke("canvas.asset.read_chunk", {
        ...params(), asset_id: id, offset,
      }) as AssetChunk;
      if (offset === 0) {
        mime = part.mime_type;
        size = part.size;
        if (!/^image\/[a-z0-9.+-]+$/.test(mime) ||
            !Number.isSafeInteger(size) || size <= 0 || size > assetLimits.max) {
          throw new Error("Invalid Canvas image metadata");
        }
      }
      const length = Math.min(assetLimits.chunk, size - offset);
      if (part.mime_type !== mime || part.size !== size || part.offset !== offset ||
          part.next_offset !== offset + length || typeof part.data !== "string" ||
          part.data.length !== 4 * Math.ceil(length / 3)) {
        throw new Error("Invalid Canvas image chunk");
      }
      parts.push(part.data);
      offset = part.next_offset;
    } while (offset < size);
    return `data:${mime};base64,${parts.join("")}`;
  }

  async function loadImages() {
    const wanted = imageIds();
    const current = images();
    if ([...current.keys()].some((id) => !wanted.has(id))) {
      images.set(new Map([...current].filter(([id]) => wanted.has(id))));
    }
    if (loadingImages || !active()) return;
    loadingImages = true;
    try {
      while (active()) {
        const id = [...imageIds()].find((id) => !images().has(id) && !failedImages().has(id));
        if (!id) break;
        try {
          const source = await readImage(id);
          if (source && active() && imageIds().has(id)) images.set(new Map(images()).set(id, source));
        } catch {
          if (active() && imageIds().has(id)) failedImages.set(new Set(failedImages()).add(id));
        }
      }
    } finally {
      loadingImages = false;
    }
  }

  async function refresh() {
    if (!active() || saving()) return;
    ready.set(false);
    notice.set(null);
    try {
      const reply = await props.sdk.invoke("canvas.get", params());
      if (!active()) return;
      if (!model.open(reply)) throw new Error("Invalid canvas");
      failedImages.set(new Set());
      publish();
      ready.set(true);
    } catch {
      if (active()) notice.set("Could not open this canvas.");
    }
  }

  async function submit(first: Batch) {
    saving.set(true);
    let batch: Batch | null = first;
    let conflicts = 0;
    try {
      while (batch && active()) {
        try {
          const reply = await props.sdk.invoke("canvas.apply", { ...batch, idempotency_key: newIdempotencyKey() }) as { revision?: number } | null;
          if (!active()) return;
          if (typeof reply?.revision !== "number" || !Number.isSafeInteger(reply.revision) || reply.revision <= batch.base_revision) {
            throw new Error("Invalid canvas revision");
          }
          batch = model.acknowledged(reply.revision) as Batch | null;
          conflicts = 0;
        } catch (error) {
          if (!(error instanceof RpcError) || !model.revisionConflict(error.code) || conflicts >= 2) throw error;
          conflicts += 1;
          const fresh = await props.sdk.invoke("canvas.get", params());
          if (!active()) return;
          batch = model.rebase(fresh) as Batch | null;
          if (!batch) throw new Error("Could not rebase canvas edits");
        }
        publish();
      }
    } catch {
      if (active()) {
        ready.set(false);
        notice.set("The change could not be confirmed. Reload this canvas before editing again.");
      }
    } finally {
      if (active()) saving.set(false);
    }
  }

  function dispatch(batch: unknown) {
    publish();
    if (batch) void submit(batch as Batch);
  }

  function commit(...ops: unknown[]) {
    if (!active() || !ready()) return;
    dispatch(model.commit(ops));
  }

  function upsert(shape: Shape) {
    commit({ op: "upsert_shape", shape });
  }

  function add(kind: "geo" | "note" | "text") {
    const z = model.nextZ();
    if (typeof z !== "string") return;
    const { x, y } = offset();
    const shape: Shape = {
      id: newIdempotencyKey(), type: kind, x: Math.max(0, frame.width / 2 - x - 75),
      y: Math.max(0, frame.height / 2 - y - 45), w: 150, h: 90, z,
    };
    if (kind === "geo") shape.form = "rect";
    else shape.text = kind === "note" ? "Note" : "Text";
    selection.set(shape.id);
    upsert(shape);
  }

  async function addImage() {
    if (!ready() || uploading() || !active()) return;
    uploading.set(true);
    notice.set(null);
    try {
      const extensions = assetLimits.images.flatMap(([mime, extension]) => mime === "image/jpeg" ? [extension, "jpeg"] : [extension]);
      const [picked] = await Picker.pickFiles({ filters: [{ name: "Images", extensions }], maxSize: assetLimits.max });
      if (!active() || !picked) return;
      const { file } = picked;
      if (!file) throw new Error("The selected image could not be read or exceeds the Canvas limit.");
      const extension = file.name.split(".").at(-1)?.toLowerCase().replace(/^jpeg$/, "jpg");
      const mime = assetLimits.images.find(([mime, suffix]) => mime === file.type || (!file.type && suffix === extension))?.[0];
      if (!mime || file.size <= 0 || file.size > assetLimits.max) throw new Error("Unsupported Canvas image.");
      const uploadId = newIdempotencyKey();
      const parts: string[] = [];
      let assetId: string | null = null;
      for (let offset = 0; offset < file.size; offset += assetLimits.uploadChunk) {
        const next = Math.min(offset + assetLimits.uploadChunk, file.size);
        const data = encodeBase64(new Uint8Array(await file.slice(offset, next).arrayBuffer()));
        if (!active()) return;
        const result = await props.sdk.invoke("canvas.asset.put_chunk", {
          ...params(), upload_id: uploadId, mime_type: mime, size: file.size, offset, data,
          idempotency_key: newIdempotencyKey(),
        }) as UploadResult;
        if (result.next_offset !== next || Boolean(result.asset_id) !== (next === file.size)) {
          throw new Error("Invalid Canvas upload acknowledgement.");
        }
        parts.push(data);
        assetId = result.asset_id;
      }
      if (!active() || !assetId) return;
      const source = `data:${mime};base64,${parts.join("")}`;
      const { width, height } = await Image.getSize(source);
      if (!active() || !ready()) return;
      if (!(width > 0 && height > 0 && Number.isFinite(width) && Number.isFinite(height))) {
        throw new Error("Invalid Canvas image dimensions.");
      }
      const z = model.nextZ();
      if (typeof z !== "string") return;
      const scale = Math.min(1, 320 / Math.max(width, height));
      const w = Math.max(1, width * scale);
      const h = Math.max(1, height * scale);
      const { x, y } = offset();
      const shape: Shape = {
        id: newIdempotencyKey(), type: "image", asset_id: assetId, natural_w: width, natural_h: height,
        x: Math.max(0, (frame.width - w) / 2 - x), y: Math.max(0, (frame.height - h) / 2 - y), w, h, z,
      };
      images.set(new Map(images()).set(assetId, source));
      selection.set(shape.id);
      upsert(shape);
    } catch (failure) {
      if (active()) notice.set((failure as Error).message);
    } finally {
      if (active()) uploading.set(false);
    }
  }

  function grant(event: GestureResponderEvent) {
    if (!ready()) return;
    const { x, y } = offset();
    const localX = event.locationX - x;
    const localY = event.locationY - y;
    const shape = ordered().reverse().find((shape) => localX >= shape.x && localX <= shape.x + shape.w
      && localY >= shape.y && localY <= shape.y + shape.h);
    selection.set(shape?.id ?? null);
    editingText.set(null);
    drag = shape ? { shape, x: localX, y: localY } : null;
  }

  function move(event: GestureResponderEvent) {
    if (!drag) return;
    const { x, y } = offset();
    preview.set({ ...drag.shape, x: drag.shape.x + event.locationX - x - drag.x, y: drag.shape.y + event.locationY - y - drag.y });
  }

  function release() {
    const shape = preview();
    if (shape && drag && (shape.x !== drag.shape.x || shape.y !== drag.shape.y)) upsert(shape);
    drag = null;
    preview.set(null);
  }

  void refresh();
  return (
    <View class="flex-1 min-w-0 min-h-0 gap-2 p-4">
      <View class="flex-row flex-wrap items-center gap-2">
        <Text class="text-lg font-semibold">{document()?.canvas.title ?? "Canvas"}</Text>
        <Button onPress={props.close}><Text>Back to canvases</Text></Button>
        <Button disabled={saving()} onPress={() => void refresh()}><Text>Reload canvas</Text></Button>
        <Button disabled={!ready()} onPress={() => add("geo")}><Text>Add rectangle</Text></Button>
        <Button disabled={!ready()} onPress={() => add("note")}><Text>Add note</Text></Button>
        <Button disabled={!ready()} onPress={() => add("text")}><Text>Add text</Text></Button>
        <Button disabled={!ready() || uploading()} onPress={() => void addImage()}><Text>{uploading() ? "Uploading image…" : "Add image"}</Text></Button>
        <Button disabled={!ready()} onPress={() => dispatch(model.undo())}><Text>Undo</Text></Button>
        <Button disabled={!ready()} onPress={() => dispatch(model.redo())}><Text>Redo</Text></Button>
        <Button disabled={!ready() || !selected()} onPress={() => {
          const shape = selected();
          if (!shape) return;
          commit({ op: "delete_shape", id: shape.id });
          selection.set(null);
          editingText.set(null);
        }}><Text>Delete selected shape</Text></Button>
        <Button disabled={!ready() || selected()?.text === undefined} onPress={() => editingText.set(selected()?.text ?? null)}><Text>Edit shape text</Text></Button>
      </View>
      <If when={notice()}><Text>{notice()}</Text></If>
      <If when={editingText() !== null}>
        <View class="flex-row items-center gap-2">
          <Input accessibilityLabel="Shape text" value={editingText() ?? ""} onChange={({ value }) => editingText.set(value)} />
          <Button disabled={!ready()} onPress={() => {
            const shape = selected();
            const text = editingText();
            if (shape && text !== null) upsert({ ...shape, text });
            editingText.set(null);
          }}><Text>Save shape text</Text></Button>
          <Button onPress={() => editingText.set(null)}><Text>Cancel</Text></Button>
        </View>
      </If>
      <Canvas class="flex-1 min-h-0 rounded-md" accessibilityLabel="Canvas drawing"
        onStartShouldSetResponder={() => ready()}
        onResponderGrant={grant}
        onResponderMove={move}
        onResponderRelease={release}
        onResponderTerminate={() => { drag = null; preview.set(null); }}
        onWheel={(event) => offset.set({ x: offset().x - event.delta.x, y: offset().y - event.delta.y })}
        draw={(cx, size) => {
          frame = size;
          cx.fillStyle = "#f5f7fb";
          cx.fillRect(0, 0, size.width, size.height);
          const { x, y } = offset();
          cx.translate(x, y);
          const moving = preview();
          const sources = images();
          for (const shape of ordered()) {
            drawShape(cx, moving?.id === shape.id ? moving : shape, selection() === shape.id,
              shape.asset_id ? sources.get(shape.asset_id) : undefined);
          }
        }}
      />
    </View>
  );
}
