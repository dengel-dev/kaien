import test from 'node:test';
import assert from 'node:assert/strict';
import { reviewedStep, receiptOutcome } from '../src/routes/(app)/apps/[id]/deployments/reviewed.ts';

const receipts = [{ id: 'later' }, { id: 'reviewed' }];
test('a later or missing receipt cannot advance the reviewed deployment', () => {
	const checks = { later: 'Signature verified' };
	assert.equal(reviewedStep('other', receipts, checks), 'missing');
	assert.equal(reviewedStep('reviewed', receipts, checks), 'ready');
	assert.equal(reviewedStep('reviewed', [], { reviewed: 'Signature verified' }), 'missing');
});

test('only an exact verified response advances to the external route checks', () => {
	const step = (result: Parameters<typeof receiptOutcome>[1]) =>
		reviewedStep('reviewed', receipts, { reviewed: receiptOutcome('reviewed', result) });
	assert.equal(step({ receipt_id: 'later', verified: true }), 'blocked');
	assert.equal(step({ verified: true }), 'blocked');
	assert.equal(step({ receipt_id: 'reviewed', verified: false }), 'blocked');
	assert.equal(step(null), 'blocked');
	assert.equal(reviewedStep('reviewed', receipts, { reviewed: 'Verifying…' }), 'checking');
	assert.equal(reviewedStep('reviewed', receipts, { reviewed: 'Network error' }), 'blocked');
	assert.equal(step({ receipt_id: 'reviewed', verified: true }), 'routes');
});
