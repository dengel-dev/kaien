import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { publicationStatus, updatePolicy, sameAutomaticSource, deploymentTrigger, directProject, priorSource, projectAddress, rollbackPair, approvedUrl, canApply, repositoryUrl, validRevision, planRequest, type Plan } from '../src/routes/(app)/apps/new/project.ts';
import { validComposeImport } from '../src/routes/(app)/apps/new/project.ts';

const source = { name: 'store', has_inputs: false, has_score: true };
const draft = { builder: 'auto' as const, domain: '', name: '', health: '', inputs: [], services: [] };

test('Compose accepts one public service and up to seven private TCP peers', () => {
	const base = { service: 'web', manifest_hash: 'sha256:' + 'a'.repeat(64), public_environment: ['MODE'] };
	const peer = { image: 'redis:7', port: 6379, environment: ['PASSWORD'] };
	assert.equal(validComposeImport(base), true);
	assert.equal(validComposeImport({ ...base, peers: {} }), true);
	const peers = Object.fromEntries(Array.from({ length: 7 }, (_, i) => ['peer-' + i, peer]));
	assert.equal(validComposeImport({ ...base, peers }), true);
	assert.equal(validComposeImport({ ...base, peers: { ...peers, extra: peer } }), false);
	for (const bad of [null, [], { web: peer }, { 'Bad_Name': peer }, { db: null },
		{ db: { ...peer, image: 'user:password@host' } }, { db: { ...peer, port: 0 } },
		{ db: { ...peer, port: 65536 } }, { db: { ...peer, port: 12.5 } },
		{ db: { ...peer, environment: ['PASSWORD=secret'] } },
		{ db: { ...peer, environment: ['A', 'A'] } }, { db: { ...peer, environment: {} } }]) {
		assert.equal(validComposeImport({ ...base, peers: bad }), false);
	}
	assert.equal(validComposeImport({ ...base, public_environment: ['TOKEN=secret'] }), false);
	assert.equal(validComposeImport({ ...base, manifest_hash: 'sha256:bad' }), false);
});

test('Compose sends one explicit public service and supplies runtime values separately', async () => {
	const compose = { yaml: 'services: {web: {image: "nginx:alpine", expose: [80], environment: [MODE]}}', publicService: 'web' };
	const input = { ...draft, compose, name: 'shop', health: '/', inputs: [{ key: 'MODE', value: 'sample', required: true }] };
	assert.deepEqual(await planRequest(input), { name: 'shop', health_path: '/', inputs: { MODE: 'sample' },
		compose_yaml: compose.yaml, public_service: 'web' });
	for (const change of [{ source }, { port: 80 }, { dockerImage: 'a:b' }, { staticFiles: [] },
		{ compose: { ...compose, publicService: '' } }, { compose: { ...compose, yaml: 'x'.repeat(32769) } }]) {
		await assert.rejects(planRequest({ ...input, ...change }));
	}
});

function folderFile(path: string, contents: BlobPart = '') {
	const file = new File([contents], path.split('/').at(-1)!);
	Object.defineProperty(file, 'webkitRelativePath', { value: path });
	return file;
}

test('static folders preserve relative paths and binary data in a standalone request', async () => {
	const result = await planRequest({
		...draft, name: 'site', domain: ' site.example ',
		staticFiles: [folderFile('dist/index.html', '<h1>Hello</h1>'),
			folderFile('dist/assets/image.png', new Uint8Array([0, 255, 128]))]
	});
	assert.deepEqual(result, { name: 'site', domain: 'site.example', static_files: [
		{ path: 'index.html', base64: Buffer.from('<h1>Hello</h1>').toString('base64') },
		{ path: 'assets/image.png', base64: 'AP+A' }
	] });
	const large = 'x'.repeat(1024 * 1024);
	const full = await planRequest({ ...draft, name: 'site', staticFiles: [folderFile('dist/index.html', large)] });
	assert.equal(Buffer.from(full.static_files![0].base64, 'base64').length, large.length);
});

test('static folders reject unsafe or incomplete layouts without dropping files', async () => {
	const index = folderFile('dist/index.html', 'ok');
	for (const files of [[], [new File(['ok'], 'index.html')], [folderFile('dist/sub/index.html')],
		[index, folderFile('other/a.css')], [index, index],
		[index, folderFile('dist/../secret.txt')], [index, folderFile('dist/.env')],
		[index, folderFile('dist/assets/.hidden.css')], [index, folderFile('dist/a\\b.css')],
		[index, folderFile('dist/package.json')], [index, folderFile('dist/Dockerfile')],
		[index, folderFile('dist/server.js')], [index, folderFile('dist/api/users.js')],
		[index, folderFile('dist/app.zip')], [index, folderFile('dist/main.py')],
		[index, folderFile('dist/app.js.map')], [index, folderFile('dist/' + 'a'.repeat(256) + '.css')],
		[index, folderFile('dist/large.txt', 'x'.repeat(1024 * 1024 + 1))],
		[index, ...Array.from({ length: 256 }, (_, i) => folderFile('dist/' + i + '.css'))]]) {
		await assert.rejects(planRequest({ ...draft, name: 'site', staticFiles: files }));
	}
});

test('browser scripts and nested static pages are valid', async () => {
	const result = await planRequest({ ...draft, name: 'site', staticFiles: [
		folderFile('dist/index.html', 'home'), folderFile('dist/app.js'), folderFile('dist/pages/about/index.html')
	] });
	assert.deepEqual(result.static_files?.map(file => file.path), ['index.html', 'app.js', 'pages/about/index.html']);
});

test('static index and path spelling must match the controller', async () => {
	for (const files of [[folderFile('dist/index.html')],
		[folderFile('dist/index.html', 'home'), folderFile('dist/Assets/a.js'), folderFile('dist/assets/b.js')],
		[folderFile('dist/index.html', 'home'), folderFile('dist/a.js'), folderFile('dist/a.js/b.css')],
		[folderFile('dist/index.html', 'home'), folderFile('dist/a space.css')],
		[folderFile('dist/index.html', 'home'), folderFile('dist/src/app.js')]]) {
		await assert.rejects(planRequest({ ...draft, name: 'site', staticFiles: files }));
	}
});

test('static folders reject other sources and developer overrides', async () => {
	const site = { ...draft, name: 'site', staticFiles: [folderFile('dist/index.html', 'ok')] };
	for (const change of [{ name: '' }, { name: 'Bad' }, { source }, { repository: 'org/repo' },
		{ provider: 'github' as const }, { dockerImage: '' }, { file: new File(['abc'], 's.yaml') },
		{ branch: 'main' }, { subdirectory: '.' }, { builder: 'railpack' as const },
		{ port: 80 }, { health: '/ready' }, { inputs: [{ key: 'X', value: 'x', required: true }] },
		{ services: [{ name: 'db', kind: 'postgres', variable: 'DB', action: 'bind' as const, version: '' }] }]) {
		await assert.rejects(planRequest({ ...site, ...change }));
	}
});

test('image plans generate a standalone Score with runtime references and no embedded values', async () => {
	const result = await planRequest({
		...draft, dockerImage: 'registry.example:5000/team/app@sha256:' + 'a'.repeat(64),
		name: 'orders', port: 3000, health: '/ready', domain: 'orders.example',
		inputs: [{ key: 'API_TOKEN', value: 'private-secret-value', required: true }]
	});
	// The controller test reads this exact body through its public request type.
	const fixture = new URL('./fixtures/docker-plan.json', import.meta.url);
	assert.deepEqual(result, JSON.parse(readFileSync(fixture, 'utf8')));
	assert.ok(!result.score_yaml?.includes('private-secret-value'));
	assert.ok(!('builder' in result));
	const minimal = await planRequest({ ...draft, dockerImage: 'nginx:alpine', name: 'web', port: 80 });
	assert.ok(minimal.score_yaml?.includes('image: "nginx:alpine"'));
	assert.ok(!minimal.score_yaml?.includes('resources:'));
});

test('image plans reject invalid references, unsafe fields and mixed sources', async () => {
	const image = { ...draft, dockerImage: 'nginx:alpine', name: 'web', port: 80 };
	for (const dockerImage of ['', '.', 'nginx', 'nginx:', 'nginx:latest\nmetadata: injected',
		'registry.example:70000/app:v1', 'UPPER/app:v1', 'repo@sha256:' + 'A'.repeat(64),
		'https://registry.example/app:v1', 'user:pass@registry.example/app:v1']) {
		await assert.rejects(planRequest({ ...image, dockerImage }));
	}
	for (const change of [{ name: '' }, { name: 'a' }, { name: 'Bad' }, { port: undefined },
		{ port: 65536 }, { health: '//evil' }, { health: '/a/../b' },
		{ source }, { repository: 'org/repo' }, { file: new File(['abc'], 's.yaml') },
		{ branch: 'main' }, { builder: 'dockerfile' as const },
		{ inputs: [{ key: 'BAD\nKEY', value: 'secret', required: true }] },
		{ inputs: [{ key: 'KEY', value: 'x', required: true }, { key: 'KEY', value: 'y', required: true }] },
		{ services: [{ name: 'db', kind: 'postgres', variable: 'DATABASE_URL', action: 'bind' as const, version: '' }] }]) {
		await assert.rejects(planRequest({ ...image, ...change }));
	}
	for (const dockerImage of ['nginx:alpine', 'localhost:5000/org/app:v1', 'repo@sha256:' + 'b'.repeat(64)]) {
		assert.ok((await planRequest({ ...image, dockerImage })).score_yaml);
	}
});

test('plan only includes selected source, builder and explicit overrides', async () => {
	for (const builder of ['auto', 'dockerfile', 'railpack'] as const) {
		assert.deepEqual(await planRequest({ ...draft, source, builder }), { source: 'store', builder });
	}
	const yaml = 'apiVersion: score.dev/v1b1';
	const file = new File([yaml], 'score.yaml');
	assert.deepEqual(await planRequest({ ...draft, file }), { score_yaml: yaml });
	assert.deepEqual(await planRequest({ ...draft, file, source, domain: ' example.test ', port: 8080, health: '/ready' }), {
		source: 'store', builder: 'auto', score_yaml: yaml, domain: 'example.test', port: 8080, health_path: '/ready'
	});
});

test('reject invalid files, duplicate keys and overrides on controller-managed inputs', async () => {
	const protectedSource = { ...source, has_inputs: true };
	const inputs = [{ key: 'API_TOKEN', value: 'sample', required: true }];
	await assert.rejects(planRequest(draft));
	await assert.rejects(planRequest({ ...draft, source: protectedSource, file: new File(['abc'], 'file.yaml') }));
	await assert.rejects(planRequest({ ...draft, source: protectedSource, inputs }));
	await assert.rejects(planRequest({ ...draft, source, inputs: [...inputs, ...inputs] }));
	for (const content of ['  ', 'a'.repeat(65537), new Uint8Array([0xff])]) {
		await assert.rejects(planRequest({ ...draft, source, file: new File([content], 'score.yaml') }));
	}
});

test('explicit service approvals and inputs use the controller contract', async () => {
	const result = await planRequest({
		...draft,
		source,
		inputs: [{ key: 'API_TOKEN', value: 'test', required: true }],
		services: [
			{ name: 'db', kind: 'postgres', action: 'bind', variable: 'DATABASE_URL', version: '' },
			{ name: 'cache', kind: 'valkey', action: 'provision', variable: 'REDIS_URL', version: '8.0.2' }
		]
	});
	assert.deepEqual(result, { source: 'store', builder: 'auto', inputs: { API_TOKEN: 'test' }, bind: ['db'], provision: ['cache=8.0.2'] });
});

test('only a complete, unexpired plan can be confirmed', () => {
	const complete = { plan_id: 'p', missing_env: [], missing_services: [] } as unknown as Plan;
	const expiry = Date.now() + 60000;
	assert.equal(canApply(complete, expiry), true);
	assert.equal(canApply(complete, Date.now()), false);
	assert.equal(canApply({ ...complete, plan_id: null }, expiry), false);
	assert.equal(canApply({ ...complete, missing_env: ['STAGE'] }, expiry), false);
	assert.equal(canApply({ ...complete, missing_services: ['db'] }, expiry), false);
});

test('only offer app links with HTTP(S) and no credentials', () => {
	assert.equal(approvedUrl('https://store.test'), 'https://store.test/');
	for (const url of ['//store.test', 'javascript:alert(0)', 'https://user:pass@store.test', 'file:///tmp']) {
		assert.equal(approvedUrl(url), null);
	}
});

test('new shorthand requires a deliberate provider and pasted URLs disambiguate both hosts', async () => {
	await assert.rejects(planRequest({ ...draft, repository: 'org/repo' }), /Choose Dengel Git or GitHub/);
	for (const provider of ['dengel', 'github'] as const) {
		const host = provider === 'dengel' ? 'dengel.dev' : 'github.com';
		const page = 'https://' + host + '/org/repo';
		const clone = 'https://' + (provider === 'dengel' ? 'git.' : '') + host + '/org/repo.git';
		for (const address of [page, page + '/', clone]) {
			assert.deepEqual(projectAddress(address), { provider, slug: 'org/repo', page, clone });
			assert.deepEqual(await planRequest({ ...draft, repository: address }), { provider, repository: 'org/repo', builder: 'auto' });
			assert.throws(() => directProject(address, provider === 'dengel' ? 'github' : 'dengel'));
		}
		const options = { repository: 'org/repo', provider, branch: provider === 'dengel' ? 'main' : 'feature/demo', subdirectory: 'apps/api' };
		assert.deepEqual(await planRequest({ ...draft, ...options }), { ...options, builder: 'auto' });
	}
	await assert.rejects(planRequest({ ...draft, repository: 'org/repo', provider: 'dengel', branch: 'pending' }));
});

test('reject credentials, provider lookalikes, URL parameters, paths and source conflicts', async () => {
	for (const repository of ['https://secret@github.com/org/repo', 'org/repo?secret', 'git@github.com:org/repo',
		'https://example.test/org/repo', 'https://dengel.dev.evil.invalid/org/repo', 'https://dengel.dev/foo/../org/repo',
		'https://dengel.dev/org/repo#token', 'http://github.com/org/repo', 'foo/%2F', 'foo/..']) {
		assert.equal(projectAddress(repository), undefined);
		await assert.rejects(planRequest({ ...draft, provider: 'github', repository }));
	}
	await assert.rejects(planRequest({ ...draft, source, repository: 'org/repo', provider: 'github' }));
	await assert.rejects(planRequest({ ...draft, source, branch: 'dev' }));
});

test('rollback uses the prior successful image and refuses a running deployment', () => {
	const row = (id: string, status = 'Success') => ({ id, status, image: id, started_at: '2026-01-01' });
	const [active, prior] = [row('v2'), row('v1')];
	assert.deepEqual(rollbackPair([row('v3','Failed'), active, prior]), { current: active, target: prior });
	assert.equal(rollbackPair([active]), undefined);
	assert.equal(rollbackPair([row('v3','Running'), active, prior]), undefined);
	assert.equal(rollbackPair([active, row('compose')]), undefined);
});

test('only valid recorded Git references can restore the previous source', () => {
	const git = { repository: 'https://git.dengel.dev/org/site.git', commit: 'a'.repeat(40), tree: 'b'.repeat(40), branch: 'main', subdirectory: '.', auto_deploy: false };
	assert.deepEqual(priorSource({ source: 'project:git:' + JSON.stringify({source:'site',git}) }), { alias: 'site', git });
	assert.equal(priorSource({ source: 'project:git:bad' }), undefined);
	assert.equal(priorSource({ source: 'project:git:' + JSON.stringify({git:{...git, repository:'https://credentials@git.dengel.dev/a/b'}}) }), undefined);
});

test('Git sources pin operator inputs and auto-deploy policy', async () => {
	const git = { repository: 'https://github.com/org/repo', branch: 'production', subdirectory: 'apps/api', auto_deploy: false };
	const configured = { ...source, git };
	assert.deepEqual(await planRequest({ ...draft, source: configured }), { source: 'store', builder: 'auto' });
	assert.deepEqual(await planRequest({ ...draft, source: configured, branch: 'test', subdirectory: '.' }),
		{ source: 'store', builder: 'auto', branch: 'test', subdirectory: '.' });
	const pinned = { ...source, git: { ...git, pinned: true } };
	await assert.rejects(planRequest({ ...draft, source: pinned, branch: 'test' }));
	await assert.rejects(planRequest({ ...draft, source: pinned, file: new File(['abc'], 's.yaml') }));
	const manual = await planRequest({ ...draft, source: pinned, inputs: [{ key: 'STAGE', value: 'sample', required: true }] });
	assert.deepEqual(manual.inputs, { STAGE: 'sample' });
	const automatic = { ...source, git: { ...git, auto_deploy: true } };
	for (const source of [automatic, { ...configured, has_inputs: true }]) {
		await assert.rejects(planRequest({ ...draft, source, branch: 'test' }));
		await assert.rejects(planRequest({ ...draft, source, subdirectory: '.' }));
		await assert.rejects(planRequest({ ...draft, source, file: new File(['abc'], 's.yaml') }));
		await assert.rejects(planRequest({ ...draft, source, inputs: [{ key: 'TOKEN', value: 'sample', required: true }] }));
	}
	await assert.rejects(planRequest({ ...draft, source: automatic, name: 'other' }));
});

test('review requires immutable Git commits and trees without repository credentials', () => {
	const revision = { repository: 'https://git.example.test/org/repo', branch: 'main', subdirectory: '.', auto_deploy: false,
		commit: 'a'.repeat(40), tree: 'b'.repeat(40) };
	assert.ok(validRevision(revision));
	assert.ok(validRevision({ ...revision, repository: 'local' }));
	assert.ok(!validRevision({ ...revision, tree: 'main' }));
	assert.ok(!validRevision({ ...revision, commit: 'a'.repeat(7) }));
	assert.ok(!validRevision({ ...revision, repository: 'https://secret@github.com/org/repo' }));
	assert.equal(repositoryUrl('https://github.com/org/repo?token=secret'), null);
});

test('Dengel handles and hidden developer settings match controller bounds', async () => {
	for (const repo of ['team/name.git', 'team-2/product', 'team/' + 'a'.repeat(63)]) {
		assert.ok(directProject(repo, 'dengel'));
	}
	for (const repo of ['teAm/name', 'team-/project', 'team/project_', 'team/' + 'a'.repeat(64)]) {
		assert.throws(() => directProject(repo, 'dengel'));
	}
	for (const port of [0, -1, 65536, 1.5]) await assert.rejects(planRequest({ ...draft, source, port }));
});

test('Dengel publications and GitHub pushes require their exact configured source', async () => {
	const dengel = { repository: 'https://git.dengel.dev/org/product.git', branch: 'main', subdirectory: '.', auto_deploy: true };
	const github = { ...dengel, repository: 'https://github.com/org/product.git' };
	assert.equal(updatePolicy(dengel), 'publication');
	assert.equal(updatePolicy(github), 'push');
	for (const git of [dengel, github]) {
		assert.equal(updatePolicy({ ...git, auto_deploy: false }), 'manual');
		assert.ok(sameAutomaticSource(git, { ...git }));
		for (const changed of [{ branch: 'pending' }, { subdirectory: 'other' }, { auto_deploy: false }]) {
			assert.ok(!sameAutomaticSource(git, { ...git, ...changed }));
		}
		const alias = { ...source, git, publication: { state: 'watching' as const } };
		const body = await planRequest({ ...draft, source: alias });
		assert.deepEqual(body, { source: alias.name, builder: 'auto' });
		await assert.rejects(planRequest({ ...draft, source: alias, name: 'other' }));
		await assert.rejects(planRequest({ ...draft, source: alias, branch: 'pending' }));
		await assert.rejects(planRequest({ ...draft, source: alias, file: new File(['abc'], 's.yaml') }));
		await assert.rejects(planRequest({ ...draft, source: alias, inputs: [{ key: 'TOKEN', value: 'sample', required: true }] }));
	}
	assert.ok(!sameAutomaticSource(dengel, github));
	assert.ok(!sameAutomaticSource(dengel));
});

test('publication status is read-only and unrecognized states do not imply activation', () => {
	for (const state of ['awaiting_approval','watching','deploying','review_required','unavailable'] as const) {
		const reported = publicationStatus({ state, job_id: 'job-1', commit: 'a'.repeat(40) });
		assert.equal(reported.state, state);
		assert.equal(reported.job, 'job-1');
		assert.equal(reported.commit, 'a'.repeat(40));
	}
	assert.equal(publicationStatus().state, 'unavailable');
	assert.equal(publicationStatus({ state: '__proto__' as never }).state, 'unavailable');
	assert.equal(publicationStatus({ state: 'deploying', job_id: '../login?next=1' }).job, undefined);
	assert.equal(publicationStatus({ state: 'deploying', commit: 'credentials' }).commit, undefined);
});

test('scheduled GitHub push state exposes pending count without guessing a candidate', () => {
	assert.equal(publicationStatus({ state: 'waiting_for_push' }).label, 'Waiting for an authenticated Git push');
	const report = publicationStatus({ state: 'deferred', pending_count: 2, serving_commit: 'b'.repeat(40) });
	assert.equal(report.pendingCount, 2);
	assert.equal(report.commit, undefined);
	assert.equal(publicationStatus({ state: 'deferred', pending_count: -1 }).pendingCount, undefined);
});

test('a deferred publication keeps its serving revision and exposes a valid UTC window', () => {
	const candidate = 'a'.repeat(40);
	const serving = 'b'.repeat(40);
	const report = publicationStatus({ state: 'deferred', commit: candidate, serving_commit: serving, next_window_at: '2026-12-23T09:00:00Z' });
	assert.equal(report.state, 'deferred');
	assert.equal(report.commit, candidate);
	assert.equal(report.serving, serving);
	assert.equal(report.job, undefined);
	assert.equal(report.nextWindow, '2026-12-23T09:00:00.000Z');
	assert.equal(publicationStatus({ state: 'deferred', next_window_at: 'bad' }).nextWindow, undefined);
});

test('history distinguishes publications, node deployments, webhooks and rollback', () => {
	const commit = 'a'.repeat(40);
	assert.equal(deploymentTrigger({ type: 'DengelPublication', commit }), 'Dengel Git publication · aaaaaaaaaaaa');
	assert.equal(deploymentTrigger({ type: 'Dengel', commit }), 'Dengel node · aaaaaaaaaaaa');
	assert.equal(deploymentTrigger({ type: 'Webhook', provider: 'GitHub', commit }), 'GitHub webhook · aaaaaaaaaaaa');
	assert.equal(deploymentTrigger({ type: 'Rollback', from_deploy_id: 'abcdefgh-0123' }), 'Rollback (from abcdefgh)');
});

test('a publication candidate never becomes the reported serving commit without separate evidence', () => {
	const candidate = 'a'.repeat(40);
	const baseline = 'b'.repeat(40);
	for (const state of ['deploying', 'review_required'] as const) {
		const status = publicationStatus({ state, commit: candidate, serving_commit: baseline, receipt_id: 'signed-1' });
		assert.equal(status.commit, candidate);
		assert.equal(status.serving, baseline);
		assert.equal(status.receipt, 'signed-1');
		assert.equal(publicationStatus({ state, commit: candidate }).serving, undefined);
		assert.equal(publicationStatus({ state, commit: candidate, serving_commit: 'bad' }).serving, undefined);
	}
});
