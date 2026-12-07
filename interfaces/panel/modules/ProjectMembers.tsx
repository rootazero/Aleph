import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Principal = { user_id: string; display_name: string; status: string };
type Roster = { id: string; member_ids: string[] };
type Change = { action: "add" | "remove"; user: Principal };

type Props = {
  chinese: () => boolean;
  sdk: PanelSdk;
  projectId: string;
  ownerId: string | null;
  manageable: boolean;
  onUnavailable(): void;
};

export function ProjectMembers(props: Props) {
  const copy = (zh: string, en: string) => props.chinese() ? zh : en;
  const sdk = props.sdk;
  const id = props.projectId;
  const members = signal<string[] | null>(null);
  const users = signal<Principal[]>([]);
  const manageable = signal(props.manageable);
  const change = signal<Change | null>(null);
  const busy = signal(false);
  const error = signal<string | null>(null);
  const directoryUnavailable = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  function applyRoster(result: Roster) {
    if (result.id !== id) throw new Error("Unexpected project roster");
    members.set(result.member_ids);
  }

  function failed(failure: unknown, message: string) {
    if (failure instanceof RpcError && failure.code === -32009) {
      members.set(null);
      props.onUnavailable();
    } else if (failure instanceof RpcError && failure.code === -32008) {
      manageable.set(false);
      error.set(copy("需要项目管理权限。", "Project management access is required."));
    } else {
      error.set(message);
    }
  }

  async function refresh() {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    busy.set(true);
    error.set(null);
    members.set(null);
    users.set([]);
    directoryUnavailable.set(false);
    const [roster, directory] = await Promise.allSettled([
      sdk.invoke("projects.member.list", { id }),
      sdk.invoke("users.list"),
    ]);
    if (!current()) return;
    try {
      if (roster.status === "rejected") throw roster.reason;
      applyRoster(roster.value as Roster);
      if (directory.status === "fulfilled") {
        users.set((directory.value as { users: Principal[] }).users);
      } else {
        directoryUnavailable.set(true);
      }
    } catch (failure) {
      failed(failure, copy("无法加载项目成员名单。", "The project roster could not be loaded."));
    } finally {
      if (current()) busy.set(false);
    }
  }

  async function save() {
    const pending = change();
    if (!pending || busy() || !manageable() || members() === null) return;
    const request = generation;
    const current = () => request === generation && sdk.active();
    const userId = pending.user.user_id;
    busy.set(true);
    error.set(null);
    try {
      const result = await sdk.invoke(`projects.member.${pending.action}`, { id, user_id: userId }) as Roster;
      if (!current()) return;
      applyRoster(result);
      if (result.member_ids.includes(userId) !== (pending.action === "add")) {
        error.set(copy("网关未确认成员名单变更。", "The Gateway did not confirm the roster change."));
      }
    } catch (failure) {
      if (!current()) return;
      members.set(null);
      failed(failure, copy("无法确认成员名单变更。请刷新后重试。", "The roster change could not be confirmed. Refresh before retrying."));
    } finally {
      if (current()) {
        change.set(null);
        busy.set(false);
      }
    }
  }

  const principal = (id: string) => users().find((user) => user.user_id === id) ?? {
    user_id: id, display_name: id, status: "unknown",
  };
  const candidates = () => users().filter((user) => user.status === "active" && !members()?.includes(user.user_id));
  const canEdit = () => manageable() && !busy() && change() === null;
  void refresh();

  return (
    <View class="flex-1 gap-2">
      <Button class="self-start" disabled={busy() || change() !== null} onPress={() => void refresh()}>
        <Text>{copy("刷新成员", "Refresh members")}</Text>
      </Button>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={directoryUnavailable()}><Text class="text-muted-foreground">{copy("无法加载用户名。", "User names could not be loaded.")}</Text></If>
      <If when={busy() && members() === null}><Text class="text-muted-foreground">{copy("正在加载成员…", "Loading members…")}</Text></If>
      <Scroll class="flex-1" style={{ minHeight: 0 }}>
        <View class="gap-3">
          <If when={members()}>{(roster) => <View class="gap-2">
            <Text class="font-semibold text-foreground">{copy("项目成员", "Project members")}</Text>
            <Each of={roster()} key={(member) => member}>
              {(member) => <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-foreground">{principal(member()).display_name}</Text>
                <If when={member() === props.ownerId}><Text class="text-muted-foreground">{copy("所有者", "Owner")}</Text></If>
                <If when={canEdit() && member() !== props.ownerId}>
                  <Button onPress={() => change.set({ action: "remove", user: principal(member()) })}>
                    <Text>{copy(`移除 ${principal(member()).display_name}`, `Remove ${principal(member()).display_name}`)}</Text>
                  </Button>
                </If>
              </View>}
            </Each>
            <If when={canEdit() && !directoryUnavailable()}>
              <Text class="font-semibold text-foreground">{copy("添加成员", "Add a member")}</Text>
              <If when={candidates().length === 0}><Text class="text-muted-foreground">{copy("没有可添加的活跃用户。", "No active users to add.")}</Text></If>
              <Each of={candidates()} key={(user) => user.user_id}>
                {(user) => <Button class="self-start" onPress={() => change.set({ action: "add", user: user() })}>
                  <Text>{copy(`添加 ${user().display_name}`, `Add ${user().display_name}`)}</Text>
                </Button>}
              </Each>
            </If>
          </View>}</If>
          <If when={change()}>{(pending) => <View class="gap-2">
            <Text class="text-foreground">{pending().action === "add"
              ? copy(`添加 ${pending().user.display_name}？`, `Add ${pending().user.display_name}?`)
              : copy(`移除 ${pending().user.display_name}？`, `Remove ${pending().user.display_name}?`)}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={busy()} onPress={() => void save()}><Text>{copy("确认成员变更", "Confirm membership change")}</Text></Button>
              <Button disabled={busy()} onPress={() => change.set(null)}><Text>{copy("取消成员变更", "Cancel membership change")}</Text></Button>
            </View>
          </View>}</If>
        </View>
      </Scroll>
    </View>
  );
}
