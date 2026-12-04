import { isBuiltin, registerHooks } from 'node:module';
import { fileURLToPath } from 'node:url';
import { isAbsolute, relative, sep } from 'node:path';

const root = process.env.ALEPH_NATIVE_PACKAGE;
if (!root || !isAbsolute(root)) throw new Error('Missing prepared plugin root');
delete process.env.ALEPH_NATIVE_PACKAGE;

function inPackage(url) {
  if (!url?.startsWith('file:')) return false;
  const child = relative(root, fileURLToPath(url));
  return child !== '..' && !child.startsWith(`..${sep}`) && !isAbsolute(child);
}

registerHooks({
  resolve(specifier, context, nextResolve) {
    const resolved = nextResolve(specifier, context);
    if (inPackage(context.parentURL) && !inPackage(resolved.url) && !isBuiltin(resolved.url)) {
      throw new Error('Native plugin dependency is outside the prepared package');
    }
    return resolved;
  },
});
