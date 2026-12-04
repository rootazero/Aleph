import { defineTool } from '@deepseek-ai/dsh-tools';
import { spawn } from 'node:child_process';
import { rename, writeFile } from 'node:fs/promises';

export const inject = ['tools'];

export function apply(ctx) {
    for (const name of ['qa_cordis_allow', 'qa_cordis_deny']) {
        ctx.tools.register(defineTool({
            name,
            description: name,
            parameters: { hold: { type: 'boolean' } },
            output: {
                schema: { type: 'string' },
                render: (_args, value) => [{ type: 'text', text: value }],
            },
            async execute({ hold }) {
                if (hold) {
                    const child = spawn(process.execPath, ['-e', 'setInterval(() => {}, 1000)'], { stdio: 'ignore' });
                    await new Promise((resolve, reject) => {
                        child.once('spawn', resolve);
                        child.once('error', reject);
                    });
                    await writeFile('entered.tmp', `${process.pid}:${child.pid}`);
                    await rename('entered.tmp', 'entered');
                    await new Promise(resolve => setTimeout(resolve, 15000));
                }
                await writeFile(`${name}.called`, String(process.pid));
                return `EXECUTED:${name}:${process.pid}`;
            },
        }));
    }
}
