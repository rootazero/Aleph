const { performance } = require('node:perf_hooks');

async function measureFiles(page, artifactFrames, fixture) {
  const open = page.getByRole('button', { name: 'Open conversation files', exact: true });
  const preview = page.getByRole('button', { name: `Preview ${fixture.name}`, exact: true });
  const content = page.getByText(fixture.text.trim(), { exact: true }).first();
  const close = page.getByRole('button', { name: 'Close conversation files', exact: true });
  const samples = [];
  const warmup = 3;
  for (let iteration = 0; iteration < warmup + 25; iteration += 1) {
    const start = performance.now();
    const before = artifactFrames.length;
    await open.click();
    await preview.waitFor();
    const listed = performance.now();
    await preview.click();
    await content.waitFor();
    const finished = performance.now();
    if (iteration >= warmup) {
      samples.push({ openMs: listed - start, previewMs: finished - listed,
        rpc: artifactFrames.slice(before).map(({ request }) => request.method) });
    }
    await close.click();
    await preview.waitFor({ state: 'hidden' });
  }
  return { viewport: page.viewportSize(), warmup, samples };
}

module.exports = { measureFiles };
