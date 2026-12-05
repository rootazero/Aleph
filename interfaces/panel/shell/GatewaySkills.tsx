import { cleanup, signal, Text, View } from "nsh";
import { Button, Input } from "nsh/base";
import type { PanelSdk } from "./sdk";
import { createSkillSettings, type SkillScope, type SkillStatus } from "./skillSettings";
import { CapabilityActivation } from "./CapabilityActivation";

const scopes: readonly SkillScope[] = ["system", "tool", "standalone", "disabled"];

export function GatewaySkills(props: { sdk: PanelSdk; chinese: () => boolean }) {
  const { sdk } = props;
  const model = createSkillSettings(sdk);
  cleanup(() => model.dispose());
  const selectedId = signal<string | null>(null);
  const selected = () => model.skills().find((skill) => skill.id === selectedId());
  const confirmation = signal<string | null>(null);
  const source = signal("");
  const removePending = signal(false);

  async function perform(action: () => Promise<void>, message: string) {
    confirmation.set(null);
    await action();
    if (!model.issue()) confirmation.set(message);
  }
  const update = (skill: SkillStatus, enabled: boolean) =>
    perform(() => model.setEnabled(skill, enabled), "Skill settings confirmed.");

  return (
    <View class="gap-2">
      <Text class="text-lg text-foreground">Skills</Text>
      <View class="gap-2">
        <Button disabled={model.busy()} onPress={() => void model.refresh()}><Text>Refresh skill status</Text></Button>
        <If when={model.busy()}><Text>Loading skill status…</Text></If>
        <If when={model.issue() || confirmation()}><Text>{model.issue() || confirmation()}</Text></If>
        <View class="flex-row flex-wrap gap-2">
          <Input accessibilityLabel="Skill source URL or path" placeholder="Git URL, ZIP URL, or local path" value={source()} disabled={model.busy()} autoCorrect={false} onChange={({ value }) => source.set(value)} />
          <Button disabled={model.busy() || !source().trim()} onPress={() => void (async () => {
            const value = source().trim();
            await perform(() => model.install(value), "Skills installed and refreshed.");
            if (!model.issue()) source.set("");
          })()}><Text>Install skills</Text></Button>
        </View>
        <If when={selected()} else={
          <View class="gap-2">
            <If when={!model.busy() && !model.issue() && model.catalog() === "ready" && model.skills().length === 0}><Text>No skills are installed.</Text></If>
            <If when={model.catalog() === "dormant"}><Text>The Skills provider is dormant. Refresh to start it.</Text></If>
            <If when={model.catalog() === "disabled"}><Text>The Skills provider is disabled.</Text></If>
            <If when={model.catalog() === "unavailable"}><Text>The Skills provider is unavailable. Check the selected provider revision and try refreshing.</Text></If>
            <Each of={model.skills()} key={(skill) => skill.id}>
              {(skill) => (
                <Button accessibilityLabel={`Open skill ${skill().id}`} disabled={model.busy()}
                  onPress={() => { selectedId.set(skill().id); confirmation.set(null); }}>
                  <Text>{skill().name}</Text>
                </Button>
              )}
            </Each>
          </View>
        }>
          <Button disabled={model.busy()} onPress={() => { selectedId.set(null); confirmation.set(null); }}><Text>Back to skills</Text></Button>
          <Text class="text-lg text-foreground">{selected()?.name}</Text>
          <Text class="text-sm text-muted-foreground">{selected()?.source_label}</Text>
          <If when={selected()?.description}><Text>{selected()?.description}</Text></If>
          <Text>{selected()?.disabled ? "Disabled" : selected()?.eligible ? "Eligible" : "Ineligible"}</Text>
          <Text>{`Scope: ${selected()?.scope ?? ""}`}</Text>
          <Each of={selected()?.install_options ?? []} key={(option) => option.id}>{(option) =>
            <Button disabled={model.busy()} onPress={() => {
              const skill = selected();
              if (skill) void perform(() => model.installDependency(skill.id, option().id), "Skill dependency installed and status refreshed.");
            }}><Text>Install dependency: {option().label}</Text></Button>
          }</Each>
          <If when={model.activation.items().some((item) => item.id === `skill:${selected()?.id}`)}>
            <CapabilityActivation model={model.activation} kinds={["skill"]} filter={(item) => item.id === `skill:${selected()?.id}`}
              onSet={async (_item, enabled) => { const skill = selected(); if (skill) await model.setEnabled(skill, enabled); }} />
          </If>
          <If when={model.activation.loadError() && !model.activation.unsupported()}><Text>{model.activation.loadError()}</Text></If>
          <If when={model.activation.unsupported()}>
            <Button disabled={model.busy()} onPress={() => {
              const skill = selected();
              if (skill) void update(skill, skill.disabled);
            }}><Text>{selected()?.disabled ? "Enable skill" : "Disable skill"}</Text></Button>
          </If>
          <If when={!model.activation.unsupported() && !model.activation.loading() && !model.activation.items().some((item) => item.id === `skill:${selected()?.id}` && item.editable)}>
            <Text>This skill has no editable activation setting.</Text>
          </If>
          <If when={removePending()}>
            <Text>Remove {selected()?.name}?</Text>
            <Button disabled={model.busy()} onPress={() => {
              const skill = selected();
              if (skill) void (async () => {
                await perform(() => model.remove(skill.id), "Skill removed and refreshed.");
                if (!model.issue()) { selectedId.set(null); removePending.set(false); }
              })();
            }}><Text>Confirm skill removal</Text></Button>
            <Button disabled={model.busy()} onPress={() => removePending.set(false)}><Text>Cancel skill removal</Text></Button>
          </If>
          <Button disabled={model.busy()} onPress={() => removePending.set(true)}><Text>Remove skill</Text></Button>
          <View class="flex-row flex-wrap gap-2">
            <Each of={scopes}>
              {(scope) => (
                <Button accessibilityLabel={`Set skill scope ${scope()}`} disabled={model.busy() || selected()?.scope === scope()}
                  onPress={() => {
                    const skill = selected();
                    if (skill) void perform(() => model.setScope(skill.id, scope()), "Skill settings confirmed.");
                  }}>
                  <Text>{scope()}</Text>
                </Button>
              )}
            </Each>
          </View>
        </If>
      </View>
    </View>
  );
}
