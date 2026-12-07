import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { readFileSync } from 'node:fs';

const path = 'interfaces/panel/modules/TeamHistory.tsx';
const baseline = execFileSync('git', ['show', `47ebd4f1b2:${path}`], { encoding: 'utf8' });
const current = readFileSync(path, 'utf8');
const transpiler = new Bun.Transpiler({ loader: 'ts' });
function loadLayers(source) {
  const fn = source.slice(source.indexOf('function planLayers('), source.indexOf('const COLUMN_WIDTH'));
  return new Function(`${transpiler.transformSync(fn)}\nreturn planLayers;`)();
}
const before = loadLayers(baseline);
const after = loadLayers(current);

function fixture(count) {
  return Array.from({ length: count }, (_, index) => ({
    id: `task-${index}`,
    subject: `Release task ${index}`,
    dependencies: index < 8 ? [] : Array.from({ length: 4 }, (_, offset) => `task-${index - 1 - offset * 2}`),
  }));
}

function dependentLabels(layers, label) {
  return layers.flatMap((layer) => layer.map((task) => (task.dependencies ?? []).map((id) => `${label(id)} → ${task.subject}`).join(' · ')));
}

function oldModel(tasks) {
  const visible = before(tasks).layers.length;
  const layers = visible ? before(tasks).layers : [];
  const unresolved = before(tasks).unresolved;
  const names = () => new Map(tasks.map((task) => [task.id, task.subject]));
  return [dependentLabels(layers, (id) => names().get(id)), unresolved.length];
}

function newModel(tasks) {
  const graph = after(tasks);
  return [dependentLabels(graph.layers, (id) => graph.byId.get(id)?.subject), graph.unresolved.length];
}

const results = [];
for (const count of [50, 257, 1000]) {
  const tasks = fixture(count);
  const expected = oldModel(tasks);
  assert.deepEqual(newModel(tasks), expected);
  for (let i = 0; i < 15; i++) {
    oldModel(tasks);
    newModel(tasks);
  }
  const samples = [];
  const time = (model) => {
    const start = performance.now();
    const [labels, unresolved] = model(tasks);
    assert.equal(labels.length, count);
    assert.equal(unresolved, 0);
    return performance.now() - start;
  };
  for (let i = 0; i < 30; i++) {
    if (i % 2 === 0) samples.push({ beforeMs: time(oldModel), afterMs: time(newModel) });
    else {
      const afterMs = time(newModel);
      samples.push({ beforeMs: time(oldModel), afterMs });
    }
  }
  results.push({ count, dependencies: (count - 8) * 4, samples });
}
console.log(JSON.stringify({ runtime: `Bun ${Bun.version}`, results }, null, 2));
