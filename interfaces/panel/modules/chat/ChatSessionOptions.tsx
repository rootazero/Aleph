import type { Translator } from "../../i18n";
import { cleanup, effect, Scroll, signal, Text, untracked, View, type Signal } from "nsh";
import type { PanelSdk } from "../../shell/sdk";
import { WorkbenchIcon } from "../../shell/WorkbenchIcon";
import { PanelAction } from "../../ui";
import { ComposerChoice, ComposerPopover, ComposerTool, composerTrigger, type ComposerToolDisplay } from "./ComposerPopover";
import { modeLabel } from "./modeCommands";
import type { ModeCatalog } from "./sessionModes";

const TIER_LABELS: Record<string, (t: Translator) => string> = {
  plan: (t: Translator) => t("chat.panel.tier_labels_plan"), ask: (t: Translator) => t("chat.panel.tier_labels_ask"), auto: (t: Translator) => t("chat.panel.modelabels_auto"), full: (t: Translator) => t("chat.panel.tier_labels_full"),
};

function executionTierLabel(id: string, t: Translator) {
  return Object.hasOwn(TIER_LABELS, id) ? TIER_LABELS[id](t) : id;
}

export async function readExecutionTierCatalog(sdk: PanelSdk) {
  const catalog = await sdk.invoke("config.get_tool_permissions") as {
    exec_tier?: string; session_tiers?: { id: string }[];
  } | null;
  if (!Array.isArray(catalog?.session_tiers)) throw new Error("Missing execution tiers");
  return { choices: catalog.session_tiers, inherited: catalog.exec_tier ?? null };
}

const TITLES = { mode: (t: Translator) => t("chat.panel.titles_mode"), exec_tier: (t: Translator) => t("chat.panel.titles_exec_tier") } as const;
type SessionOption = keyof typeof TITLES;

const DESCRIPTIONS: Record<SessionOption, Record<string, (t: Translator) => string>> = {
  mode: {
    auto: (t: Translator) => t("chat.panel.descriptions_mode_auto"),
    chat: (t: Translator) => t("chat.panel.descriptions_mode_chat"),
    work: (t: Translator) => t("chat.panel.descriptions_mode_work"),
    code: (t: Translator) => t("chat.panel.descriptions_mode_code"),
    design: (t: Translator) => t("chat.panel.descriptions_mode_design"),
  },
  exec_tier: {
    plan: (t: Translator) => t("chat.panel.descriptions_exec_tier_plan"),
    ask: (t: Translator) => t("chat.panel.descriptions_exec_tier_ask"),
    auto: (t: Translator) => t("chat.panel.descriptions_exec_tier_auto"),
    full: (t: Translator) => t("chat.panel.descriptions_exec_tier_full"),
  },
};

const NOTES: Record<SessionOption, (t: Translator) => string> = {
  mode: (t: Translator) => t("chat.panel.notes_mode"),
  exec_tier: (t: Translator) => t("chat.panel.notes_exec_tier"),
};

export function ChatSessionOptions(props: {
  toolDisplay?: ComposerToolDisplay;
  sdk: PanelSdk;
  kind: SessionOption;
  value: string | null;
  select: (value: string | null) => Promise<boolean>;
  inheritedMode?: Signal<string | null>;
  loadModes?: () => Promise<ModeCatalog | null>;
  disabled: boolean;
  fixed?: boolean;
  t: Translator;
  open?: Signal<boolean>;
}) {
  const opened = props.open ?? signal(false);
  const options = signal<{ choices: { id: string }[]; inherited: string | null } | null>(null);
  const failed = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  const title = () => TITLES[props.kind](props.t);
  const describe = (value: string) => {
    const copy = DESCRIPTIONS[props.kind];
    return Object.hasOwn(copy, value) ? copy[value](props.t) : undefined;
  };
  const name = (value: string | null) => {
    if (!value) return props.t("chat.panel.default");
    if (props.kind === "mode") return modeLabel(value, props.t);
    return executionTierLabel(value, props.t);
  };

  const triggerName = () => name(props.value ?? (props.inheritedMode?.() === "auto" ? "auto" : null));
  const optionLabel = (prefix: string = title()) => `${prefix} · ${triggerName()}${props.fixed ? (props.t("chat.panel.chat_session_options_fixed")) : ""}`;
  const shortPermissions = () => props.kind === "exec_tier" && props.toolDisplay === "label";

  async function loadOptions(request: number) {
    options.set(null);
    failed.set(false);
    try {
      if (props.kind === "mode") {
        const catalog = await props.loadModes?.();
        if (request === generation && props.sdk.active()) {
          if (catalog) options.set({ choices: catalog.ids.map(id => ({ id })), inherited: catalog.defaultId });
          else failed.set(true);
        }
        return;
      }
      const catalog = await readExecutionTierCatalog(props.sdk);
      if (request === generation && props.sdk.active()) options.set(catalog);
    } catch {
      if (request === generation && props.sdk.active()) failed.set(true);
    }
  }

  effect(() => {
    const request = ++generation;
    // Loading can update the shared mode catalog. Track only whether the menu is open.
    if (opened()) untracked(() => { void loadOptions(request); });
  });

  async function pick(value: string | null) {
    if (!props.disabled && await props.select(value) && props.sdk.active()) opened.set(false);
  }

  const trigger = composerTrigger();
  return (
    <ComposerPopover selector returnFocus={trigger.current} open={opened()} change={(next) => { if (!next || (!props.disabled && !props.fixed)) opened.set(next); }}
      trigger={
        <ComposerTool buttonRef={trigger.ref} display={props.toolDisplay} icon={props.kind === "mode" ? "galaxy" : "check"}
          label={optionLabel()} value={shortPermissions() ? optionLabel(props.t("chat_controls.permissions")) : undefined}
          description={shortPermissions() ? "" : undefined} disabled={props.disabled || props.fixed}>
          <PanelAction ref={trigger.ref} class="self-start max-w-full flex-row gap-1" disabled={props.disabled || props.fixed}>
            <Text class="min-w-0 shrink text-xs text-foreground">{optionLabel()}</Text>
            <If when={!props.fixed}><WorkbenchIcon name={opened() ? "expand" : "collapse"} color="muted-foreground" /></If>
          </PanelAction>
        </ComposerTool>
      }>
        <View class="gap-1">
          <Text class="px-2 pt-1 text-xs font-semibold text-foreground">{title()}</Text>
          <Scroll class="max-h-72" scrollbar>
            <If when={options()}>
              <ComposerChoice disabled={props.disabled} onPress={() => void pick(null)} selected={props.value === null}
                title={`${props.t("chat.panel.chat_session_options_use_default")} · ${name(options()?.inherited ?? null)}`} />
              <Each of={options()?.choices ?? []} key={(choice) => choice.id}>
                {(choice) => <ComposerChoice accessibilityLabel={`${title()} ${name(choice().id)}`} disabled={props.disabled}
                  selected={choice().id === props.value} title={name(choice().id)} description={describe(choice().id)}
                  onPress={() => void pick(choice().id)} />}
              </Each>
            </If>
            <If when={failed()}>
              <ComposerChoice title={props.t("chat.panel.chat_session_options_could_not_load_options_retry")} onPress={() => void loadOptions(++generation)} />
            </If>
            <If when={!failed() && options() === null}>
              <Text class="px-2 py-1 text-xs text-muted-foreground">{props.t("chat.panel.chat_session_options_loading_options")}</Text>
            </If>
          </Scroll>
          <Text class="border-t border-border px-2 pt-2 text-xs text-muted-foreground">{NOTES[props.kind](props.t)}</Text>
          <PanelAction tone="quiet" class="self-end" onPress={() => opened.set(false)}>
            <Text class="text-xs text-foreground">{props.t("chat.panel.close")}</Text>
          </PanelAction>
        </View>
    </ComposerPopover>
  );
}
