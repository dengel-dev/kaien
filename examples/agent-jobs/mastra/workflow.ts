import { createStep, createWorkflow } from '@mastra/core/workflows';
import { z } from 'zod';

const input = z.object({ text: z.string().trim().min(1) });
const output = z.object({ text: z.string(), category: z.enum(['bug', 'idea']) });

const normalize = createStep({
  id: 'normalize',
  inputSchema: input,
  outputSchema: input,
  execute: async ({ inputData }) => ({ text: inputData.text.toLowerCase() }),
});

const classify = createStep({
  id: 'classify',
  inputSchema: input,
  outputSchema: output,
  execute: async ({ inputData }) => ({
    text: inputData.text,
    category: /error|bug/.test(inputData.text) ? 'bug' as const : 'idea' as const,
  }),
});

const workflow = createWorkflow({
  id: 'classify-text',
  inputSchema: input,
  outputSchema: output,
}).then(normalize).then(classify).commit();

export async function run(value: unknown) {
  const inputData = input.parse(value);
  const execution = await workflow.createRun();
  const result = await execution.start({ inputData });
  if (result.status !== 'success') throw new Error('workflow failed');
  return result.result;
}
