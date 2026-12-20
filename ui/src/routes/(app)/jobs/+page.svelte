<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	type Spec = {
		name: string;
		image: string;
		command: string[];
		secrets?: string[];
		volumes?: unknown[];
		limits: { memory_mb: number; cpu_millis: number; pids: number };
		timeout_secs: number;
		network: string;
	};
	type Run = {
		id: string;
		spec: Spec;
		status: string;
		created_at: string;
		started_at: string | null;
		finished_at: string | null;
		container_id: string | null;
		exit_code: number | null;
		message: string | null;
		logs: string;
	};

	const template = JSON.stringify({
		name: 'example-job',
		image: 'REPLACE_WITH_REGISTRY_IMAGE@sha256:REPLACE_WITH_64_HEX_DIGEST',
		command: ['/usr/local/bin/python', '/app/main.py', '{"text":"Login ERROR"}'],
		secrets: [], volumes: [],
		limits: { memory_mb: 512, cpu_millis: 1000, pids: 128 },
		timeout_secs: 30, network: 'none'
	}, null, 2);

	let manifest = $state(template);
	let runs = $state<Run[]>([]);
	let selected = $state<Run | null>(null);
	let confirmed = $state(false);
	let busy = $state(false);
	let loading = $state(true);
	let error = $state('');
	let generation = 0;
	let controller: AbortController | undefined;
	let unsupported = $derived(!!selected && (!!selected.spec.secrets?.length || !!selected.spec.volumes?.length));

	function message(cause: unknown) {
		return cause instanceof Error ? cause.message : 'Request failed';
	}

	async function refresh(id = selected?.id) {
		if (controller) controller.abort();
		const request = new AbortController();
		controller = request;
		const current = ++generation;
		try {
			const list: Run[] = await api.get('/api/jobs', request.signal);
			const detail: Run | null = id ? await api.get('/api/jobs/' + encodeURIComponent(id), request.signal) : null;
			if (current !== generation) return;
			runs = list;
			selected = detail;
			if (detail?.status !== 'planned') confirmed = false;
			error = '';
		} catch (cause) {
			if (!request.signal.aborted && current === generation) {
				error = message(cause);
				confirmed = false;
			}
		} finally {
			if (current === generation) loading = false;
		}
	}

	onMount(() => {
		void refresh();
		const timer = setInterval(() => {
			if (!busy && !loading && runs.some(run => ['starting', 'running', 'stopping'].includes(run.status))) {
				void refresh();
			}
		}, 5000);
		return () => { clearInterval(timer); generation++; controller?.abort(); };
	});

	function choose(id: string) {
		if (busy) return;
		selected = null;
		confirmed = false;
		void refresh(id);
	}

	async function act(action: 'plan' | 'start' | 'stop') {
		if (busy) return;
		const run = selected;
		if (action === 'start' && (!run || run.status !== 'planned' || !confirmed || unsupported)) return;
		if (action === 'stop' && run?.status !== 'running') return;
		busy = true;
		generation++;
		controller?.abort();
		error = '';
		try {
			const result: Run = action === 'plan'
				? await api.post('/api/jobs', JSON.parse(manifest))
				: await api.post('/api/jobs/' + encodeURIComponent(run!.id) + '/' + action, action === 'start' ? { confirm: true } : {});
			selected = result;
			confirmed = false;
			await refresh(result.id);
		} catch (cause) {
			error = message(cause);
			confirmed = false;
		} finally {
			busy = false;
			loading = false;
		}
	}
</script>

<svelte:head><title>Jobs - Kaien</title></svelte:head>

<div class="page-header">
	<h1>Jobs</h1>
	<p>Plan, review and run one-shot container jobs.</p>
</div>

<div class="page-content">
	{#if error}
		<div class="error-banner" role="alert">{error}</div>
	{/if}
	<div class="job-workspace">
		<div class="overview">
			<section class="card panel">
				<h2>Create a plan</h2>
				<p>Paste a complete job manifest with a reviewed image digest. Creating a plan does not start it.</p>
				<form onsubmit={(event) => { event.preventDefault(); void act('plan'); }}>
					<label for="manifest">Job manifest (JSON)</label>
					<textarea id="manifest" class="input" bind:value={manifest} rows="13" spellcheck="false" required></textarea>
					<p>Keep credentials out of the manifest. Secret and volume requests are currently unsupported.</p>
					<button class="btn btn-primary" type="submit" disabled={busy}>Create plan</button>
				</form>
			</section>

			<section class="card panel">
				<div class="heading">
					<h2>Recent runs</h2>
					<button class="btn btn-ghost" disabled={busy} onclick={() => void refresh()}>Refresh</button>
				</div>
				{#if loading}
					<p>Loading...</p>
				{:else if runs.length === 0}
					<p>No runs yet.</p>
				{:else}
					<ul>
						{#each runs as run (run.id)}
							<li>
								<button class="run" class:active={selected?.id === run.id} disabled={busy} onclick={() => choose(run.id)}>
									<strong>{run.spec.name}</strong>
									<span>{run.status} · {new Date(run.created_at).toLocaleString()}</span>
								</button>
							</li>
						{/each}
					</ul>
				{/if}
			</section>
		</div>
		<section class="card panel">
			<h2>Run details</h2>
			{#if selected}
				<p role="status">{selected.spec.name} · {selected.status}</p>
				<p class="mono">{selected.id}</p>
				<h3>Exact plan</h3>
				<pre>{JSON.stringify(selected.spec, null, 2)}</pre>
				{#if unsupported}
					<p class="warning" role="note">This runner does not support secret or volume requests. Create a new plan without them to start.</p>
				{/if}
				{#if selected.status === 'planned'}
					<label class="confirm">
						<input type="checkbox" bind:checked={confirmed} disabled={busy || unsupported} />
						I reviewed this exact plan.
					</label>
					<button class="btn btn-primary" disabled={busy || !confirmed || unsupported} onclick={() => void act('start')}>Start job</button>
				{:else if selected.status === 'running'}
					<button class="btn btn-ghost" disabled={busy} onclick={() => void act('stop')}>Stop job</button>
				{/if}
				{#if selected.started_at}<p>Started {new Date(selected.started_at).toLocaleString()}</p>{/if}
				{#if selected.finished_at}<p>Finished {new Date(selected.finished_at).toLocaleString()}</p>{/if}
				{#if selected.exit_code !== null}<p>Exit code: {selected.exit_code}</p>{/if}
				{#if selected.container_id}<p class="mono">Container: {selected.container_id}</p>{/if}
				{#if selected.message}<p>{selected.message}</p>{/if}
				<h3>Logs</h3>
				<pre>{selected.logs || 'No logs available.'}</pre>
			{:else}
				<p>Select a run to review its plan and evidence.</p>
			{/if}
		</section>
	</div>
</div>

<style>
	.panel { padding: 20px; margin-bottom: 20px; min-width: 0; }
	h2 { font-size: 17px; margin: 0 0 10px; }
	h3 { font-size: 14px; margin: 18px 0 8px; }
	p { color: var(--text-muted); font-size: 13px; overflow-wrap: anywhere; }
	form { display: grid; gap: 10px; }
	label { font-size: 13px; font-weight: 500; }
	textarea { width: 100%; font-family: var(--font-mono); resize: vertical; }
	form button { justify-self: start; }
	.job-workspace { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 20px; align-items: start; }
	.overview { min-width: 0; }
	.heading { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
	ul { list-style: none; padding: 0; margin: 0; }
	.run { width: 100%; display: grid; gap: 4px; padding: 10px; text-align: left; color: var(--text); border: 1px solid var(--border); background: transparent; border-radius: 4px; margin: 4px 0; cursor: pointer; }
	.run.active { border-color: var(--accent); background: var(--bg); }
	.run span { font-size: 12px; color: var(--text-muted); }
	pre { white-space: pre-wrap; overflow-wrap: anywhere; font: 12px var(--font-mono); background: var(--bg); padding: 12px; border-radius: 4px; max-height: 360px; overflow: auto; }
	.mono { font-family: var(--font-mono); }
	.confirm { display: flex; align-items: center; gap: 8px; margin: 14px 0; }
	.warning { color: var(--danger); }
	@media (max-width: 950px) { .job-workspace { grid-template-columns: 1fr; gap: 0; } }
</style>
