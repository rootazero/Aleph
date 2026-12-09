import { batch, signal, Text } from "nsh";
import { PanelAction, PanelRow, PanelSection, PanelStatus } from "../ui";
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
    <PanelSection gap="gap-3">
      <If when={config()}>
        <Text class="text-sm text-muted-foreground">{text("Language", "语言")}</Text>
        <PanelRow>
          <Each of={options} key={(option) => option.en}>
            {(option) => {
              const chosen = () => languageOption(config()?.language ?? null) === option().value;
              const label = () => text(option().en, option().zh);
              return <PanelAction accessibilityLabel={label()} label={chosen() ? `${label()} ✓` : label()} selected={chosen()}
                class={chosen() ? "border-primary" : ""} disabled={pending() || readRequired() || chosen()}
                onPress={() => choose(option().value)} />;
            }}
          </Each>
        </PanelRow>
      </If>
      <PanelRow>
        <If when={config()}>
          <PanelAction label={text("Reload configuration", "重载配置")} disabled={pending() || readRequired()} onPress={reload} />
        </If>
        <PanelAction label={text("Refresh general settings", "刷新通用设置")} disabled={pending()} onPress={refresh} />
      </PanelRow>
      <If when={notice()}>{(message) => <PanelStatus message={message()} />}</If>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
    </PanelSection>
  );
}
