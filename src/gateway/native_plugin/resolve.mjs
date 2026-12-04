import { isBuiltin, registerHooks } from 'node:module';
import { readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { isAbsolute, relative, sep } from 'node:path';

const root = process.env.ALEPH_NATIVE_PACKAGE;
const entry = process.env.ALEPH_NATIVE_HOST_ENTRY;
const snapshot = process.env.ALEPH_NATIVE_HOST_SNAPSHOT;
if (![root, entry, snapshot].every(path => path && isAbsolute(path))) {
  throw new Error('Missing prepared native launch paths');
}
delete process.env.ALEPH_NATIVE_PACKAGE;
delete process.env.ALEPH_NATIVE_HOST_ENTRY;
delete process.env.ALEPH_NATIVE_HOST_SNAPSHOT;
const hostUrl = pathToFileURL(entry).href;
const hostSource = readFileSync(snapshot);

function inPackage(url) {
  if (!url?.startsWith('file:')) return false;
  const child = relative(root, fileURLToPath(url));
  return child !== '..' && !child.startsWith(`..${sep}`) && !isAbsolute(child);
}

registerHooks({
  resolve(specifier, context, nextResolve) {
    if (!context.parentURL && (specifier === hostUrl || specifier === entry)) {
      return { url: hostUrl, format: 'module', shortCircuit: true };
    }
    const resolved = nextResolve(specifier, context);
    if (inPackage(context.parentURL) && !inPackage(resolved.url) && !isBuiltin(resolved.url)) {
      throw new Error('Native plugin dependency is outside the prepared package');
    }
    return resolved;
  },
  load(url, context, nextLoad) {
    // Keep the upstream URL for relative imports while executing the checked bytes.
    if (url === hostUrl) return { format: 'module', source: hostSource, shortCircuit: true };
    return nextLoad(url, context);
  },
});
