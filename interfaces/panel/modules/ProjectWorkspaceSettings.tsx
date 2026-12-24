import { type Translator, messageSignal } from "../i18n";
import { cleanup, signal, Text, View } from "nsh";
import { type PanelSdk, RESOURCE_NOT_FOUND, RpcError } from "../shell/sdk";
import { PanelAction, PanelDialog, PanelInput, PanelRow, PanelStatus } from "../ui";

type Props = {
  t: Translator;
  sdk: PanelSdk;
  projectId: string;
  workspacePath: string | null;
  onSaved(path: string | null): void;
  onUnavailable(): void;
};

export function ProjectWorkspaceSettings(props: Props) {
  const sdk = props.sdk;
  const id = props.projectId;
  const draft = signal(props.workspacePath ?? "");
  const removing = signal(false);
  const busy = signal(false);
  const error = messageSignal(props.t);
  let active = true;
  cleanup(() => { active = false; });

  async function save(path: string | null) {
    if (busy() || path === "" || path === props.workspacePath) return;
    busy.set(true);
    error.set("");
    try {
      const result = await sdk.invoke("projects.bind_workspace", { id, path }) as {
        project: { id: string; workspace_path: string | null };
      };
      if (!active || !sdk.active()) return;
      const canonical = result.project.workspace_path;
      if (result.project.id !== id || (path === null ? canonical !== null : !canonical)) {
        throw new Error("Unexpected project workspace result");
      }
      props.onSaved(canonical);
    } catch (failure) {
      if (!active || !sdk.active()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) {
        props.onUnavailable();
      } else if (failure instanceof RpcError && failure.code === -32008) {
        error.set({ key: "projects.panel.the_gateway_refused_the_workspace_change_for_this_connection", args: undefined });
      } else {
        error.set({ key: "projects.panel.the_workspace_change_could_not_be_confirmed_check_the_absolute", args: undefined });
      }
    } finally {
      if (active && sdk.active()) {
        removing.set(false);
        busy.set(false);
      }
    }
  }

  return (
    <View class="gap-3">
      <Text class="text-sm font-semibold text-foreground">{props.t("projects.panel.project_workspace_settings")}</Text>
      <Text class="text-sm text-muted-foreground">{props.workspacePath ?? props.t("projects.panel.no_workspace_bound")}</Text>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <View class="gap-2">
        <PanelInput accessibilityLabel={props.t("projects.panel.gateway_folder_path")}
          placeholder={props.t("projects.panel.absolute_folder_path_on_the_gateway")}
          value={draft()} readonly={busy() || removing()} onChange={({ value }) => draft.set(value)} />
        <PanelRow>
          <PanelAction tone="primary" disabled={busy() || removing() || !draft().trim() || draft().trim() === props.workspacePath}
            onPress={() => void save(draft().trim())} label={props.t("projects.panel.save_workspace_folder")} />
          <If when={props.workspacePath}>
            <PanelAction tone="danger" disabled={busy() || removing()} onPress={() => removing.set(true)}
              label={props.t("projects.panel.unbind_workspace_folder")} />
          </If>
        </PanelRow>
      </View>
      <If when={removing()}>
        <PanelDialog title={props.t("projects.panel.unbind_workspace_folder")}
          cancel={{ label: props.t("projects.panel.cancel_unbind"), run: () => removing.set(false) }}
          confirm={{ label: props.t("projects.panel.confirm_unbind"), tone: "danger", disabled: busy(), run: () => save(null) }}>
          <Text class="text-sm text-muted-foreground">{props.t("projects.panel.future_runs_in_this_project_will_use_the_agents_default")}</Text>
        </PanelDialog>
      </If>
    </View>
  );
}
