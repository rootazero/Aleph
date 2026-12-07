import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { type PanelSdk, RESOURCE_NOT_FOUND, RpcError } from "../shell/sdk";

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
      <Text class="font-semibold text-foreground">{copy("项目工作区设置", "Project workspace settings")}</Text>
      <Text class="text-muted-foreground">{props.workspacePath ?? copy("未绑定工作区", "No workspace bound")}</Text>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={removing()} else={
        <View class="gap-2">
          <Input accessibilityLabel={copy("网关文件夹路径", "Gateway folder path")}
            placeholder={copy("网关上的文件夹绝对路径", "Absolute folder path on the Gateway")}
            value={draft()} readonly={busy()} onChange={({ value }) => draft.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={busy() || !draft().trim() || draft().trim() === props.workspacePath}
              onPress={() => void save(draft().trim())}><Text>{copy("保存工作区文件夹", "Save workspace folder")}</Text></Button>
            <If when={props.workspacePath}>
              <Button disabled={busy()} onPress={() => removing.set(true)}><Text>{copy("解除工作区文件夹绑定", "Unbind workspace folder")}</Text></Button>
            </If>
          </View>
        </View>
      }>
        <Text class="text-muted-foreground">{copy("此项目之后的运行将使用智能体的默认工作区。", "Future runs in this project will use the Agent’s default workspace.")}</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={busy()} onPress={() => void save(null)}><Text>{copy("确认解绑", "Confirm unbind")}</Text></Button>
          <Button disabled={busy()} onPress={() => removing.set(false)}><Text>{copy("取消解绑", "Cancel unbind")}</Text></Button>
        </View>
      </If>
    </View>
  );
}
