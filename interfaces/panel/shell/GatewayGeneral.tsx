import { batch, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { newIdempotencyKey } from "../modules/chatIdempotency";
import { HOST_UNAVAILABLE, RpcError, type PanelSdk } from "./sdk";

const options = [
  { value: null, en: "System language", zh: "系统语言" },
  { value: "en", en: "English", zh: "英语" },
  { value: "zh", en: "Chinese", zh: "简体中文" },
] as const;

type Language = string | null;
type GeneralConfig = { language?: Language };
type ConfigReload = { ok: boolean; reloaded: string[]; failed: { subsystem: string }[] };

function languageOption(value: Language): Language {
  if (value?.toLowerCase().startsWith("zh")) return "zh";
  if (value?.toLowerCase().startsWith("en")) return "en";
  return null;
}

export function createGatewayGeneral(chinese: () => boolean, onLanguage: (language: Language) => void) {
  let sdk: PanelSdk | null = null;
  const config = signal<GeneralConfig | null>(null);
  const pending = signal(false);
  const readRequired = signal(false);
  const error = signal<string | null>(null);
  const notice = signal<string | null>(null);
  const text = (en: string, zh: string) => chinese() ? zh : en;

  async function read(current: PanelSdk) {
    try {
      const result = await current.invoke("general_config.get") as GeneralConfig;
      if (!current.active()) return;
      batch(() => {
        config.set(result);
        onLanguage(result.language ?? null);
        readRequired.set(false);
      });
    } catch (failure) {
      if (current.active()) batch(() => {
        config.set(null);
        onLanguage(null);
      });
      throw failure;
    }
  }

  async function perform(operation: (current: PanelSdk) => Promise<void>, writing = false) {
    const current = sdk;
    if (!current?.active() || pending() || (writing && readRequired())) return;
    pending.set(true);
    error.set(null);
    notice.set(null);
    try {
      await operation(current);
    } catch (failure) {
      if (!current.active()) return;
      if (writing && failure instanceof RpcError && failure.code === HOST_UNAVAILABLE) {
        readRequired.set(true);
        error.set(text("The outcome is unknown. Refresh before retrying.", "操作结果未知，请先刷新再重试。"));
      } else {
        error.set((failure as Error).message);
      }
    } finally {
      if (current.active()) pending.set(false);
    }
  }

  function choose(language: Language) {
    void perform(async (current) => {
      await current.invoke("general_config.update", { language, idempotency_key: newIdempotencyKey() });
      if (!current.active()) return;
      readRequired.set(true);
      await read(current);
      if (current.active()) notice.set(text("Language saved", "语言已保存"));
    }, true);
  }

  function reload() {
    void perform(async (current) => {
      const result = await current.invoke("config.reload", { idempotency_key: newIdempotencyKey() }) as ConfigReload;
      if (!current.active()) return;
      readRequired.set(true);
      await read(current);
      if (!current.active()) return;
      if (result.ok) notice.set(text("Configuration reloaded", "配置已重载"));
      else error.set(`${text("Subsystems that failed to reload", "重载失败的子系统")} ${result.failed.map((row) => row.subsystem).join(", ")}`);
    }, true);
  }

  function connect(next: PanelSdk | null) {
    sdk?.dispose();
    sdk = next;
    batch(() => {
      config.set(null);
      pending.set(false);
      readRequired.set(false);
      error.set(null);
      notice.set(null);
      onLanguage(null);
    });
    if (next) void perform(read);
  }

  return { connect, config, pending, readRequired, error, notice, choose, reload, refresh: () => void perform(read) };
}

export type GatewayGeneralState = ReturnType<typeof createGatewayGeneral>;

export function GatewayGeneral(props: { model: GatewayGeneralState; chinese: () => boolean }) {
  const { config, pending, readRequired, error, notice, choose, reload, refresh } = props.model;
  const text = (en: string, zh: string) => props.chinese() ? zh : en;

  return (
    <View class="gap-3 rounded-(--radius) border border-border bg-card p-3">
      <If when={config()}>
        <Text class="text-muted-foreground">{text("Language", "语言")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Each of={options} key={(option) => option.en}>
            {(option) => {
              const chosen = () => languageOption(config()?.language ?? null) === option().value;
              const label = () => text(option().en, option().zh);
              return <Button accessibilityLabel={label()} disabled={pending() || readRequired() || chosen()}
                class={`rounded-(--radius) border px-3 py-1 ${chosen() ? "border-primary" : "border-border"}`}
                onPress={() => choose(option().value)}>
                <Text class={chosen() ? "text-foreground" : "text-muted-foreground"}>{chosen() ? `${label()} ✓` : label()}</Text>
              </Button>;
            }}
          </Each>
        </View>
      </If>
      <View class="flex-row flex-wrap gap-2">
        <If when={config()}><Button disabled={pending() || readRequired()} onPress={reload}
          class="rounded-(--radius) border border-border px-3 py-1"><Text>{text("Reload configuration", "重载配置")}</Text></Button></If>
        <Button disabled={pending()} onPress={refresh}
          class="rounded-(--radius) border border-border px-3 py-1"><Text>{text("Refresh general settings", "刷新通用设置")}</Text></Button>
      </View>
      <If when={notice()}>{(message) => <Text accessibilityLiveRegion="polite">{message()}</Text>}</If>
      <If when={error()}>{(message) => <Text class="text-destructive" accessibilityLiveRegion="polite">{message()}</Text>}</If>
    </View>
  );
}
