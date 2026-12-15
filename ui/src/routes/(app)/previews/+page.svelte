<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { replaceState } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import ViewSwitch from '#lib/components/ViewSwitch.svelte';
	import { developer, controllerDefault } from '#lib/deploymentView.ts';
	import '#lib/deployment.css';
	import Evidence from './Evidence.svelte';
	import {
		approvedRoute, availability, command, failure, formatted, isPreview, short, stages,
		type Inventory, type Operation, type Preview
	} from './preview.ts';

	const endpoint = '/api/previews';
	const controller = new AbortController();
	const labels = {
		create: 'Create private preview', inspect: 'Refresh preview', open: 'Open preview',
		verify: 'Run checks', request: 'Request promotion', approve: 'Approve request',
		promote: 'Promote to staging', rollback: 'Restore previous release', destroy: 'Discard preview'
	};
	const prompts = {
		approve: 'Confirm that you independently reviewed this exact request, checks, configuration and migration impact.',
		promote: 'This replaces the serving staging release with the approved image. Kaien will check staging after the change.',
		rollback: 'Restore the previous compatible image in staging. This cannot rewind data, queued work or migrations.',
		destroy: 'The private preview and its temporary access will be removed. This cannot be undone.',
		verify: 'Running checks again invalidates the current request or approval. A new review will be needed.'
	};
	type Decision = keyof typeof prompts;
	let inventory: Inventory = { sources: [], previews: [] };
	let selected = '';
	let item: Preview | undefined;
	let loading = true;
	let busy: Operation | 'create' | undefined;
	let decision: Decision | undefined;
	let error = '';
	let refreshRequired = false;
	let now = Date.now();
	$: source = inventory.sources.find(row => row.name === selected);
	$: allowed = item && availability(item, now);
	$: target = inventory.previews.find(row => row.id === item?.rollback_id && row.source === item?.source);
	$: livePath = item && approvedRoute(item, true);
	$: samplePath = item && approvedRoute(item);
	$: locked = !!busy || loading;
	$: needsReview = item?.status === 'approved' || item?.status === 'requested';

	onMount(() => {
		const id = new URLSearchParams(location.search).get('id');
		void api.get('/api/projects/sources', controller.signal)
			.then(data => controllerDefault(data.guided_by_default)).catch(() => {});
		void load(id);
		const timer = setInterval(() => now = Date.now(), 15000);
		return () => { controller.abort(); clearInterval(timer); };
	});

	async function load(id?: string | null) {
		loading = true;
		refreshRequired = false;
		decision = undefined;
		error = '';
		try {
			const list: Inventory = await api.get(endpoint, controller.signal);
			if (!Array.isArray(list.sources) || !Array.isArray(list.previews) || !list.previews.every(isPreview)) throw new Error();
			inventory = list;
			if (!list.sources.some(row => row.name === selected)) selected = list.sources[0]?.name ?? '';
			if (id) {
				item = list.previews.find(row => row.id === id);
				if (!item) error = 'This preview is unavailable to your account. Choose another preview or refresh.';
			} else item = undefined;
		} catch (cause) {
			error = failure(cause);
			item = undefined;
			inventory = { sources: [], previews: [] };
		} finally {
			loading = false;
		}
	}

	function focus(id: string) {
		void tick().then(() => document.getElementById(id)?.focus());
	}

	function choose(preview?: Preview) {
		if (locked) return;
		decision = undefined;
		error = '';
		item = preview;
		replaceState(preview ? '/previews?id=' + preview.id : '/previews', {});
		if (preview) void run('inspect');
		else focus('source');
	}

	function review(action: Decision) {
		decision = action;
		error = '';
		focus('decision');
	}

	async function run(action: Operation | 'create') {
		if (locked || (refreshRequired && item && action !== 'inspect')) return;
		const prior = item;
		if (action !== 'create' && !prior) return;
		if (action === 'create' && (!source || item)) return;
		busy = action;
		error = '';
		try {
			const body = action === 'create' ? { action, source: selected } : command(prior!, action, decision === action);
			decision = undefined;
			const result: Preview = await api.post(endpoint, body);
			if (controller.signal.aborted) return;
			if (!isPreview(result) || result.source !== (prior?.source ?? selected) ||
				(prior && result.id !== prior.id && !(action === 'rollback' && result.id === prior.rollback_id))) throw new Error();
			item = result;
			refreshRequired = false;
			now = Date.now();
			replaceState('/previews?id=' + result.id, {});
			inventory.previews = [result, ...inventory.previews.filter(row => row.id !== result.id)];
			if (action !== 'open' && action !== 'inspect') {
				try {
					const latest: Inventory = await api.get(endpoint, controller.signal);
					if (latest.previews.every(isPreview)) {
						inventory = latest;
						if (action === 'rollback' && result.live_id === prior?.rollback_id) {
							const restored = latest.previews.find(row => row.id === result.live_id && row.source === result.source);
							if (restored && restored.live_id === restored.id && restored.status === 'live') {
								item = restored;
								replaceState('/previews?id=' + restored.id, {});
							}
						}
					}
				} catch { /* The individual result remains authoritative for this action. */ }
			}
			focus('detail');
		} catch (cause) {
			error = failure(cause);
			refreshRequired = !!prior;
			decision = undefined;
			focus('issue');
		} finally {
			busy = undefined;
		}
	}
</script>

<svelte:head><title>Previews — Kaien</title></svelte:head>

<div class="page-content publish">
	<header>
		<div>
			<h1>Private previews</h1>
			<p class="lede">Test a revision in isolation before it reaches staging.</p>
		</div>
		<ViewSwitch />
	</header>

	<div class="toolbar">
		<label>Preview
			<select class="input" disabled={locked || !!decision} value={item?.id ?? ''} on:change={e => choose(inventory.previews.find(row => row.id === e.currentTarget.value))}>
				<option value="">New preview</option>
				{#each inventory.previews as row}
					<option value={row.id}>{row.source} · {short(row.commit)} · {stages[row.status]}</option>
				{/each}
			</select>
		</label>
		<button class="btn btn-ghost" disabled={locked || !!decision} on:click={() => load(item?.id)}>Refresh list</button>
		{#if item}<button class="btn btn-primary" disabled={locked || !!decision} on:click={() => choose()}>New preview</button>{/if}
	</div>

	{#if error}<p id="issue" tabindex="-1" role="alert" class="problem">{error}</p>{/if}
	{#if loading}
		<p role="status" class="note">Loading private previews…</p>
	{:else if !item || !allowed}
		<div class="columns">
			<section class="sheet">
				<div class="micro">01 · Source</div>
				<h2>What would you like to test?</h2>
				{#if inventory.sources.length}
					<label class="choice">Configured source
						<select id="source" disabled={locked} class="input" bind:value={selected}>
							{#each inventory.sources as row}
								<option value={row.name}>{row.name} · {row.branch}</option>
							{/each}
						</select>
					</label>
					{#if source}
						<div class="note">
							<strong>{source.name}</strong>
							<p>{source.repository} · {source.branch}</p>
							{#if source.preview_first}<p>Preview first · Check the image before requesting a staging release.</p>{/if}
						</div>
					{/if}
				{:else if !error}
					<p class="note">Ask your operator to configure a preview source on this controller. Preview sources are separate from regular deployments.</p>
				{/if}
				{#if $developer}
					<div class="note"><strong>Controller configuration</strong><p>Only configured preview aliases can supply code. The resulting image digest and full revision appear after the build.</p></div>
				{/if}
			</section>
			<aside class="sheet impact">
				<div class="micro">Private access</div>
				<h2>Build a preview</h2>
				<p>Kaien builds or reuses a temporary preview. Staging keeps serving its current release.</p>
				<dl>
					<div><dt>Access</dt><dd>Authenticated</dd></div>
					<div><dt>Lifetime</dt><dd>Controller limit</dd></div>
					<div><dt>Cost</dt><dd>Price unavailable</dd></div>
				</dl>
				<button class="action" disabled={locked || !source} on:click={() => run('create')}>{busy ? 'Preparing preview…' : labels.create}</button>
			</aside>
		</div>
	{:else}
		<div class="columns">
			<section class="sheet">
				<div class="micro">{allowed.live ? 'Staging release' : 'Private preview'}</div>
				<h2 id="detail" tabindex="-1">{item.source}</h2>
				<p>{item.repository}</p>
				<dl>
					<div><dt>Candidate</dt><dd><code>{short(item.commit)}</code></dd></div>
					<div><dt>Serving in staging</dt><dd><code>{short(item.live_commit)}</code></dd></div>
					<div><dt>Image digest</dt><dd><code>{short(item.image_digest)}</code></dd></div>
					<div><dt>Migration</dt><dd>{item.migration || 'Unassessed'}</dd></div>
				</dl>
				<Evidence {item} />
				<div class="controls">
					{#if allowed.open && !refreshRequired}
						<button class="btn btn-ghost" disabled={locked || !!decision} on:click={() => run('open')}>Open preview</button>
						{#if samplePath && item.response}<a class="btn btn-ghost" href={samplePath} rel="noreferrer" target="_blank">View response ↗</a>{/if}
					{/if}
					{#if livePath}<a class="btn btn-ghost" href={livePath} rel="noreferrer" target="_blank">Open staging ↗</a>{/if}
					<button class="btn btn-ghost" disabled={locked || !!decision} on:click={() => run('inspect')}>Refresh preview</button>
				</div>
			</section>
			<aside class="sheet impact">
				<div class="micro">{item.environment} · Private access</div>
				<h2 id="decision" tabindex="-1">{decision ? labels[decision] + '?' : allowed.expired && item.status !== 'destroyed' ? 'Expired' : stages[item.status]}</h2>
				{#if busy}
					<p role="status">{labels[busy]} in progress…</p>
				{:else if refreshRequired}
					<p>Refresh the preview before taking another action. Its state may have changed.</p>
				{:else if decision}
					<p>{prompts[decision]}</p>
					<dl>
						<div><dt>Project</dt><dd>{item.source}</dd></div>
						<div><dt>Commit</dt><dd><code>{decision === 'rollback' ? target?.commit ?? 'See recovery ID' : item.commit}</code></dd></div>
						<div><dt>Image</dt><dd><code>{decision === 'rollback' ? target?.image_digest ?? 'See recovery ID' : item.image_digest}</code></dd></div>
						{#if decision === 'approve' || decision === 'promote'}
							<div><dt>Configuration</dt><dd><code>{item.config_hash}</code></dd></div>
							<div><dt>Approval</dt><dd><code>{item.approval_id}</code></dd></div>
						{:else if decision === 'rollback'}
							<div><dt>Recovery ID</dt><dd><code>{item.rollback_id}</code></dd></div>
						{/if}
					</dl>
					<button class="action" class:danger={decision === 'destroy'} disabled={!allowed[decision]} on:click={() => decision && run(decision)}>{decision === 'approve' ? 'Confirm approval' : decision === 'promote' ? 'Confirm promotion' : decision === 'rollback' ? 'Confirm recovery' : decision === 'destroy' ? 'Confirm discard' : 'Confirm new checks'}</button>
					<button class="alternate" on:click={() => decision = undefined}>Cancel</button>
				{:else}
					{#if item.status === 'building'}
						<p>The controller is building this revision. Refresh to see the result.</p>
					{:else if allowed.live}
						{#if item.receipt?.payload?.action === 'rollback'}<p>Kaien restored the prior staging release.</p>{/if}
						<p>{allowed.passed ? 'Check the serving revision and signed record.' : 'Review the staging checks before relying on this release.'}</p>
						{#if item.rollback_reason}<p class="limit">Recovery blocked · {item.rollback_reason}</p>{/if}
					{:else if allowed.retained}
						<p>Kaien keeps this image for recovery. Review the current staging release to see whether it can be restored.</p>
					{:else if item.status === 'destroyed' || allowed.expired}
						<p>Create a new private preview to continue.</p>
					{:else if allowed.request}
						<p>Request independent approval for this exact image and configuration. Staging stays unchanged.</p>
					{:else if allowed.approve}
						<p>Review this exact request independently. An agent cannot approve its own preview or request.</p>
					{:else if allowed.promote}
						<p>Review the approved image before replacing the current staging release.</p>
					{:else if !allowed.safe}
						<p>Promotion blocked. Review the migration impact before requesting a staging release.</p>
					{:else if needsReview}
						<p>The request no longer matches the release. Refresh and verify again before requesting approval.</p>
					{:else if allowed.verify}
						<p>Check the serving route, worker round-trip and runtime identity. Failed or inconclusive checks block promotion.</p>
					{:else}
						<p>Refresh the preview or select another revision.</p>
					{/if}
					<dl>
						<div><dt>Target</dt><dd>Staging only</dd></div>
						{#if allowed.retained}
							<div><dt>Retention</dt><dd>{allowed.live ? 'Serving' : 'Recovery'}</dd></div>
						{:else if item.status !== 'destroyed'}
							<div><dt>Expires</dt><dd>{formatted(item.expires_at)}</dd></div>
						{/if}
						<div><dt>Cost</dt><dd>Price unavailable</dd></div>
					</dl>
					{#if allowed.rollback}
						<button class="action" on:click={() => review('rollback')}>Restore previous release</button>
					{:else if allowed.request}
						<button class="action" on:click={() => run('request')}>Request promotion</button>
					{:else if allowed.approve}
						<button class="action" on:click={() => review('approve')}>Approve request</button>
					{:else if allowed.promote}
						<button class="action" on:click={() => review('promote')}>Promote to staging</button>
					{/if}
					{#if allowed.verify}
						<button class={allowed.request || needsReview ? 'alternate' : 'action'} on:click={() => needsReview ? review('verify') : run('verify')}>
							{item.status === 'staged' ? 'Run checks' : 'Run checks again'}
						</button>
					{/if}
					{#if allowed.destroy}
						<button class="alternate" on:click={() => review('destroy')}>Discard preview</button>
					{/if}
				{/if}
			</aside>
		</div>
	{/if}

	{#if !item && inventory.previews.length}
		<section class="recent">
			<h2>Available previews</h2>
			{#each inventory.previews as row}
				<button disabled={locked} on:click={() => choose(row)}>
					<strong>{row.source}</strong><code>{short(row.commit)}</code><span>{stages[row.status]}</span><span aria-hidden="true">→</span>
				</button>
			{/each}
		</section>
	{/if}
</div>

<style>
	header, .toolbar, .controls { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
	header { justify-content: space-between; }
	.toolbar { margin-top: 24px; align-items: flex-end; }
	.toolbar label { flex: 1 1 260px; }
	label { display: grid; gap: 6px; min-width: 0; font-size: 13px; font-weight: 600; }
	.choice { margin-top: 22px; }
	.input, .btn { min-height: 46px; border-radius: 11px; }
	.input { width: 100%; font-size: 15px; }
	.sheet h2 { margin: 10px 0 6px; }
	.sheet h2:focus { outline: none; }
	.impact .action.danger { background: #ffe3dd; color: #842114; }
	.impact .action.danger:hover { background: #ffcfc5; }
	.limit { margin-top: 12px; font-weight: 600; }
	.controls { margin-top: 22px; }
	.recent { margin: 30px 0; }
	.recent h2 { margin-bottom: 14px; }
	.recent button { display: grid; grid-template-columns: 1fr 1fr 1fr auto; align-items: center; width: 100%; gap: 12px; text-align: left; padding: 16px; background: white; border: 1px solid var(--border); border-radius: 12px; margin: 8px 0; overflow-wrap: anywhere; }
	.recent button:hover { border-color: #83914a; }
	.recent span { font-size: 14px; }
	.recent code { color: #5a5e54; }
	@media (max-width: 480px) {
		.recent button { grid-template-columns: 1fr auto; }
		.toolbar .btn { flex: 1; }
	}
</style>
