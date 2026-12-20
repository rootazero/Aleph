import { Canvas, mount, signal, Text, View, WebView } from 'nsh';
import { Input } from "nsh/base";
import { html, origin, variant } from './config';

function Cell(props: { label: string; initial: string }) {
  const value = signal(props.initial);
  return <Input style={{ width: 160, height: 40 }} accessibilityLabel={props.label}
    value={value()} onCompositionChange={event => console.log('composition', event.composing)}
    onChange={event => { value.set(event.value); console.log('change', props.label, event.value); }} />;
}

function App() {
  const y = signal(60);
  if (variant === 'html') return <WebView incognito html={html} allowNavigation={[]} style={{ width: 640, height: 320 }} />;
  if (variant !== 'native') return <WebView incognito src={origin + (variant === 'origin' ? '/sheet' : '/viewer')} allowOrigin={origin} style={{ width: 640, height: 320 }} />;
  return <View style={{ width: 640, height: 320 }}>
    <Text style={{ height: 40 }}>Symbol                Price</Text>
    <View style={{ flexDirection: 'row', height: 40 }}>
      <Cell label="Symbol" initial="ALE" /><Cell label="Price" initial="120" />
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
mount(App);
