<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	const labels = {
		disconnected: 'Disconnected', enrolled: 'Enrolled', online: 'Online', unreachable: 'Unreachable', denied: 'Denied'
	};
	type Connection = {
		state: keyof typeof labels;
		app_id?: string;
		node_id?: string;
		last_seen?: string;
		operation_id?: string;
		commit?: string;
		image_digest?: string;
		artifact_digest?: string;
		verified?: boolean;
	};
	let status: Connection | undefined;
	let loading = true;
	const controller = new AbortController();

	onMount(() => {
		void refresh();
		return () => controller.abort();
	});

	async function refresh() {
		loading = true;
		try {
			const result = await api.get('/api/projects/connection', controller.signal);
			status = Object.hasOwn(labels, result.state) ? result : undefined;
		} catch {
			status = undefined;
		} finally {
			loading = false;
		}
	}
</script>

<section class="card panel-card">
	<header>
		<h2>Dengel connection</h2>
		<button class="btn btn-ghost" on:click={refresh} disabled={loading}>Refresh status</button>
	</header>
	<div aria-live="polite">
		{#if loading}
			<p>Checking connection…</p>
		{:else if status}
			<span class="badge" class:badge-running={status.state === 'online'}>{labels[status.state]}</span>
			{#if status.state === 'disconnected'}
				<p>This controller runs independently of Dengel.</p>
			{/if}
			<dl>
				{#if status.node_id}<dt>Node</dt><dd>{status.node_id}</dd>{/if}
				{#if status.last_seen}<dt>Last seen</dt><dd>{status.last_seen}</dd>{/if}
				{#if status.app_id}<dt>Application</dt><dd>{status.app_id}</dd>{/if}
				{#if status.operation_id}<dt>Operation</dt><dd>{status.operation_id}</dd>{/if}
				{#if status.commit}<dt>Commit</dt><dd>{status.commit}</dd>{/if}
				{#if status.image_digest}<dt>Image digest</dt><dd>{status.image_digest}</dd>{/if}
				{#if status.artifact_digest}<dt>Artifact digest</dt><dd>{status.artifact_digest}</dd>{/if}
				{#if typeof status.verified === 'boolean'}<dt>Verification</dt><dd>{status.verified ? 'Verified' : 'Unverified'}</dd>{/if}
			</dl>
			{#if status.app_id && /^[a-zA-Z0-9_-]+$/.test(status.app_id)}
				<a class="btn btn-ghost" href="/apps/{status.app_id}/deployments">Deployment history</a>
				<a class="btn btn-ghost" href="/apps/{status.app_id}/deployments#receipts-heading">Receipts</a>
			{/if}
		{:else}
			<p role="alert">Could not read the connection status.</p>
		{/if}
	</div>
</section>

<style>
	section { margin: 24px 0; font-size: 13px; }
	header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; margin-bottom: 12px; }
	h2 { font-size: 16px; margin: 0; }
	dl { display: grid; grid-template-columns: auto 1fr; gap: 8px 14px; }
	dt, p { color: var(--text-muted); }
	dd { margin: 0; overflow-wrap: anywhere; font-family: var(--font-mono); }
</style>
