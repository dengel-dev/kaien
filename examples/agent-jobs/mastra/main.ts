import { run } from './workflow.js';

try {
  if (process.argv.length !== 3) throw new Error('pass one JSON argument');
  console.log(JSON.stringify(await run(JSON.parse(process.argv[2]))));
} catch (error) {
  console.error(error instanceof Error ? error.message : 'invalid input');
  process.exitCode = 2;
}
