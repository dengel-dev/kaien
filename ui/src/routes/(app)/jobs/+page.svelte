<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';
	import JobPlacement from '#lib/components/JobPlacement.svelte';

	type Spec = {
		name: string;
		image: string;
		command: string[];
		secrets?: string[];
		volumes?: { name: string; mount_path: string; read_only?: boolean }[];
		limits: { memory_mb: number; cpu_millis: number; pids: number };
		timeout_secs: number;
		network: string;
		placement?: { server_id: string; agent_key: string } | null;
	};
	type Run = {
		id: string;
		spec: Spec;
		status: string;
		created_at: string;
		started_at: string | null;
		finished_at: string | null;
		container_id: string | null;
		last_observed_at?: string | null;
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
	let secretNames = $state<string[]>([]);
	let secretReady = $state(false);
	let secretBusy = $state(false);
	let secretError = $state('');
	let secretName = $state('');
	let secretValue = $state('');
	let jobName = $derived(selected?.spec.name ?? '');
	let missing = $derived((selected?.spec.secrets ?? []).filter(name => !secretNames.includes(name)));
	let secretsBlocked = $derived(!!selected?.spec.secrets?.length && (!secretReady || !!missing.length));

	$effect(() => {
		const name = jobName;
		const request = new AbortController();
		secretNames = [];
		secretReady = false;
		secretError = '';
		secretName = '';
		secretValue = '';
		if (name) void loadSecrets(name, request.signal);
		return () => request.abort();
	});

	async function loadSecrets(name: string, signal?: AbortSignal) {
		try {
			const names: string[] = await api.get('/api/job-secrets/' + encodeURIComponent(name), signal);
			if (jobName !== name || signal?.aborted) return;
			secretNames = names;
			secretReady = true;
		} catch {
			if (jobName === name && !signal?.aborted) {
				secretReady = false;
				secretError = 'Could not load secret names.';
			}
		}
	}

	async function saveSecret() {
		const job = jobName;
		const name = secretName;
		const value = secretValue;
		secretValue = '';
		if (!job || !/^[A-Za-z_][A-Za-z0-9_]{0,127}$/.test(name) || !value || secretBusy) return;
		secretBusy = true;
		secretError = '';
		try {
			await api.post('/api/job-secrets/' + encodeURIComponent(job) + '/' + encodeURIComponent(name), { value });
			if (jobName === job) { secretName = ''; await loadSecrets(job); }
		} catch {
			if (jobName === job) secretError = 'Could not save the secret.';
		} finally { secretBusy = false; }
	}

	async function deleteSecret(name: string) {
		const job = jobName;
		if (!job || secretBusy) return;
		secretBusy = true;
		secretError = '';
		try {
			await api.delete('/api/job-secrets/' + encodeURIComponent(job) + '/' + encodeURIComponent(name));
			if (jobName === job) await loadSecrets(job);
		} catch {
			if (jobName === job) secretError = 'Could not delete the secret.';
		} finally { secretBusy = false; }
	}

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
			if (!busy && !loading && runs.some(run => ['starting', 'running', 'stopping', 'unknown'].includes(run.status))) {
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

	function canStop(item: Run) {
		return item.status === 'running' || (!!item.spec.placement && ['starting', 'unknown'].includes(item.status));
	}

	async function act(action: 'plan' | 'start' | 'stop') {
		if (busy) return;
		const run = selected;
		if (action === 'start' && (!run || run.status !== 'planned' || !confirmed || secretsBlocked || secretBusy)) return;
		if (action === 'stop' && (!run || !canStop(run))) return;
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
	<nav aria-label="Job management"><a href="/jobs/schedules">Schedules</a> · <a href="/jobs/workers">Workers</a></nav>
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
					<p>Keep credentials out of the manifest. Local jobs can request named secrets and volumes. Remote jobs must omit both.</p>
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
									{#if run.spec.placement}<span>Remote host: {run.spec.placement.server_id}</span>{/if}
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
				<JobPlacement placement={selected.spec.placement} />
				{#if selected.status === 'unknown'}
					<p class="warning" role="status">Contact lost. The job may still be running. Kaien will check the same host without starting another copy.</p>
				{/if}
				{#if selected.status === 'stopping' && selected.spec.placement}
					<p role="status">Waiting for the reviewed host to confirm the stop. Replacement stays blocked.</p>
				{/if}
				{#if selected.last_observed_at}<p>Last observed {new Date(selected.last_observed_at).toLocaleString()}</p>{/if}
				<h3>Exact plan</h3>
				<pre>{JSON.stringify(selected.spec, null, 2)}</pre>
				<h3>Granted secrets</h3>
				{#if selected.spec.secrets?.length}
					<ul>{#each selected.spec.secrets as name}<li>{name}</li>{/each}</ul>
				{:else}<p>No secrets requested.</p>{/if}
				<h3>Named volumes</h3>
				{#if selected.spec.volumes?.length}
					<ul>
						{#each selected.spec.volumes as volume}
							<li>{volume.name} → {volume.mount_path} ({volume.read_only ? 'read only' : 'read/write'})</li>
						{/each}
					</ul>
					<p>Volumes persist between runs. For write mounts, the image target directory must be writable by UID/GID 65534.</p>
				{:else}<p>No volumes requested.</p>{/if}
				{#if selected.status === 'planned'}
					<h3>Secrets for {selected.spec.name}</h3>
					{#if secretError}<p class="warning" role="alert">{secretError}</p>{/if}
					{#if !secretReady}<p>Secret names are unavailable until loaded.</p>{/if}
					<ul>
						{#each secretNames as name}
							<li class="secret-row">
								<span>{name}</span>
								<button class="btn btn-ghost" disabled={secretBusy || busy} onclick={() => void deleteSecret(name)}>Delete</button>
							</li>
						{/each}
					</ul>
					<form onsubmit={(event) => { event.preventDefault(); void saveSecret(); }}>
						<label for="secret-name">Secret name</label>
						<input class="input" id="secret-name" bind:value={secretName} pattern="[A-Za-z_][A-Za-z0-9_]*" maxlength="128" required autocomplete="off" />
						<label for="secret-value">New value</label>
						<input class="input" id="secret-value" type="password" bind:value={secretValue} autocomplete="new-password" required />
						<button class="btn btn-ghost" type="submit" disabled={secretBusy || busy}>Save secret</button>
					</form>
					{#if missing.length && secretReady}
						<p class="warning">Set the required secrets before starting: {missing.join(', ')}.</p>
					{/if}
				{/if}
				{#if selected.status === 'planned'}
					<label class="confirm">
						<input type="checkbox" bind:checked={confirmed} disabled={busy || secretsBlocked || secretBusy} />
						I reviewed this exact plan{selected.spec.placement ? ' and remote host and agent key' : ''}.
					</label>
					<button class="btn btn-primary" disabled={busy || !confirmed || secretsBlocked || secretBusy} onclick={() => void act('start')}>Start job</button>
				{:else if canStop(selected)}
					<button class="btn btn-ghost" disabled={busy} onclick={() => void act('stop')}>{selected.spec.placement ? 'Request stop on reviewed host' : 'Stop job'}</button>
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
	.secret-row { display: flex; align-items: center; justify-content: space-between; gap: 8px; }
	.warning { color: var(--danger); }
	@media (max-width: 950px) { .job-workspace { grid-template-columns: 1fr; gap: 0; } }
</style>
