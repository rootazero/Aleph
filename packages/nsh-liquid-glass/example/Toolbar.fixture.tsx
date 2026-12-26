import { mount, signal, Text, View } from "nsh";
import { Button, Toolbar } from "nsh/base";
import { GlassButton } from "../index";

function Fixture() {
  const disabled = signal(false);
  const pressed = signal(false);
  return <View>
    <Button testID="switch" onPress={() => disabled.set(!disabled())}><Text>Switch</Text></Button>
    <Toolbar disabled={disabled()} accessibilityLabel="Actions">
      <GlassButton enabled testID="item" disabledStyle={{ opacity: 0.5 }} onPress={() => pressed.set(true)}>
        <Text>{pressed() ? "Pressed" : "Press"}</Text>
      </GlassButton>
    </Toolbar>
  </View>;
}

mount(Fixture);
