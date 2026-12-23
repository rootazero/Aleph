import { type Translator, type MessageRef, messageSignal } from "../i18n";
import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { type PanelSdk, RpcError } from "../shell/sdk";

type Principal = { user_id: string; display_name: string; status: string };
type Roster = { id: string; member_ids: string[] };
type Change = { action: "add" | "remove"; user: Principal };

type Props = {
  t: Translator;
  sdk: PanelSdk;
  projectId: string;
  ownerId: string | null;
  manageable: boolean;
  onUnavailable(): void;
};

export function ProjectMembers(props: Props) {
  const sdk = props.sdk;
  const id = props.projectId;
  const members = signal<string[] | null>(null);
  const users = signal<Principal[]>([]);
  const manageable = signal(props.manageable);
  const change = signal<Change | null>(null);
  const busy = signal(false);
  const error = messageSignal(props.t);
  const directoryUnavailable = signal(false);
  let generation = 0;
  cleanup(() => { generation += 1; });

  function applyRoster(result: Roster) {
    if (result.id !== id) throw new Error("Unexpected project roster");
    members.set(result.member_ids);
  }

  function failed(failure: unknown, message: MessageRef) {
    if (failure instanceof RpcError && failure.code === -32009) {
      members.set(null);
      props.onUnavailable();
    } else if (failure instanceof RpcError && failure.code === -32008) {
      manageable.set(false);
      error.set({ key: "projects.panel.project_management_access_is_required", args: undefined });
    } else {
      error.set(message);
    }
  }

  async function refresh() {
    const request = ++generation;
    const current = () => request === generation && sdk.active();
    busy.set(true);
    error.set("");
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
      failed(failure, { key: "projects.panel.the_project_roster_could_not_be_loaded", args: undefined });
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
    error.set("");
    try {
      const result = await sdk.invoke(`projects.member.${pending.action}`, { id, user_id: userId }) as Roster;
      if (!current()) return;
      applyRoster(result);
      if (result.member_ids.includes(userId) !== (pending.action === "add")) {
        error.set({ key: "projects.panel.the_gateway_did_not_confirm_the_roster_change", args: undefined });
      }
    } catch (failure) {
      if (!current()) return;
      members.set(null);
      failed(failure, { key: "projects.panel.the_roster_change_could_not_be_confirmed_refresh_before_retrying", args: undefined });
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
        <Text>{props.t("projects.panel.refresh_members")}</Text>
      </Button>
      <If when={error()}>{(message) => <Text class="text-destructive">{message()}</Text>}</If>
      <If when={directoryUnavailable()}><Text class="text-muted-foreground">{props.t("projects.panel.user_names_could_not_be_loaded")}</Text></If>
      <If when={busy() && members() === null}><Text class="text-muted-foreground">{props.t("projects.panel.loading_members")}</Text></If>
      <Scroll class="flex-1" style={{ minHeight: 0 }}>
        <View class="gap-3">
          <If when={members()}>{(roster) => <View class="gap-2">
            <Text class="font-semibold text-foreground">{props.t("projects.panel.project_members")}</Text>
            <Each of={roster()} key={(member) => member}>
              {(member) => <View class="flex-row flex-wrap items-center gap-2">
                <Text class="text-foreground">{principal(member()).display_name}</Text>
                <If when={member() === props.ownerId}><Text class="text-muted-foreground">{props.t("projects.panel.owner")}</Text></If>
                <If when={canEdit() && member() !== props.ownerId}>
                  <Button onPress={() => change.set({ action: "remove", user: principal(member()) })}>
                    <Text>{props.t("projects.panel.remove_display_name", { display_name: String(principal(member()).display_name) })}</Text>
                  </Button>
                </If>
              </View>}
            </Each>
            <If when={canEdit() && !directoryUnavailable()}>
              <Text class="font-semibold text-foreground">{props.t("projects.panel.add_a_member")}</Text>
              <If when={candidates().length === 0}><Text class="text-muted-foreground">{props.t("projects.panel.no_active_users_to_add")}</Text></If>
              <Each of={candidates()} key={(user) => user.user_id}>
                {(user) => <Button class="self-start" onPress={() => change.set({ action: "add", user: user() })}>
                  <Text>{props.t("projects.panel.add_display_name", { display_name: String(user().display_name) })}</Text>
                </Button>}
              </Each>
            </If>
          </View>}</If>
          <If when={change()}>{(pending) => <View class="gap-2">
            <Text class="text-foreground">{pending().action === "add"
              ? props.t("projects.panel.confirm_add_display_name", { display_name: String(pending().user.display_name) })
              : props.t("projects.panel.confirm_remove_display_name", { display_name: String(pending().user.display_name) })}</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button disabled={busy()} onPress={() => void save()}><Text>{props.t("projects.panel.confirm_membership_change")}</Text></Button>
              <Button disabled={busy()} onPress={() => change.set(null)}><Text>{props.t("projects.panel.cancel_membership_change")}</Text></Button>
            </View>
          </View>}</If>
        </View>
      </Scroll>
    </View>
  );
}
