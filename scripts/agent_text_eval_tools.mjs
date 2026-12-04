import { appendFileSync, existsSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { isAbsolute, relative, resolve } from 'node:path';

export default function (pi) {
  const config = JSON.parse(readFileSync(process.env.ALEPH_EVAL_WORKER_CONFIG, 'utf8'));
  const root = realpathSync(config.worktree);
  const files = new Map(config.files.map((file) => [file.path, file.text]));
  const record = (event) => appendFileSync(config.trace, JSON.stringify(event) + '\n');
  const string = { type: 'string' };
  const integer = { type: 'integer', minimum: 1 };
  const result = (text) => ({ content: [{ type: 'text', text }], details: {} });

  function safeFile(path) {
    const absolute = resolve(root, path);
    const logical = relative(root, absolute).replaceAll('\\', '/');
    if (isAbsolute(logical) || !files.has(logical)) throw new Error('Path unavailable');
    const physical = realpathSync(absolute);
    if (physical !== absolute) throw new Error('Path unavailable');
    return { path: logical, absolute };
  }

  function tool(name, description, properties, required, run) {
    pi.registerTool({
      name, label: name, description,
      parameters: { type: 'object', properties, required, additionalProperties: false },
      async execute(_id, params) {
        try {
          return result(run(params));
        } catch (error) {
          record({ op: name, denied: true, path: params.path });
          return result(String(error.message));
        }
      },
    });
  }

  pi.on('before_agent_start', (event) => {
    record({ op: 'prompt', system: event.systemPrompt, user: event.prompt });
  });

  tool('repo_list', 'List available files under a relative path prefix. Listing does not load contents.',
    { prefix: string }, ['prefix'], ({ prefix }) => {
      const listed = [...files.keys()].filter((path) => path.startsWith(prefix)).slice(0, 120);
      record({ op: 'list', prefix, listed });
      return listed.join('\n');
    });

  tool('repo_read', 'Read a tracked UTF-8 file by repository-relative path with optional starting line and line count.',
    { path: string, line: integer, count: integer }, ['path'], ({ path, line = 1, count = 150 }) => {
      const file = safeFile(path);
      const size = Math.min(count, 250);
      const lines = readFileSync(file.absolute, 'utf8').split(/\r?\n/).slice(line - 1, line - 1 + size);
      const body = lines.map((text, index) => `${line + index}: ${text}`).join('\n').slice(0, 32000);
      record({ op: 'read', exposed: body ? [file.path] : [], from: line, requested: count });
      return body;
    });

  tool('repo_search', 'Search a literal under a path prefix. Searches source by default. Set include_text to search documentation and skills.',
    { prefix: string, literal: string, include_text: { type: 'boolean' } }, ['prefix', 'literal'],
    ({ prefix, literal, include_text = false }) => {
      if (!literal) throw new Error('Supply a nonempty literal');
      const needle = literal.toLowerCase();
      const results = [];
      const exposed = new Set();
      for (const [path, isText] of files) {
        if (!path.startsWith(prefix) || (isText && !include_text)) continue;
        const { absolute } = safeFile(path);
        if (!existsSync(absolute)) continue;
        const lines = readFileSync(absolute, 'utf8').split(/\r?\n/);
        for (let index = 0; index < lines.length; index++) {
          if (!lines[index].toLowerCase().includes(needle)) continue;
          results.push(`${path}:${index + 1}: ${lines[index].slice(0, 520)}`);
          exposed.add(path);
          if (results.length === 65) break;
        }
        if (results.length === 65) break;
      }
      record({ op: 'search', exposed: [...exposed], prefix, literal });
      return results.join('\n');
    });

  tool('repo_edit', 'Replace one exact unique string in an existing Panel source or test file, preserving surrounding content.',
    { path: string, before: string, after: string }, ['path', 'before', 'after'], ({ path, before, after }) => {
      const file = safeFile(path);
      if (!/^interfaces\/panel\/.*\.(ts|tsx)$/.test(file.path)) throw new Error('Only Panel TypeScript files are writable');
      const old = readFileSync(file.absolute, 'utf8');
      const index = old.indexOf(before);
      if (!before || index < 0 || old.indexOf(before, index + 1) >= 0) throw new Error('Match must occur exactly once');
      writeFileSync(file.absolute, old.slice(0, index) + after + old.slice(index + before.length));
      record({ op: 'edit', path: file.path });
      return `Updated ${file.path}`;
    });
}
