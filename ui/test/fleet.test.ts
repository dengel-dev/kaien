import { test } from 'node:test';
import assert from 'node:assert/strict';
import { age, measurement } from '../src/routes/(app)/servers/fleet.ts';

test('fleet measurements distinguish genuine zero from missing data', () => {
	assert.equal(measurement(0, '%', 1), '0.0 %');
	assert.equal(measurement(null, 'MB'), 'Unknown');
	assert.equal(measurement(undefined, 'GB'), 'Unknown');
	assert.equal(measurement(Infinity, 'MB'), 'Unknown');
	assert.equal(age(0), '0s');
	assert.equal(age(181), '3m');
	assert.equal(age(null), 'Unknown');
	assert.equal(age(-1), 'Unknown');
});
