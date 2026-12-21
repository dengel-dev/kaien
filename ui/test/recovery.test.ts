import { test } from 'node:test';
import assert from 'node:assert/strict';
import { recoveryTargets } from '../src/routes/(app)/apps/[id]/recovery.ts';
import type { FleetHost } from '../src/routes/(app)/servers/fleet.ts';

test('recovery requires a maintenance source and eligible distinct verified destinations', () => {
	const host = (id: string, overrides: Partial<FleetHost> = {}) => ({
		id, local: false, maintenance: false, identity: 'verified', status: { state: 'Online' },
		sample: {}, sample_stale: false, ...overrides
	}) as FleetHost;
	const hosts = [
		host('source', { maintenance: true }), host('target'),
		host('offline', { status: { state: 'Offline' } }),
		host('stale', { sample_stale: true }), host('maintenance', { maintenance: true }),
		host('unverified', { identity: 'unpinned' }), host('local', { local: true }),
		host('missing', { sample: null })
	];
	assert.deepEqual(recoveryTargets(hosts, 'source').map(item => item.id), ['target']);
	assert.deepEqual(recoveryTargets(hosts, 'target'), []);
	assert.deepEqual(recoveryTargets(hosts, 'missing-source'), []);
});
