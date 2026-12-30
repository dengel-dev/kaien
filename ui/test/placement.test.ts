import test from 'node:test';
import assert from 'node:assert/strict';
import { moneyCents, placementRequest, formatCost, placementSummary, missingCosts, type PlacementReview } from '../src/routes/(app)/apps/new/placement.ts';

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

const choices = (): PlacementReview => ({
	review: 'token', recommended: 'local', tied: false, incomplete: true,
	hosts: [
		{ id: 'excluded', name: 'Offline', reason: 'Offline', added: 0, total: 0, warning: null },
		{ id: 'unknown', name: 'No price', reason: null, added: null, total: null, warning: null },
		{ id: 'local', name: 'Garden', reason: null, added: 0, total: 2400, warning: null },
		{ id: 'other', name: 'Meadow', reason: null, added: 200, total: 800, warning: null }
	]
});

test('explain incremental cost using eligible alternatives even when total bills differ', () => {
	const review = choices();
	const summary = placementSummary(review, 'EUR');
	assert.ok(summary.startsWith('Garden'));
	assert.match(summary, /No added cost/);
	assert.ok(summary.includes(formatCost(200, 'EUR')));
	review.hosts.pop();
	assert.match(placementSummary(review, 'EUR'), /Only one eligible/);
	review.recommended = null;
	assert.equal(placementSummary(review, 'EUR'), '');
});

test('tied estimates make no saving claim and the user can distinguish a missing price', () => {
	const review = choices();
	review.tied = true;
	review.hosts[3].added = 0;
	assert.match(placementSummary(review, 'GBP'), /tied/);
	assert.doesNotMatch(placementSummary(review, 'GBP'), /less than/);
	const [offer] = input().offers;
	assert.match(missingCosts(offer), /traffic/);
	offer.traffic = '0';
	assert.equal(missingCosts(offer), '');
	offer.extra = '';
	assert.match(missingCosts(offer), /extra monthly cost/);
});

test('an ineligible target never gets an approval summary', () => {
	const result = choices();
	for (const bad of ['absent', 'excluded', 'unknown']) {
		result.recommended = bad;
		assert.equal(placementSummary(result, 'USD'), '');
	}
});
