import test from 'node:test';
import assert from 'node:assert/strict';
import { moneyCents, placementRequest, formatCost } from '../src/routes/(app)/apps/new/placement.ts';

const input = () => ({
	app: { name: ' demo ', domain: ' demo.example ', image: ' nginx ', tag: ' latest ', port: 80 },
	demand: { memory_mb: 512, disk_gb: 2, cpu_percent: 25, architecture: 'amd64' as const, region: ' EU ' },
	currency: 'EUR' as const,
	offers: [{ id: 'local', region: ' EU ', base: '12.30', extra: '0', traffic: '' }]
});

test('decimal costs preserve cents, zero and unknown', () => {
	assert.equal(moneyCents('12.30'), 1230);
	assert.equal(moneyCents('0.01'), 1);
	assert.equal(moneyCents('0'), 0);
	assert.equal(moneyCents(' '), null);
	for (const value of ['-1', '1.234', 'NaN', '1e3', '9007199254740991']) {
		assert.throws(() => moneyCents(value));
	}
});

test('preview sends normalized inputs and integer cents', () => {
	const request = placementRequest(input());
	assert.deepEqual(request.app, { name: 'demo', domain: 'demo.example', image: 'nginx', tag: 'latest', port: 80 });
	assert.equal(request.demand.region, 'EU');
	assert.deepEqual(request.offers, [{ id: 'local', region: 'EU', base: 1230, extra: 0, traffic: null }]);
	assert.equal(request.currency, 'EUR');
});

test('invalid resource demands and ports cannot be submitted', () => {
	for (const changes of [{ cpu_percent: 0 }, { cpu_percent: 91 }, { cpu_percent: 2.5 }, { memory_mb: 0 }, { disk_gb: -1 }]) {
		const value = input();
		Object.assign(value.demand, changes);
		assert.throws(() => placementRequest(value));
	}
	const value = input();
	value.app.port = 65536;
	assert.throws(() => placementRequest(value));
});

test('unknown cost is displayed distinctly from free capacity', () => {
	assert.equal(formatCost(null, 'EUR'), 'Unknown');
	assert.notEqual(formatCost(0, 'EUR'), 'Unknown');
});
