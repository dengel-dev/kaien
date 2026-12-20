import test from 'node:test';
import assert from 'node:assert/strict';
import { run } from './workflow.js';

test('classifies repeatably', async () => {
  const value = { text: '  Login ERROR  ' };
  const expected = { text: 'login error', category: 'bug' };
  assert.deepEqual(await run(value), expected);
  assert.deepEqual(await run(value), expected);
});

test('classifies ideas', async () => {
  assert.deepEqual(await run({ text: 'Dark mode' }), { text: 'dark mode', category: 'idea' });
});

test('rejects invalid input', async () => {
  for (const value of [null, {}, { text: 1 }, { text: ' ' }]) {
    await assert.rejects(run(value));
  }
});
