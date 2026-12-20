import { Canvas, mount, signal, Text, View, WebView } from 'nsh';
import { Button, Input } from "nsh/base";
import { cellInput, connected, html, origin, variant } from './config';

function trace(kind: string, value = '') {
  if (connected) console.log('WB_EVENT ' + JSON.stringify({ kind, value }));
}

function Cell(props: { label: string; initial: string }) {
  const value = signal(props.initial);
  const input = editor(props.initial);
  return <Input style={{ width: 160, height: 40 }} accessibilityLabel={props.label}
    value={value()} onFocus={() => input('focus', value())} onBlur={() => input('blur', value())}
    onCompositionChange={event => input(event.composing ? 'compositionstart' : 'compositionend', value())}
    onChange={event => { value.set(event.value); if (props.label === 'Symbol') input('input', event.value); }} />;
}

function editor(initial: string) {
  const cell = cellInput(initial, value => trace('commit', value));
  return (kind: string, value: string) => {
    trace(kind, value);
    if (kind === 'focus') cell.focus(value);
    if (kind === 'blur') cell.blur();
    if (kind === 'input') cell.change(value);
    if (kind === 'compositionstart' || kind === 'compositionend') cell.composition(kind === 'compositionstart');
  };
}

function Sheet(props: { saved?: string }) {
  const value = props.saved ?? 'ALE';
  const input = editor(value);
  const receive = ({ data }: { data: string }) => {
    const event = JSON.parse(data);
    if (typeof event.value === 'string' && event.value.length < 256) input(event.kind, event.value);
  };
  const y = signal(60);
  if (variant === 'html') return <WebView onMessage={receive} incognito html={html.replace('value="ALE"', () => `value="${value.replaceAll('&', '&amp;').replaceAll('"', '&quot;')}"`)} allowNavigation={[]} style={{ width: 640, height: 320 }} />;
  if (variant !== 'native') return <WebView onMessage={receive} incognito src={origin + (variant === 'origin' ? '/sheet' : '/viewer')} allowOrigin={origin} style={{ width: 640, height: 320 }} />;
  return <View style={{ width: 640, height: 320 }}>
    <Text style={{ height: 40 }}>Symbol                Price</Text>
    <View style={{ flexDirection: 'row', height: 40 }}>
      <Cell label="Symbol" initial={value} /><Cell label="Price" initial="120" />
    </View>
    <Canvas accessibilityLabel="Target price" style={{ width: 640, height: 240 }}
      onStartShouldSetResponder={() => true} onResponderGrant={() => true}
      onResponderMove={event => y.set(Math.round(event.locationY))}
      draw={cx => {
        cx.fillStyle = '#122238'; cx.fillRect(0, 0, 640, 240);
        cx.fillStyle = '#20aaff';
        for (let i = 0; i < 32; i++) cx.fillRect(i * 20, 200 - i * 3, 15, 40 + i * 3);
        cx.fillStyle = '#ff00ff'; cx.fillRect(0, y() - 3, 640, 6);
      }} />
  </View>;
}
function App() {
  if (!connected) return <Sheet />;
  const saved = signal('ALE');
  const active = signal(false);
  async function toggle() {
    if (!active()) {
      const response = await fetch(origin + '/saved');
      if (!response.ok) throw Error('Missing saved cell');
      saved.set(await response.text());
    }
    active.set(!active());
    trace(active() ? 'opened' : 'disabled');
  }
  const hidden = signal(false);
  const other = signal(0);
  return <View>
    <View style={{ height: 320, width: 640, opacity: hidden() ? 0 : 1 }}><If when={active()}><Sheet saved={saved()} /></If></View>
    <View style={{ height: 40, flexDirection: 'row' }}>
      <Button style={{ width: 180, height: 40 }} onPress={() => { void toggle().catch(error => trace('error', String(error))); }}><Text>Toggle sheet</Text></Button>
      <Button style={{ width: 180, height: 40 }} onPress={() => {
        other.set(other() + 1); trace('other', String(other()));
      }}><Text>Other view {other()}</Text></Button>
      <Button style={{ width: 180, height: 40 }} onPress={() => {
        hidden.set(!hidden()); trace(hidden() ? 'hidden' : 'shown');
      }}><Text>Visibility</Text></Button>
    </View>
  </View>;
}
mount(App);
