import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { release, tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const { values } = parseArgs({ options: { baseline: { type: "string", default: "673504549d2d49912beb8cf693c05491c3e692bc" } } });
const source = "interfaces/panel/modules/nebulaViewport.ts";
const root = fileURLToPath(new URL("../../", import.meta.url));
const baseline = execFileSync("git", ["rev-parse", "--verify", "--end-of-options", `${values.baseline}^{commit}`], { cwd: root, encoding: "utf8" }).trim();
const candidate = await import(pathToFileURL(join(root, source)).href);
const temp = mkdtempSync(join(tmpdir(), "nebula-viewport-"));
const width = 1000;
const height = 640;
const budget = 320;
const warmup = 200;
const samples = 100;
const framesPerSample = 24;

function fixture(size) {
  const points = Array.from({ length: size }, (_, index) => {
    const angle = index * 2.399963229728653;
    const radius = Math.sqrt((index + 1) / size) * 290;
    return [Math.cos(angle) * radius, Math.sin(angle) * radius, Math.sin(index * 0.13) * 80];
  });
  const edges = points.flatMap((_, from) => [1, 3, 11, 23, 37, 71].map((step) => ({
    from, to: (from + step) % size, kind: step === 11 ? "related_similarity" : "refers",
  })));
  return { points, edges };
}

function buildFrame(api, graph, spatial) {
  const points = spatial ? graph.points : graph.points.map(([x, y]) => [x, y]);
  const initial = spatial ? api.fitCamera(points, width, height) : api.fitViewport(points, width, height);
  return (frame) => {
    const anchor = [420 + frame % 32, 240 + frame % 24];
    const zoomed = api.zoomAt(initial, anchor, 1 + (frame % 31) / 32);
    const camera = api.panBy(zoomed, (frame % 61) - 30, (frame % 43) - 21);
    const projected = spatial ? api.projectScene(points, camera) : api.project(points, width, height, camera);
    const selected = frame % points.length;
    let visibleEdges = 0;
    for (const edge of api.drawSlots(graph.edges, selected, budget)) {
      if (api.clipEdge(projected, edge, width, height)) visibleEdges++;
    }
    let visibleNodes = 0;
    for (const point of projected) {
      if (api.isVisible(point, width, height, 12)) visibleNodes++;
    }
    return { visibleEdges, visibleNodes };
  };
}

function summarize(values) {
  const sorted = values.toSorted((a, b) => a - b);
  return { p50_ms: sorted[Math.ceil(sorted.length * 0.5) - 1], p95_ms: sorted[Math.ceil(sorted.length * 0.95) - 1] };
}

try {
  const referenceFile = join(temp, "baseline.mts");
  writeFileSync(referenceFile, execFileSync("git", ["show", `${baseline}:${source}`], { cwd: root }));
  const reference = await import(pathToFileURL(referenceFile).href);
  const sizes = [100, 500].map((nodes) => {
    const graph = fixture(nodes);
    const runs = {
      baseline: { render: buildFrame(reference, graph, typeof reference.projectScene === "function"), durations: [], edgeTotal: 0, nodeTotal: 0 },
      candidate: { render: buildFrame(candidate, graph, true), durations: [], edgeTotal: 0, nodeTotal: 0 },
    };
    let clockStepMs = Infinity;
    for (let frame = 0; frame < warmup; frame++) {
      runs.baseline.render(frame);
      runs.candidate.render(frame);
    }
    for (let index = 0; index < samples; index++) {
      const order = index % 2 ? [runs.candidate, runs.baseline] : [runs.baseline, runs.candidate];
      for (const run of order) {
        const start = performance.now();
        for (let offset = 0; offset < framesPerSample; offset++) {
          const frame = run.render(index * framesPerSample + offset);
          run.edgeTotal += frame.visibleEdges;
          run.nodeTotal += frame.visibleNodes;
        }
        run.durations.push((performance.now() - start) / framesPerSample);
      }
      const start = performance.now();
      const step = performance.now() - start;
      if (step > 0) clockStepMs = Math.min(clockStepMs, step);
    }
    const results = Object.fromEntries(Object.entries(runs).map(([name, run]) => [name, {
      ...summarize(run.durations), visible_edges: run.edgeTotal, visible_nodes: run.nodeTotal,
    }]));
    return { nodes, fixture_edges: graph.edges.length, smallest_observed_clock_step_ms: clockStepMs, ...results };
  });
  console.log(JSON.stringify({
    baseline,
    candidate_head: execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim(),
    candidate_source_blob: execFileSync("git", ["hash-object", source], { cwd: root, encoding: "utf8" }).trim(),
    runtime: process.version, platform: process.platform, arch: process.arch, os_release: release(),
    stage: "CPU-only projection, edge budget, clipping, and node visibility; no Canvas submission or sorting",
    width, height, budget, warmup_frames_per_revision: warmup, samples, frames_per_sample: framesPerSample,
    discarded_samples: 0, rpc_requests: 0, sizes,
  }, null, 2));
} finally {
  rmSync(temp, { recursive: true, force: true });
}
