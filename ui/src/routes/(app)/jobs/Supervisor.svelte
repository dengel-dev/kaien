<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { api } from '#lib/api.ts';
	import JobPlacement from '#lib/components/JobPlacement.svelte';

	let { kind }: { kind: 'schedules' | 'workers' } = $props();
	type RecordItem = {
		id: string; spec: Record<string, unknown> & { name?: string; job: { name: string; placement?: { server_id: string; agent_key: string } | null } };
		enabled: boolean; generation?: number; previous_spec?: unknown;
		current_run_id?: string | null; last_run_id?: string | null; restart_count?: number; last_heartbeat_at?: string | null;
		last_error?: string | null; next_run_at?: string | null; last_run_at?: string | null;
		last_job_run_id?: string | null; last_outcome?: string | null; pending_due?: string | null;
	};
	const job = {
		name: 'example-job', image: 'REPLACE_WITH_REGISTRY_IMAGE@sha256:REPLACE_WITH_64_HEX_DIGEST',
		command: ['/app/run'], secrets: [], volumes: [],
		limits: { memory_mb: 512, cpu_millis: 1000, pids: 128 }, timeout_secs: 30, network: 'none'
	};
	let manifest = $state(JSON.stringify(untrack(() => kind) === 'schedules'
		? { name: 'example-schedule', job, cadence: { kind: 'interval', seconds: 3600 }, missed: 'skip', overlap: 'skip', retry_limit: 0, retry_backoff_secs: 60 }
		: { job, restart_limit: 1, restart_backoff_secs: 30 }, null, 2));
	let items = $state<RecordItem[]>([]);
	let selectedId = $state<string | null>(null);
	let selected = $derived(items.find(item => item.id === selectedId) ?? null);
	let confirmed = $state(false);
	let busy = $state(false);
	let error = $state('');
	let loading = $state(true);
	let edit = $state(false);
	let replacement = $state('');
	let runId = $state<string | null>(null);
	let run = $state<{ spec: RecordItem["spec"]["job"]; status: string; logs: string; message?: string; exit_code?: number; last_observed_at?: string | null } | null>(null);
	let mounted = false;
	let serial = 0;
	const endpoint = () => '/api/job-' + kind;
	const title = () => kind === 'schedules' ? 'Schedules' : 'Workers';
	const date = (value?: string | null) => value ? new Date(value).toLocaleString() : 'None';
	const name = (item: RecordItem) => item.spec.name ?? item.spec.job.name;
	const message = (e: unknown) => e instanceof Error ? e.message : 'Request failed';

	async function refresh() {
		const seq = ++serial;
		try {
			const list: RecordItem[] = await api.get(endpoint());
			if (seq !== serial || !mounted) return;
			const old = selected?.generation;
			items = list;
			if (old !== selected?.generation) { confirmed = false; edit = false; }
			if (runId) {
				const detail = await api.get('/api/jobs/' + encodeURIComponent(runId));
				if (seq === serial && mounted) run = detail;
			}
		} catch (e) { if (seq === serial && mounted) error = message(e); }
		finally { if (seq === serial) loading = false; }
	}
	onMount(() => {
		mounted = true;
		void refresh();
		const timer = setInterval(() => { if (!busy) void refresh(); }, 5000);
		return () => { mounted = false; serial++; clearInterval(timer); };
	});
	function choose(id: string) {
		selectedId = id; confirmed = false; edit = false; runId = null; run = null; error = '';
	}
	async function perform(action: 'plan' | 'enable' | 'pause' | 'update' | 'rollback') {
		if (busy || (action !== 'plan' && !selected)) return;
		if (['enable', 'update', 'rollback'].includes(action) && !confirmed) return;
		const item = selected;
		busy = true; serial++; error = '';
		try {
			let result: RecordItem;
			if (action === 'plan') result = await api.post(endpoint(), JSON.parse(manifest));
			else {
				const path = endpoint() + '/' + encodeURIComponent(item!.id);
				const generation = kind === 'workers' ? { expected_generation: item!.generation } : {};
				if (action === 'enable' || action === 'pause') {
					result = await api.post(path + '/enable', { enabled: action === 'enable', confirm: confirmed, ...generation });
				} else if (action === 'update') {
					result = await api.post(path + '/update', { spec: JSON.parse(replacement), confirm: true, ...generation });
				} else result = await api.post(path + '/rollback', { confirm: true, ...generation });
			}
			choose(result.id);
			await refresh();
		} catch (e) { error = message(e); confirmed = false; }
		finally { busy = false; loading = false; }
	}
	async function showRun(id: string) {
		runId = id; run = null; error = '';
		try {
			const detail = await api.get('/api/jobs/' + encodeURIComponent(id));
			if (runId === id) run = detail;
		} catch (e) { error = message(e); }
	}
</script>

<svelte:head><title>{title()} - Kaien</title></svelte:head>
<div class="page-header">
	<h1>{title()}</h1>
	<p>{kind === 'schedules' ? 'Plan and control recurring jobs.' : 'Plan and supervise persistent queue workers.'}</p>
</div>
<div class="page-content">
	<p><a href="/jobs">One-shot jobs and scoped secrets</a></p>
	{#if error}<div class="error-banner" role="alert">{error}</div>{/if}
	<div class="workspace">
		<div>
			<section class="card panel">
				<h2>Create a plan</h2>
				<p>Creating a plan leaves it disabled. Use a reviewed image digest and keep credentials out of JSON.</p>
				<form onsubmit={(e) => { e.preventDefault(); void perform('plan'); }}>
					<label for="manifest">Specification (JSON)</label>
					<textarea id="manifest" class="input" bind:value={manifest} rows="12" spellcheck="false" required></textarea>
					<button class="btn btn-primary" disabled={busy}>Create plan</button>
				</form>
			</section>
			<section class="card panel">
				<div class="heading"><h2>Plans</h2><button class="btn btn-ghost" disabled={busy} onclick={() => void refresh()}>Refresh</button></div>
				{#if loading}<p>Loading...</p>
				{:else if !items.length}<p>No plans yet.</p>
				{:else}
					{#each items as item (item.id)}
						<button class="item" class:active={selectedId === item.id} disabled={busy} onclick={() => choose(item.id)}>
							<strong>{name(item)}</strong><span>Desired {item.enabled ? 'enabled' : 'disabled'}</span>
						</button>
					{/each}
				{/if}
			</section>
		</div>
		<section class="card panel">
			<h2>Review and control</h2>
			{#if selected}
				<p>{name(selected)} · Desired {selected.enabled ? 'enabled' : 'disabled'}</p>
				<JobPlacement placement={selected.spec.job.placement} />
				{#if kind === 'workers'}
					<p>Generation {selected.generation} · Restarts {selected.restart_count ?? 0}</p>
					<p>Last container observation {date(selected.last_heartbeat_at)}</p>
					{#if selected.last_error}<p role="status">Last error: {selected.last_error}</p>{/if}
					<p>Desired state and observation time do not establish application health.</p>
				{:else}
					<p>Next due {date(selected.next_run_at)}</p>
					<p>Last due {date(selected.last_run_at)} · Outcome {selected.last_outcome ?? 'None'}</p>
					{#if selected.pending_due}<p>Pending {date(selected.pending_due)}</p>{/if}
				{/if}
				{#if selected.current_run_id || selected.last_run_id || selected.last_job_run_id}
					<button class="btn btn-ghost" onclick={() => void showRun((selected!.current_run_id ?? selected!.last_run_id ?? selected!.last_job_run_id)!)}>Inspect run</button>
				{/if}
				<h3>Exact specification</h3>
				<pre>{JSON.stringify(selected.spec, null, 2)}</pre>
				{#if kind === 'workers'}
					{#if selected.previous_spec}
						<h3>Rollback specification</h3>
						<pre>{JSON.stringify(selected.previous_spec, null, 2)}</pre>
					{/if}
					<button class="btn btn-ghost" disabled={busy} onclick={() => {
						edit = !edit; confirmed = false; replacement = JSON.stringify(selected!.spec, null, 2);
					}}>{edit ? 'Cancel edit' : 'Prepare replacement'}</button>
					{#if edit}
						<label for="replacement">Replacement specification</label>
						<textarea id="replacement" class="input" bind:value={replacement} oninput={() => confirmed = false} rows="12" spellcheck="false"></textarea>
					{/if}
				{/if}
				<label class="confirm"><input type="checkbox" bind:checked={confirmed} disabled={busy} /> I reviewed the exact specification and requested action{selected.spec.job.placement ? ', including the remote host and agent key' : ''}.</label>
				{#if selected.enabled}
					<button class="btn btn-ghost" disabled={busy} onclick={() => void perform('pause')}>Pause / stop</button>
				{:else}
					<button class="btn btn-primary" disabled={busy || !confirmed || edit} onclick={() => void perform('enable')}>Enable</button>
				{/if}
				{#if kind === 'workers'}
					{#if edit}<button class="btn btn-primary" disabled={busy || !confirmed} onclick={() => void perform('update')}>Replace specification</button>{/if}
					{#if selected.previous_spec && !edit}<button class="btn btn-ghost" disabled={busy || !confirmed} onclick={() => void perform('rollback')}>Roll back to previous specification</button>{/if}
				{/if}
			{:else}<p>Select a plan to review it.</p>{/if}
			{#if runId}
				<h3>Run evidence</h3><p class="mono">{runId}</p>
				{#if run}
					<JobPlacement placement={run.spec.placement} />
					<p>Status {run.status} · Exit {run.exit_code ?? 'None'}</p>
					{#if run.status === 'unknown'}<p role="status">Remote run status is unknown. The agent may be disconnected. No retry is scheduled while the outcome is unknown.</p>{/if}
					{#if run.last_observed_at}<p>Last observed {date(run.last_observed_at)}</p>{/if}
					{#if run.message}<p>{run.message}</p>{/if}
					<pre>{run.logs || 'No logs available.'}</pre>
				{:else}<p>Loading run...</p>{/if}
			{/if}
		</section>
	</div>
</div>

<style>
	.panel { padding: 20px; margin-bottom: 20px; min-width: 0; }
	.workspace { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 20px; align-items: start; }
	h2 { font-size: 17px; margin: 0 0 10px; }
	h3 { font-size: 14px; margin: 18px 0 8px; }
	p, span { color: var(--text-muted); font-size: 13px; overflow-wrap: anywhere; }
	form { display: grid; gap: 10px; }
	form button { justify-self: start; }
	label { font-size: 13px; }
	textarea { width: 100%; font-family: var(--font-mono); resize: vertical; }
	.heading { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
	.item { width: 100%; display: grid; gap: 4px; padding: 10px; text-align: left; color: var(--text); border: 1px solid var(--border); background: transparent; border-radius: 4px; margin: 4px 0; cursor: pointer; }
	.item.active { border-color: var(--accent); background: var(--bg); }
	pre { white-space: pre-wrap; overflow-wrap: anywhere; font: 12px var(--font-mono); background: var(--bg); padding: 12px; border-radius: 4px; max-height: 360px; overflow: auto; }
	.mono { font-family: var(--font-mono); }
	.confirm { display: flex; align-items: center; gap: 8px; margin: 14px 0; }
	@media (max-width: 950px) { .workspace { grid-template-columns: 1fr; gap: 0; } }
</style>
