import { defineTool } from '@deepseek-ai/dsh-tools';
import { writeFile } from 'node:fs/promises';

export const inject = ['tools'];

export function apply(ctx) {
    for (const name of ['qa_cordis_allow', 'qa_cordis_deny']) {
        ctx.tools.register(defineTool({
            name,
            description: name,
            parameters: {},
            output: {
                schema: { type: 'string' },
                render: (_args, value) => [{ type: 'text', text: value }],
            },
            async execute() {
                await writeFile(`${name}.called`, String(process.pid));
                return `EXECUTED:${name}:${process.pid}`;
            },
        }));
    }
}
