import { type Translator } from "../i18n";
import { cleanup, colorScheme, effect, signal, token, View, WebView, type WebViewRef } from "nsh";
import { PanelModel } from "aleph/panel";
import { newIdempotencyKey } from "./chatIdempotency";
import { communityDocument } from "./communityDocument";
import type { Appearance } from "../shell/prefs";
import type { PanelSdk } from "../shell/sdk";
import type { PanelTab } from "../shell/view";
import { PanelStatus } from "../ui";

type ModuleChunk = { bytes_base64: string; offset: number; next_offset: number; size: number };

const terminalEffects = new Set(["pty.spawn", "pty.attach", "pty.input", "pty.resize", "pty.close"]);
const record = (value: unknown): value is Record<string, unknown> =>
  typeof value === "object" && value !== null && !Array.isArray(value);

// Error payloads are part of the third-party module protocol.
export function communityFailureReply(reason: "identity" | "denied" | "call", failure?: unknown) {
  if (reason === "identity") return { error: "Panel module identity mismatch" };
  if (reason === "denied") return { error: "Panel capability denied" };
  return { error: failure instanceof Error ? failure.message : "Panel call failed" };
}

export function CommunityModule(props: {
  t: Translator;
  sdk: PanelSdk;
  tab: PanelTab;
  revision: number;
  projectGeneration: number;
  appearance: () => Appearance | undefined;
  fontFactor: () => number;
}) {
  const { sdk, tab } = props;
  const allowed = new Set(tab.permissions);
  const subscriptions = new Map<number, () => void>();
  const pending = new Set<number>();
  const status = signal<"loading" | "mounted" | "failed">("loading");
  let frame: WebViewRef | undefined;
  let ready = false;
  let started = false;
  let described = false;
  let disposed = false;
  let deadline: ReturnType<typeof setTimeout> | undefined;

  const current = () => !disposed && sdk.active() && sdk.connection().state === "connected";
  const send = (value: object) => frame?.postMessage(JSON.stringify(value));
  const theme = () => ({
    mode: props.appearance()?.scheme ?? "system",
    // The altitude theme on screen now; it replaces the retired accent.
    altitude: colorScheme() === "dark" ? props.appearance()?.dark ?? "andromeda" : props.appearance()?.light ?? "cloudLine",
    scheme: colorScheme(),
    fontScale: props.fontFactor(),
    palette: {
      background: token("background"), foreground: token("foreground"),
      primary: token("primary"), "primary-foreground": token("primary-foreground"),
      card: token("card"), "card-foreground": token("card-foreground"),
      muted: token("muted"), "muted-foreground": token("muted-foreground"),
      border: token("border"), ring: token("ring"),
      sidebar: token("sidebar"), "sidebar-foreground": token("sidebar-foreground"),
      radius: `${token("radius")}px`,
    },
  });
  let sentTheme = "";
  effect(() => {
    const next = theme();
    const encoded = JSON.stringify(next);
    if (!started || !current() || encoded === sentTheme) return;
    sentTheme = encoded;
    send({ kind: "theme", theme: next });
  });
  const release = () => {
    for (const stop of subscriptions.values()) stop();
    subscriptions.clear();
    pending.clear();
    clearTimeout(deadline);
  };
  const dispose = () => {
    if (disposed) return;
    disposed = true;
    release();
    send({ kind: "dispose" });
  };
  const fail = () => {
    if (disposed) return;
    dispose();
    status.set("failed");
  };
  deadline = setTimeout(fail, 30_000);
  cleanup(dispose);

  const load = async () => {
    const { chunk, total } = PanelModel.moduleLimits() as { chunk: number; total: number };
    const chunks: string[] = [];
    let offset = 0;
    let length: number | undefined;
    do {
      const part = await sdk.invoke("panel.module.get", {
        key: tab.sourceKey, revision: props.revision, project_generation: props.projectGeneration, offset,
      }) as ModuleChunk;
      if (!current()) return;
      length ??= part.size;
      if (!Number.isSafeInteger(length) || length <= 0 || length > total || length !== part.size ||
          part.offset !== offset || part.next_offset !== Math.min(offset + chunk, length) ||
          typeof part.bytes_base64 !== "string" || part.bytes_base64.length > Math.ceil(chunk / 3) * 4) {
        throw Error("Invalid community module response");
      }
      chunks.push(part.bytes_base64);
      offset = part.next_offset;
    } while (offset < length);
    if (!tab.integrity || !PanelModel.verifyModule(chunks, tab.integrity)) {
      throw Error("Community module integrity mismatch");
    }
    if (!current()) return;
    for (const data of chunks) send({ kind: "chunk", data });
    const initialTheme = theme();
    sentTheme = JSON.stringify(initialTheme);
    started = true;
    send({ kind: "start", context: { epoch: sdk.generation, theme: initialTheme } });
  };

  const handleRequest = async (message: Record<string, unknown>, id: number) => {
    const reply = (body: object) => {
      if (current()) send({ kind: "reply", id, ...body });
    };
    try {
      if (!described) {
        if (message.kind === "describe" && record(message.description) &&
            PanelModel.verifyModuleDescription(message.description, tab.sourceKey)) {
          described = true;
          reply({ result: null });
        } else {
          reply(communityFailureReply("identity"));
        }
        return;
      }
      if (message.kind === "invoke" && typeof message.method === "string" && allowed.has(message.method)) {
        const params = record(message.params) ? message.params : {};
        const result = await sdk.invoke(message.method, terminalEffects.has(message.method)
          ? { ...params, idempotency_key: newIdempotencyKey() }
          : params);
        reply({ result });
        return;
      }
      if (message.kind === "subscribe" && typeof message.topic === "string" &&
          allowed.has(`events.subscribe:${message.topic}`) && typeof message.subscription === "number" &&
          Number.isSafeInteger(message.subscription) && !subscriptions.has(message.subscription) && subscriptions.size < 16) {
        const { topic, subscription } = message;
        subscriptions.set(subscription, sdk.on(topic, (event) => {
          if (current() && event.topic === topic) send({ kind: "event", subscription, event });
        }));
        reply({ result: null });
        return;
      }
      reply(communityFailureReply("denied"));
    } catch (error) {
      reply(communityFailureReply("call", error));
    } finally {
      pending.delete(id);
    }
  };

  const receive = ({ data }: { data: string }) => {
    if (!current() || typeof data !== "string" || data.length > 512 * 1024) return;
    let message: unknown;
    try { message = JSON.parse(data); } catch { return; }
    if (!record(message)) return;
    if (message.kind === "ready" && !ready) {
      ready = true;
      void load().catch(fail);
      return;
    }
    if (!started) return;
    if (message.kind === "failed") { fail(); return; }
    if (message.kind === "mounted" && described) { clearTimeout(deadline); status.set("mounted"); return; }
    if (message.kind === "navigate" && described && record(message.key)) {
      const { plugin_id, tab_id } = message.key;
      if (typeof plugin_id === "string" && typeof tab_id === "string") sdk.navigate(`${plugin_id}:${tab_id}`);
      return;
    }
    if (message.kind === "unsubscribe" && typeof message.subscription === "number") {
      subscriptions.get(message.subscription)?.();
      subscriptions.delete(message.subscription);
      return;
    }
    if (typeof message.id !== "number" || !Number.isSafeInteger(message.id) || pending.has(message.id) || pending.size >= 32) return;
    pending.add(message.id);
    void handleRequest(message, message.id);
  };

  return (
    <View class="flex-1">
      <If when={status() === "loading"}><PanelStatus message={props.t("operations.panel.loading_name", { name: String(tab.label) })} /></If>
      <If when={status() === "failed"}><PanelStatus error message={props.t("operations.panel.name_could_not_be_opened", { name: String(tab.label) })} /></If>
      <If when={status() !== "failed"}>
        <WebView html={communityDocument} incognito class="flex-1" accessibilityLabel={tab.label}
          ref={(value) => { frame = value; }} onMessage={receive} onError={fail} />
      </If>
    </View>
  );
}
