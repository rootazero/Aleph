import { cleanup, Scroll, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { PanelInput } from "../shell/panelLook";
import { RESOURCE_NOT_FOUND, RpcError, type PanelSdk } from "../shell/sdk";
import { newIdempotencyKey } from "./chatIdempotency";

type TeamDetail = {
  team: { id: string; name: string; description: string; status: string; leader_id: string };
  members: { agent_id: string; role: string }[];
};

export function TeamDetails(props: { sdk: PanelSdk; teamId: string; onUnavailable: () => void; onName: (name: string) => void }) {
  const details = signal<TeamDetail | null>(null);
  const loading = signal(false);
  const error = signal(false);
  const draft = signal<string | null>(null);
  const saving = signal(false);
  const renameError = signal(false);
  const confirmDisband = signal(false);
  const disbandError = signal(false);
  let attempt: { name: string; key: string } | null = null;
  let disposed = false;
  cleanup(() => { disposed = true; });
  const current = () => props.sdk.active() && !disposed;

  async function readDetails() {
    const reply = await props.sdk.invoke("teams.get", {
      team_id: props.teamId, include_tasks: false,
    }) as TeamDetail;
    if (reply?.team?.id !== props.teamId || typeof reply.team.name !== "string" || !Array.isArray(reply.members)) {
      throw new Error("Invalid team details response.");
    }
    return reply;
  }

  async function load() {
    if (loading() || saving() || draft() !== null) return;
    confirmDisband.set(false);
    disbandError.set(false);
    details.set(null);
    error.set(false);
    loading.set(true);
    try {
      const reply = await readDetails();
      if (current()) {
        details.set(reply);
        props.onName(reply.team.name);
      }
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else error.set(true);
    } finally {
      if (current()) loading.set(false);
    }
  }

  async function rename() {
    const name = draft()?.trim();
    if (!current() || !name || name === details()?.team.name || saving()) return;
    attempt ??= { name, key: newIdempotencyKey() };
    saving.set(true);
    renameError.set(false);
    try {
      const reply = await props.sdk.invoke("teams.rename", {
        team_id: props.teamId, name: attempt.name, idempotency_key: attempt.key,
      }) as { ok?: unknown };
      if (!current()) return;
      if (reply?.ok !== true) throw new Error("Invalid team rename response.");
      const updated = await readDetails();
      if (!current()) return;
      details.set(updated);
      props.onName(updated.team.name);
      draft.set(null);
      attempt = null;
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else renameError.set(true);
    } finally {
      if (current()) saving.set(false);
    }
  }

  async function disband() {
    if (!current() || !confirmDisband() || saving() || details()?.team.status !== "active") return;
    saving.set(true);
    confirmDisband.set(false);
    try {
      const reply = await props.sdk.invoke("teams.disband", { team_id: props.teamId,
        idempotency_key: newIdempotencyKey() }) as { success?: boolean };
      if (!current()) return;
      if (reply?.success !== true) throw new Error("Invalid team disband response.");
      const updated = await readDetails();
      if (!current()) return;
      if (updated.team.status !== "disbanded") throw new Error("Team disband was not confirmed.");
      details.set(updated);
      props.onName(updated.team.name);
    } catch (failure) {
      if (!current()) return;
      if (failure instanceof RpcError && failure.code === RESOURCE_NOT_FOUND) props.onUnavailable();
      else disbandError.set(true);
    } finally {
      if (current()) saving.set(false);
    }
  }

  void load();
  return <Scroll class="flex-1" style={{ minHeight: 0 }}>
    <View class="gap-3 p-2">
      <Button class="self-start" disabled={loading() || saving() || draft() !== null} onPress={() => void load()}><Text>Refresh team details</Text></Button>
      <If when={loading()}><Text class="text-muted-foreground">Loading team details…</Text></If>
      <If when={error()}><Text class="text-destructive">Unable to read team details.</Text></If>
      <If when={details()}>{(data) => <View class="gap-2">
        <Text class="font-semibold text-foreground">{data().team.name}</Text>
        <If when={draft() !== null} else={
          <Button class="self-start" disabled={saving() || confirmDisband()} onPress={() => draft.set(data().team.name)}><Text>Rename team</Text></Button>
        }>
          <PanelInput accessibilityLabel="Team name" value={draft() ?? ""} disabled={saving() || renameError()}
            onChange={({ value }) => draft.set(value)} />
          <View class="flex-row flex-wrap gap-2">
            <Button disabled={saving() || !draft()?.trim() || draft()?.trim() === data().team.name} onPress={() => void rename()}>
              <Text>{renameError() ? "Retry team rename" : "Save team name"}</Text>
            </Button>
            <Button disabled={saving()} onPress={() => { draft.set(null); attempt = null; renameError.set(false); }}>
              <Text>{renameError() ? "Close rename" : "Cancel rename"}</Text>
            </Button>
          </View>
          <If when={renameError()}><Text class="text-destructive">Team rename could not be confirmed.</Text></If>
        </If>
        <If when={data().team.description}><Text class="text-foreground">{data().team.description}</Text></If>
        <Text class="text-muted-foreground">Status · {data().team.status.replaceAll("_", " ")}</Text>
        <If when={data().team.status === "active" && draft() === null && !disbandError()}>
          <If when={confirmDisband()} else={
            <Button class="self-start" disabled={saving()} onPress={() => confirmDisband.set(true)}><Text>Disband team</Text></Button>
          }>
            <Text>Disband {data().team.name}?</Text>
            <View class="flex-row flex-wrap gap-2">
              <Button onPress={() => confirmDisband.set(false)}><Text>Keep team</Text></Button>
              <Button onPress={() => void disband()}><Text>Confirm disband</Text></Button>
            </View>
          </If>
        </If>
        <If when={disbandError()}><Text class="text-destructive">Team disband could not be confirmed. Refresh team details before retrying.</Text></If>
        <Text class="text-muted-foreground">Lead · {data().team.leader_id}</Text>
        <Text class="font-semibold text-foreground">Members</Text>
        <If when={data().members.length === 0}><Text class="text-muted-foreground">No team members.</Text></If>
        <Each of={data().members} key={(member) => member.agent_id}>{(row) =>
          <View class="flex-row flex-wrap justify-between gap-2 border-b border-border py-2">
            <Text class="text-foreground">{row().agent_id}</Text>
            <Text class="text-muted-foreground">{row().role}</Text>
          </View>}
        </Each>
      </View>}</If>
    </View>
  </Scroll>;
}
