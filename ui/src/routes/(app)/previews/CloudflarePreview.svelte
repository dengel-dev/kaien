<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	type Fixture = { name: string; sha256: string };
	type Status = {
		configured: boolean;
		worker: string;
		preview_name: string;
		preview_urls_enabled: boolean;
		preview_id: string | null;
		deployment_id: string | null;
		deployed_sha256: string | null;
		url: string | null;
		fixtures: Fixture[];
	};
	const endpoint = '/api/cloudflare-preview';
	let status: Status | undefined;
	let selected = 'v1';
	let pending: 'deploy' | 'remove' | undefined;
	let busy = false;
	let error = '';
	let refreshRequired = false;
	$: fixture = status?.fixtures?.find(row => row.name === selected);
	$: deployed = status?.fixtures?.find(row => row.sha256 === status?.deployed_sha256);

	onMount(() => { void refresh(); });

	function message(cause: unknown) {
		if (cause instanceof Error) {
			try {
				const body = JSON.parse(cause.message);
				if (typeof body.error === 'string') return body.error;
			} catch { /* Connection errors have no JSON body. */ }
		}
		return 'Cloudflare Preview request failed. Refresh its status before trying again.';
	}

	async function refresh() {
		if (busy) return;
		busy = true;
		pending = undefined;
		error = '';
		try {
			status = await api.get(endpoint);
			refreshRequired = false;
		} catch (cause) {
			error = message(cause);
			refreshRequired = true;
		} finally { busy = false; }
	}

	async function confirm() {
		if (!status?.configured || busy || refreshRequired || !pending) return;
		const snapshot = status;
		const action = pending;
		const reviewed = fixture;
		if (action === 'deploy' && (!reviewed || !snapshot.preview_urls_enabled) || action === 'remove' && !snapshot.preview_id) return;
		busy = true;
		error = '';
		pending = undefined;
		try {
			status = action === 'deploy' && reviewed
				? await api.post(endpoint, {
					variant: reviewed.name, expected_sha256: reviewed.sha256,
					expected_preview_id: snapshot.preview_id, expected_deployment_id: snapshot.deployment_id,
					confirm: true
				})
				: await api.post(`${endpoint}/remove`, { expected_preview_id: snapshot.preview_id, confirm: true });
		} catch (cause) {
			error = message(cause);
			refreshRequired = true;
		} finally { busy = false; }
	}
</script>

{#if status?.configured || error}
	<section class="sheet cloudflare">
		<div class="heading">
			<h2>Cloudflare Workers preview</h2>
			<span class="badge">Experimental</span>
		</div>
		<p>Deploy a shipped stateless test Worker using Cloudflare Previews. Preview URLs are public unless protected by Cloudflare Access.</p>
		{#if error}<p class="problem" role="alert">{error}</p>{/if}
		{#if status?.configured}
			<dl>
				<dt>Worker</dt><dd>{status.worker}</dd>
				<dt>Preview</dt><dd>{status.preview_name}</dd>
				<dt>Deployment</dt><dd>{deployed?.name ?? (status.deployment_id ? 'Unrecognized revision' : 'Not deployed')}</dd>
				{#if status.deployment_id}<dt>Deployment ID</dt><dd><code>{status.deployment_id}</code></dd>{/if}
			</dl>
			{#if !status.preview_urls_enabled}<p role="status" class="note">Enable Preview URLs on the dedicated Worker in Cloudflare, then refresh this panel.</p>{/if}
			{#if status.url}<p><a href={status.url} target="_blank" rel="noopener noreferrer">Open Cloudflare preview ↗</a></p>
			{:else if status.deployment_id && !deployed}<p class="note">The latest deployment does not match a shipped module. Review its identity before updating.</p>
			{:else if status.deployment_id}<p class="note">Cloudflare has not confirmed the expected workers.dev URL. Refresh after checking the provider settings.</p>{/if}
			<label for="worker-fixture">Test module</label>
			<select id="worker-fixture" class="input" bind:value={selected} disabled={busy || !!pending || refreshRequired || !status.preview_urls_enabled}>
				{#each status.fixtures as entry}<option value={entry.name}>{entry.name}</option>{/each}
			</select>
			{#if fixture}<p class="note">Module digest <code>{fixture.sha256}</code></p>{/if}
			{#if pending}
				<div class="note" role="group" aria-label="Confirm Cloudflare Preview action">
					<p>{pending === 'remove' ? `Permanently remove Preview ${status.preview_name} and its deployments?` : `Upload the reviewed ${fixture?.name} fixture to Preview ${status.preview_name}? The provider may charge for requests.`}</p>
					<button class="btn btn-primary" on:click={confirm} disabled={busy}>Confirm {pending === 'remove' ? 'removal' : 'deployment'}</button>
					<button class="btn btn-ghost" on:click={() => pending = undefined} disabled={busy}>Cancel</button>
				</div>
			{:else}
				<div class="controls">
					<button class="btn btn-primary" disabled={busy || refreshRequired || !fixture || !status.preview_urls_enabled} on:click={() => pending = 'deploy'}>Review deployment</button>
					{#if status.preview_id}<button class="btn btn-ghost" disabled={busy || refreshRequired} on:click={() => pending = 'remove'}>Remove preview</button>{/if}
				</div>
			{/if}
		{/if}
		<button class="btn btn-ghost" on:click={refresh} disabled={busy || !!pending}>Refresh Cloudflare status</button>
		{#if busy}<p role="status">Checking Cloudflare…</p>{/if}
	</section>
{/if}

<style>
	.cloudflare { margin-top: 24px; }
	.heading, .controls { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; }
	.badge { padding: 4px 8px; border: 1px solid var(--border); border-radius: 12px; font-size: 13px; }
	dl { display: grid; grid-template-columns: auto 1fr; gap: 8px 12px; margin: 20px 0; }
	dd { overflow-wrap: anywhere; margin: 0; }
	code { overflow-wrap: anywhere; }
	label { display: block; font-size: 14px; font-weight: 600; }
	.controls, button { margin-top: 8px; }
</style>
