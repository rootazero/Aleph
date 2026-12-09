import { cleanup, signal, Text, View } from "nsh";
import { type PanelSdk, RESOURCE_NOT_FOUND, RpcError } from "../shell/sdk";
import { PanelAction, PanelDialog, PanelInput, PanelRow, PanelStatus } from "../ui";

type Props = {
  chinese: () => boolean;
  sdk: PanelSdk;
  projectId: string;
  workspacePath: string | null;
  onSaved(path: string | null): void;
  onUnavailable(): void;
};

export function ProjectWorkspaceSettings(props: Props) {
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const sdk = props.sdk;
  const id = props.projectId;
  const draft = signal(props.workspacePath ?? "");
  const removing = signal(false);
  const busy = signal(false);
  const error = signal<string | null>(null);
  let active = true;
  cleanup(() => { active = false; });

  async function save(path: string | null) {
    if (busy() || path === "" || path === props.workspacePath) return;
    busy.set(true);
    error.set(null);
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
        error.set(copy("网关拒绝了当前连接的工作区变更。", "The Gateway refused the workspace change for this connection."));
      } else {
        error.set(copy("无法确认工作区变更。请检查文件夹绝对路径，并刷新后重试。", "The workspace change could not be confirmed. Check the absolute folder path and refresh before retrying."));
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
      <Text class="text-sm font-semibold text-foreground">{copy("项目工作区设置", "Project workspace settings")}</Text>
      <Text class="text-sm text-muted-foreground">{props.workspacePath ?? copy("未绑定工作区", "No workspace bound")}</Text>
      <If when={error()}>{(message) => <PanelStatus error message={message()} />}</If>
      <View class="gap-2">
        <PanelInput accessibilityLabel={copy("网关文件夹路径", "Gateway folder path")}
          placeholder={copy("网关上的文件夹绝对路径", "Absolute folder path on the Gateway")}
          value={draft()} readonly={busy() || removing()} onChange={({ value }) => draft.set(value)} />
        <PanelRow>
          <PanelAction tone="primary" disabled={busy() || removing() || !draft().trim() || draft().trim() === props.workspacePath}
            onPress={() => void save(draft().trim())} label={copy("保存工作区文件夹", "Save workspace folder")} />
          <If when={props.workspacePath}>
            <PanelAction tone="danger" disabled={busy() || removing()} onPress={() => removing.set(true)}
              label={copy("解除工作区文件夹绑定", "Unbind workspace folder")} />
          </If>
        </PanelRow>
      </View>
      <If when={removing()}>
        <PanelDialog title={copy("解除工作区文件夹绑定", "Unbind workspace folder")}
          cancel={{ label: copy("取消解绑", "Cancel unbind"), run: () => removing.set(false) }}
          confirm={{ label: copy("确认解绑", "Confirm unbind"), tone: "danger", disabled: busy(), run: () => save(null) }}>
          <Text class="text-sm text-muted-foreground">{copy("此项目之后的运行将使用智能体的默认工作区。", "Future runs in this project will use the Agent’s default workspace.")}</Text>
        </PanelDialog>
      </If>
    </View>
  );
}
