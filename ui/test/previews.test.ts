import { test } from 'node:test';
import assert from 'node:assert/strict';
import { availability, approvedRoute, command, failure, isPreview, outcomes, matchesPreparation, preparation, type Preview } from '../src/routes/(app)/previews/preview.ts';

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

const source = { name: 'store', repository: checked.repository, branch: 'main', preview_first: false };
const prepared: Preview = {
	...requested, verified_job: 'job-1',
	receipt: {
		...requested.receipt!,
		payload: { ...requested.receipt!.payload, type: 'kaien-preview-v1', verified_job: 'job-1' }
	}
};

test('preparation pins the full reviewed SHA with no implicit approval or traffic change', () => {
	assert.deepEqual(preparation(source, checked.commit), {
		action: 'prepare', expected_commit: checked.commit, source: source.name
	});
	for (const bad of ['', 'HEAD', 'main', checked.commit.slice(0, 12), checked.commit.toUpperCase(),
		checked.commit + ' ', 'f'.repeat(64), 'g'.repeat(40), checked.commit + '\n']) {
		assert.throws(() => preparation(source, bad));
	}
	for (const name of ['', 'a/b', 'https://example.test', 'a'.repeat(64)]) {
		assert.throws(() => preparation({ ...source, name }, checked.commit));
	}
});

test('preparation accepts exact pending or approved evidence and keeps promotion explicit', () => {
	const approved: Preview = {
		...prepared, status: 'approved',
		receipt: { ...prepared.receipt!, payload: { ...prepared.receipt!.payload, action: 'approve' } }
	};
	for (const result of [prepared, approved]) {
		assert.ok(matchesPreparation(result, source, checked.commit, now));
		assert.throws(() => command(result, 'promote', false, now));
		assert.equal(matchesPreparation(result, source, checked.commit, Date.parse(result.expires_at)), false);
	}
	assert.equal(matchesPreparation(checked, source, checked.commit, now), false);
});

test('preparation rejects stale or incomplete evidence, even for the correct preview ID', () => {
	const matches = (item: Preview) => matchesPreparation(item, source, checked.commit, now);
	for (const changed of [
		{ live_id: null }, { source: 'other' }, { repository: 'other' }, { approval_id: null },
		{ commit: 'c'.repeat(40) }, { verified_job: null }, { receipt: null }, { environment: 'production' }
	]) assert.equal(matches({ ...prepared, ...changed }), false);
	for (const changed of [
		{ type: 'other' }, { repository: 'another' }, { action: 'approve' }, { verified_job: 'another' },
		{ checks: { route: 'failed' } }, { expires_at: checked.expires_at + '0' }, { config_hash: 'another' }
	]) {
		const receipt = prepared.receipt!;
		const payload = { ...receipt.payload, ...changed };
		assert.equal(matches({ ...prepared, receipt: { ...receipt, payload } }), false);
	}
});

test('a blocked preparation shows failed checks without release authority', () => {
	const blocked: Preview = {
		...checked, status: 'blocked', checks: { ...checked.checks, worker: 'failed' }
	};
	assert.ok(matchesPreparation(blocked, source, checked.commit, now));
	assert.equal(outcomes(blocked).find(c => c.key === 'worker')?.verdict, 'failed');
	assert.equal(matchesPreparation({ ...blocked, approval_id: digest }, source, checked.commit, now), false);
	assert.equal(matchesPreparation({ ...blocked, receipt: prepared.receipt }, source, checked.commit, now), false);
	for (const op of ['request', 'approve', 'promote'] as const) {
		assert.throws(() => command(blocked, op, true, now));
	}
});

test('browser previews use route and runtime checks only and never offer promotion', () => {
    const web = { ...checked, web: true };
    const actions = availability(web, now);
    assert.deepEqual(outcomes(web).map(o => o.key), ['route','runtime']);
    assert.ok(actions.open && actions.passed && actions.destroy);
    assert.ok(!actions.verify && !actions.request && !actions.promote && !actions.approve);
    assert.equal(availability(web, now + 3600000).open, false);
    assert.equal(availability({ ...web, status: 'blocked' }, now).open, false);
});

test('migration creation requires a confirmed ready plan for the selected revision', async () => {
    const { migrationPlanRequest, migrationCreateRequest } = await import('../src/routes/(app)/previews/preview.ts');
    const source = { name: 'site', repository: 'https://github.com/example/site.git', branch: 'main', preview_first: false, web: true, vercel: true };
    const commit = 'a'.repeat(40);
    const plan = { status: 'ready', source: 'site', commit, plan_hash: 'sha256:' + 'b'.repeat(64) };
    assert.deepEqual(migrationPlanRequest(source, commit), { action: 'migration_plan', source: 'site', expected_commit: commit });
    assert.throws(() => migrationCreateRequest(source, commit, plan, false));
    assert.throws(() => migrationCreateRequest(source, commit, { ...plan, status: 'blocked' }, true));
    assert.throws(() => migrationCreateRequest(source, 'c'.repeat(40), plan, true));
    assert.equal(migrationCreateRequest(source, commit, plan, true).plan_hash, plan.plan_hash);
});
