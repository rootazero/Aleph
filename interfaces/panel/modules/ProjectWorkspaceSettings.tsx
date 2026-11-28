import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import { type PanelSdk, RESOURCE_NOT_FOUND, RpcError } from "../shell/sdk";

type Props = {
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
        error.set("The Gateway refused the workspace change for this connection.");
      } else {
        error.set("The workspace change could not be confirmed. Check the absolute folder path and refresh before retrying.");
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
      <Text class="font-semibold text-foreground">Project workspace settings</Text>
      <Text class="text-muted-foreground">{props.workspacePath ?? "No workspace bound"}</Text>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={removing()} else={
        <View class="gap-2">
          <Input accessibilityLabel="Gateway folder path" placeholder="Absolute folder path on the Gateway"
            value={draft()} readonly={busy()} onChange={({ value }) => draft.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={busy() || !draft().trim() || draft().trim() === props.workspacePath}
              onPress={() => void save(draft().trim())}><Text>Save workspace folder</Text></Button>
            <If when={props.workspacePath}>
              <Button disabled={busy()} onPress={() => removing.set(true)}><Text>Unbind workspace folder</Text></Button>
            </If>
          </View>
        </View>
      }>
        <Text class="text-muted-foreground">Future runs in this project will use the Agent’s default workspace.</Text>
        <View class="flex-row flex-wrap gap-2">
          <Button disabled={busy()} onPress={() => void save(null)}><Text>Confirm unbind</Text></Button>
          <Button disabled={busy()} onPress={() => removing.set(false)}><Text>Cancel unbind</Text></Button>
        </View>
      </If>
    </View>
  );
}
