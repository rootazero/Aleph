import { existsSync, renameSync, writeFileSync } from 'node:fs';

export const inject = ['tools'];

export function apply(ctx, config) {
    const expected = new Map();
    ctx.tools.guard(execution => {
        const tool = expected.get(execution.name);
        if (!tool || ctx.tools.get(execution.name, execution.agent) !== tool) {
            return 'Tool is outside the Aleph native plugin approval';
        }
    });

    // DSH applies profile components before selecting the tool registry.
    // Core requests the check after ACP has created its first session.
    const check = setInterval(() => {
        if (!existsSync(config.request)) return;
        clearInterval(check);
        let failure;
        try {
            const registered = new Map(ctx.tools.getAll().map(tool => [tool.name, tool]));
            for (const name of config.tools) {
                const tool = registered.get(name);
                if (!tool) throw new Error('Approved DSH tool is missing');
                expected.set(name, tool);
            }
        } catch {
            expected.clear();
            failure = 'Approved DSH tool registry is unavailable or incomplete';
        }
        const staged = `${config.ready}.tmp`;
        writeFileSync(staged, JSON.stringify({
            challenge: config.challenge,
            tools: [...expected.keys()],
            pid: process.pid,
            failure,
        }), { flag: 'wx', mode: 0o600 });
        renameSync(staged, config.ready);
    }, 10);
    check.unref();
}
