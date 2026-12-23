import { type Translator } from "../i18n";
import { cleanup, keymap, signal, Text, View, type KeyEvent, type ViewRef } from "nsh";
import { APPLE, recordedChord, type BindingProblem, type ResolvedKey } from "./commands";
import type { Binding } from "./prefs";
import { PanelAction, PanelInput, panelInputClass, PanelKey, PanelRow, PanelSection, PanelStatus } from "../ui";

export type ShortcutRow = {
  id: string;
  label: string;
  resolved: ResolvedKey;
  failure: string | null;
};

export function ShortcutEditor(props: {
  row: () => ShortcutRow;
  t: Translator;
  activeRecorder: () => string | null;
  onRecord: (id: string | null) => void;
  labelOf: (id: string) => string;
  onBinding: (id: string, binding: Binding | null) => BindingProblem | null;
}) {
  const draft = signal("");
  const captured = signal("");
  const feedback = signal<BindingProblem | null>(null);
  let recordButton: ViewRef | undefined;
  let captureTarget: ViewRef | undefined;
  let saveButton: ViewRef | undefined;
  let cancelButton: ViewRef | undefined;
  const { t } = props;
  const title = () => props.row().label;
  const recording = () => props.activeRecorder() === props.row().id;
  const current = () => {
    const key = props.row().resolved.key;
    return key ? keymap.label(key) : t("shell.panel.none");
  };
  const message = () => {
    const failure = props.row().failure;
    const problem = feedback() ?? props.row().resolved.problem ?? (failure ? { reserved: failure } : null);
    if (problem === "invalid") return t("shell.panel.invalid_shortcut");
    if (problem && "conflict" in problem) {
      const owner = props.labelOf(problem.conflict);
      return t("shell.panel.conflicts_with_owner", { owner: String(owner) });
    }
    if (problem) return t("shell.panel.reserved_by_the_system_reserved", { reserved: String(problem.reserved) });
    return null;
  };
  cleanup(() => { if (recording()) props.onRecord(null); });
  const endRecording = () => {
    props.onRecord(null);
    recordButton?.focus();
  };
  let captureFocused = false;
  const cancel = () => {
    feedback.set(null);
    endRecording();
  };
  const submit = (value: string) => {
    const key = value.trim().toLowerCase();
    if (!key) return;
    const problem = props.onBinding(props.row().id, { key });
    feedback.set(problem);
    if (problem) return;
    draft.set("");
    if (recording()) endRecording();
  };
  const onKeyDown = (event: KeyEvent) => {
    if (!recording() || event.repeat || event.modifiers.altGraph || /^(Process|Dead|Unidentified)$/i.test(event.key)) return;
    const { control, platform, alt, shift } = event.modifiers;
    if (!control && !platform && !alt && !shift) {
      if (event.key === "Escape") { cancel(); return; }
      if (event.key === "Tab") { (captured() ? saveButton : cancelButton)?.focus(); return; }
    }
    const key = recordedChord(event, APPLE);
    if (key) { captured.set(key); feedback.set(null); }
  };
  const setBinding = (binding: Binding | null) => {
    if (recording()) endRecording();
    feedback.set(props.onBinding(props.row().id, binding));
  };
  return (
    <PanelSection gap="gap-1.5">
      <PanelRow>
        <Text class="min-w-32 flex-1 truncate text-sm text-foreground">{title()}</Text>
        <PanelKey>{current()}</PanelKey>
        <PanelAction tone="quiet" ref={(node: ViewRef) => { recordButton = node; }}
          accessibilityLabel={t("shell.panel.record_shortcut_for_title", { title: String(title()) })}
          label={t("shell.panel.record_shortcut")}
          onPress={() => {
            captureFocused = false;
            captured.set("");
            feedback.set(null);
            props.onRecord(props.row().id);
          }} />
        <PanelInput value={draft()} onChange={({ value }) => { draft.set(value); feedback.set(null); }}
          onSubmit={() => submit(draft())} placeholder={t("shell.panel.new_shortcut")}
          accessibilityLabel={t("shell.panel.shortcut_for_title", { title: String(title()) })} class="w-32 font-mono" />
        <PanelAction tone="quiet" accessibilityLabel={t("shell.panel.clear_shortcut_for_title", { title: String(title()) })}
          onPress={() => setBinding("cleared")} label={t("shell.panel.clear")} />
        <If when={props.row().resolved.source !== "default"}>
          <PanelAction tone="quiet" accessibilityLabel={t("shell.panel.reset_shortcut_for_title", { title: String(title()) })}
            onPress={() => setBinding(null)} label={t("shell.panel.reset")} />
        </If>
      </PanelRow>
      <If when={recording()}>
        <PanelRow>
          <View focusable captureKeys="all" onKeyDown={onKeyDown}
            ref={(node) => { captureTarget = node; }}
            onLayout={({ bounds }) => {
              if (captureFocused || !recording() || !captureTarget || !bounds.size.width || !bounds.size.height) return;
              captureFocused = true;
              captureTarget.focus();
            }}
            accessibilityLabel={t("shell.panel.shortcut_recording_for_title", { title: String(title()) })}
            class={`${panelInputClass()} min-w-40 flex-1 justify-center focus:border-primary`}>
            <Text class={captured() ? "font-mono text-sm text-foreground" : "text-sm text-muted-foreground"}>
              {captured() ? keymap.label(captured()) : t("shell.panel.press_the_keys_to_record")}
            </Text>
          </View>
          <PanelAction tone="primary" ref={(node: ViewRef) => { saveButton = node; }} disabled={!captured()}
            onPress={() => submit(captured())} accessibilityLabel={t("shell.panel.save_shortcut_for_title", { title: String(title()) })}
            label={t("shell.panel.save_shortcut")} />
          <PanelAction tone="neutral" ref={(node: ViewRef) => { cancelButton = node; }} onPress={cancel}
            accessibilityLabel={t("shell.panel.cancel_shortcut_recording_for_title", { title: String(title()) })}
            label={t("common.cancel")} />
        </PanelRow>
      </If>
      <If when={message()}>
        {(text) => <PanelStatus error message={text()} />}
      </If>
    </PanelSection>
  );
}
