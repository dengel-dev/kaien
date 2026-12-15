import { test } from 'node:test';
import assert from 'node:assert/strict';
import { availability, approvedRoute, command, failure, isPreview, outcomes, type Preview } from '../src/routes/(app)/previews/preview.ts';

const id = '4945be5d-2317-4e8f-a41b-7d50020ffae1';
const live = 'baf28742-9673-42f3-af9a-22da1cffc678';
const digest = 'sha256:' + 'd'.repeat(64);
const now = Date.parse('2026-03-10T09:00:00Z');
const checked: Preview = {
	id, source: 'store', environment: 'staging', repository: 'https://git.dengel.dev/team/store.git',
	commit: 'a'.repeat(40), image_digest: digest, config_hash: digest, migration: 'none',
	approval_id: null, status: 'ready', checks: { route: 'passed', worker: 'passed', runtime: 'passed' },
	expires_at: '2026-03-10T09:15:00Z', live_id: live, live_commit: 'b'.repeat(40),
	rollback_id: null, rollback_reason: 'No previous release', receipt: null, events: [],
	url: '/api/previews/' + id + '/open', live_url: '/api/previews/live/store', log_ref: 'events'
};
const requested: Preview = {
	...checked, status: 'requested', approval_id: digest, receipt: {
		payload: { ...checked, action: 'request', actor: 'agent', at: '2026-03-10T09:00:00Z', approval_id: digest, previous_live_id: live },
		signing_key_id: 'key-1', signature: 'sample'
	}
};

test('preview commands send only the reviewed identity and required confirmations', () => {
	for (const action of ['inspect', 'open', 'verify', 'request'] as const) {
		assert.deepEqual(command(checked, action, false, now), { action, id });
	}
	for (const action of ['approve', 'promote', 'destroy'] as const) {
		const item: Preview = action === 'promote' ? { ...requested, status: 'approved', receipt: { ...requested.receipt!, payload: { ...requested.receipt!.payload, action: 'approve' } } } : requested;
		assert.throws(() => command(item, action, false, now));
		assert.deepEqual(command(item, action, true, now), { action, id, confirm: true, ...(action !== 'destroy' && { approval_id: digest }) });
	}
	assert.throws(() => command(requested, 'promote', true, now));
	assert.throws(() => command(checked, 'approve', true, now));
});

test('missing, failed and inconclusive checks cannot authorize promotion', () => {
	for (const key of ['route', 'worker', 'runtime'] as const) {
		for (const verdict of [undefined, 'failed', 'inconclusive'] as const) {
			const item = { ...checked, checks: { ...checked.checks, [key]: verdict } };
			assert.equal(outcomes(item).find(c => c.key === key)?.verdict, verdict || 'Not run');
			assert.throws(() => command(item, 'request', false, now));
			assert.equal(availability({ ...requested, checks: item.checks }, now).approve, false);
		}
	}
	for (const migration of ['unknown', 'incompatible', '']) {
		assert.throws(() => command({ ...checked, migration }, 'request', false, now));
	}
});

test('stale requests fail closed on changed baseline, identity, migration, target or expiration', () => {
	for (const changed of [{ live_id: null }, { source: 'other' }, { approval_id: null }, { migration: 'compatible' },
		{ environment: 'production' }, { commit: 'c'.repeat(40) }, { image_digest: 'other' }, { config_hash: 'other' }, { receipt: null }]) {
		assert.throws(() => command({ ...requested, ...changed }, 'approve', true, now));
	}
	assert.throws(() => command(requested, 'approve', true, Date.parse(checked.expires_at)));
	assert.equal(isPreview({ ...checked, id: '../login' }), false);
	assert.equal(isPreview({ ...checked, status: 'untrusted' as never }), false);
});

test('recovery requires the current staging ID and protects live and recovery images', () => {
	const current: Preview = { ...checked, status: 'live', live_id: id, rollback_id: live, rollback_reason: null };
	assert.deepEqual(command(current, 'rollback', true, now), { action: 'rollback', id, expected_live: id, confirm: true });
	assert.throws(() => command(current, 'rollback', false, now));
	assert.throws(() => command({ ...current, rollback_reason: 'Unsafe' }, 'rollback', true, now));
	assert.throws(() => command({ ...current, live_id: live }, 'rollback', true, now));
	assert.throws(() => command(current, 'destroy', true, now));
	assert.throws(() => command({ ...checked, rollback_id: id }, 'destroy', true, now));
	assert.equal(availability(current, now + 86400000).expired, false);
});

test('private route links reject external URLs, query credentials and other preview identities', () => {
	assert.equal(approvedRoute(checked), checked.url);
	assert.equal(approvedRoute(checked, true), checked.live_url);
	for (const url of ['//example.com', '/api/previews/' + live + '/open', checked.url + '?key=secret', 'javascript:alert(1)']) {
		assert.equal(approvedRoute({ ...checked, url }), undefined);
		assert.equal(approvedRoute({ ...checked, live_url: url }, true), undefined);
	}
	assert.equal(failure(new Error('{"error":"Approval denied"}')), 'Approval denied');
	assert.ok(!failure(new Error('<html>PRIVATE</html>')).includes('PRIVATE'));
});

test('a concurrent build can appear in inventory but cannot be promoted or removed', () => {
	const building: Preview = { ...checked, status: 'building', image_digest: '' };
	assert.ok(isPreview(building));
	assert.equal(availability(building, now).open, false);
	for (const op of ['request', 'verify', 'approve', 'promote', 'rollback', 'destroy'] as const) {
		assert.throws(() => command(building, op, true, now));
	}
	assert.equal(isPreview({ ...checked, image_digest: '' }), false);
});
