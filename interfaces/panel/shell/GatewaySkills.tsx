import { cleanup, signal, Text, View } from "nsh";
import { Button } from "nsh/base";
import { RpcError, type PanelSdk } from "./sdk";
import { newIdempotencyKey } from "../modules/chatIdempotency";

const scopes = ["system", "tool", "standalone", "disabled"] as const;
type Scope = typeof scopes[number];
type Skill = {
  id: string;
  name: string;
  description: string;
  source_label: string;
  scope: Scope;
  disabled: boolean;
  eligible: boolean;
};
import { CapabilityActivation, type CapabilitySettingsModel } from "./CapabilityActivation";

type SkillChange = { enabled: boolean } | { scope: Scope };

export function GatewaySkills(props: { sdk: PanelSdk; capabilitySettings?: CapabilitySettingsModel | null }) {
  const { sdk } = props;
  const opened = signal(false);
  const skills = signal<Skill[]>([]);
  const selectedId = signal<string | null>(null);
  const selected = () => skills().find((skill) => skill.id === selectedId());
  const busy = signal(false);
  const status = signal<string | null>(null);
  const confirmation = signal<string | null>(null);
  let disposed = false;
  let statusQueued = false;
  const active = () => !disposed && sdk.active();
  const off = sdk.on("tools.changed", ({ topic, data }) => {
    if (opened() && topic === "tools.changed" && (data as { scope?: string } | null)?.scope === "skills") {
      if (busy()) statusQueued = true;
      else void load(false);
    }
  });
  cleanup(() => { disposed = true; off(); });

  async function load(refresh = true, change?: { id: string; params: SkillChange }) {
    if (busy() || !active()) return;
    opened.set(true);
    busy.set(true);
    status.set(null);
    if (refresh) confirmation.set(null);
    try {
      if (change) {
        const receipt = await sdk.invokeOnConnection("skills.update", {
          skill_id: change.id, ...change.params, idempotency_key: newIdempotencyKey(),
        }) as { skill?: Skill };
        if (!active()) return;
        if (receipt?.skill?.id !== change.id) throw new Error("Unconfirmed skill update");
      }
      const result = (refresh
        ? await sdk.invoke("skills.refresh", { idempotency_key: newIdempotencyKey() })
        : await sdk.invoke("skills.status")) as { skills: Skill[]; catalog?: string };
      if (!active()) return;
      if (!Array.isArray(result?.skills)) throw new Error("Invalid skill status");
      if (result.catalog === "disabled" || result.catalog === "unavailable" || result.catalog === "dormant") {
        skills.set([]);
        selectedId.set(null);
        status.set(result.catalog === "disabled" ? "The Skills provider is disabled."
          : result.catalog === "unavailable" ? "The Skills provider is unavailable. Check the selected provider revision and try refreshing."
          : "The Skills provider is dormant. Refresh to start it.");
        return;
      }
      skills.set(result.skills);
      if (change) {
        const saved = result.skills.find((skill) => skill.id === change.id);
        const confirmed = saved && ("enabled" in change.params
          ? saved.disabled === !change.params.enabled
          : saved.scope === change.params.scope);
        confirmation.set(confirmed ? "Skill settings confirmed." : "The Gateway reports a different skill state.");
      }
    } catch (error) {
      if (!active()) return;
      skills.set([]);
      selectedId.set(null);
      status.set(error instanceof RpcError && error.code === -32000
        ? "Skills require administrator permission."
        : change ? "The Gateway did not confirm the skill change." : "Skill status is unavailable.");
    } finally {
      if (active()) {
        busy.set(false);
        if (statusQueued) {
          statusQueued = false;
          void load(false);
        }
      }
    }
  }

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Skills</Text>
      <If when={!opened()} else={
        <View class="gap-2">
          <Button disabled={busy()} onPress={() => void load()}><Text>Refresh skill status</Text></Button>
          <If when={busy()}><Text>Loading skill status…</Text></If>
          <If when={status() || confirmation()}><Text>{status() || confirmation()}</Text></If>
          <If when={selected()} else={
            <View class="gap-2">
              <If when={!busy() && !status() && skills().length === 0}><Text>No skills are installed.</Text></If>
              <Each of={skills()} key={(skill) => skill.id}>
                {(skill) => (
                  <Button accessibilityLabel={`Open skill ${skill().id}`} disabled={busy()}
                    onPress={() => { selectedId.set(skill().id); confirmation.set(null); }}>
                    <Text>{skill().name}</Text>
                  </Button>
                )}
              </Each>
            </View>
          }>
            <Button disabled={busy()} onPress={() => { selectedId.set(null); confirmation.set(null); }}><Text>Back to skills</Text></Button>
            <Text class="text-lg text-foreground">{selected()?.name}</Text>
            <Text class="text-sm text-muted-foreground">{selected()?.source_label}</Text>
            <If when={selected()?.description}><Text>{selected()?.description}</Text></If>
            <Text>{selected()?.disabled ? "Disabled" : selected()?.eligible ? "Eligible" : "Ineligible"}</Text>
            <Text>{`Scope: ${selected()?.scope ?? ""}`}</Text>
            <If when={props.capabilitySettings}>
              {() => props.capabilitySettings && <CapabilityActivation model={props.capabilitySettings} kinds={["skill"]} filter={(item) => item.id === `skill:${selected()?.id}`} />}
            </If>
            <If when={!props.capabilitySettings || props.capabilitySettings.unsupported()}>
              <Button disabled={busy()} onPress={() => {
                const skill = selected();
                if (skill) void load(true, { id: skill.id, params: { enabled: skill.disabled } });
              }}><Text>{selected()?.disabled ? "Enable skill" : "Disable skill"}</Text></Button>
            </If>
            <View class="flex-row flex-wrap gap-2">
              <Each of={scopes}>
                {(scope) => (
                  <Button accessibilityLabel={`Set skill scope ${scope()}`} disabled={busy() || selected()?.scope === scope()}
                    onPress={() => { const skill = selected(); if (skill) void load(true, { id: skill.id, params: { scope: scope() } }); }}>
                    <Text>{scope()}</Text>
                  </Button>
                )}
              </Each>
            </View>
          </If>
        </View>
      }>
        <Button onPress={() => void load()}><Text>Open skill settings</Text></Button>
      </If>
    </View>
  );
}
