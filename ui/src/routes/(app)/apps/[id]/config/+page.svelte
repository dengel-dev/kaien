<script lang="ts">
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	let configText = '';
	let loading = true;
	let error = '';
	let copied = false;

	let domain = '';
	let port = 3000;
	let healthPath = '';
	let autoDeploy = false;
	let saving = false;
	let saved = false;

	$: id = page.params.id;

	onMount(async () => {
		try {
			const path = `/api/apps/${id}`;
			const [app, yaml] = await Promise.all([api.get(path), api.get(`${path}/config?redact_env=true`)]);
			domain = app.domain;
			port = app.port;
			healthPath = app.health_check?.path ?? '';
			autoDeploy = app.auto_deploy;
			configText = yaml;
		} catch (err: any) {
			error = err.message || 'Failed to load config';
		} finally {
			loading = false;
		}
	});

	async function saveRouting(event: SubmitEvent) {
		event.preventDefault();
		saving = true;
		saved = false;
		error = '';
		try {
			const path = `/api/apps/${id}`;
			await api.patch(`${path}/routing`, {
				domain,
				port,
				health_check_path: healthPath || null,
				auto_deploy: autoDeploy,
			});
			configText = await api.get(`${path}/config?redact_env=true`);
			saved = true;
		} catch (cause) {
			error = String(cause);
		} finally {
			saving = false;
		}
	}

	function copyToClipboard() {
		navigator.clipboard.writeText(configText);
		copied = true;
		setTimeout(() => (copied = false), 2000);
	}
</script>

<svelte:head><title>App Config — Kaien</title></svelte:head>

<div class="page-header">
	<div class="header-row">
		<div>
			<h1>kaien.yaml</h1>
			<p>
				<a href="/apps/{id}">← Back to App</a>
			</p>
		</div>
		<div class="header-actions">
			<button class="btn btn-primary" onclick={copyToClipboard} disabled={!configText}>
				{copied ? 'Copied!' : 'Copy to Clipboard'}
			</button>
		</div>
	</div>
</div>

<div class="page-content">
	{#if error}
		<div class="error-banner">{error}</div>
	{/if}

	{#if configText}
		<form class="card routing-form" onsubmit={saveRouting}>
			<h2>Routing</h2>
			<label>Domains <input class="input" bind:value={domain} required /></label>
			<label>Container port <input class="input" type="number" bind:value={port} min="1" max="65535" required /></label>
			<label>Health check path <input class="input" bind:value={healthPath} placeholder="/healthz" /></label>
			<label class="checkbox"><input type="checkbox" bind:checked={autoDeploy} /> Deploy from webhooks</label>
			<button class="btn btn-primary" type="submit" disabled={saving}>Save routing</button>
			{#if saved}<p role="status">Routing saved.</p>{/if}
		</form>
	{/if}

	<div class="card" style="padding: 0;">
		{#if loading}
			<p style="padding: 20px; color: var(--text-muted);">Loading config...</p>
		{:else if configText}
			<pre class="yaml-block"><code>{configText}</code></pre>
		{/if}
	</div>
</div>

<style>
	.routing-form { display: grid; gap: 12px; margin-bottom: 16px; }
	.routing-form label { display: grid; gap: 4px; }
	.routing-form .checkbox { display: flex; align-items: center; }
	.routing-form button { justify-self: start; }
	.header-row { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-start; justify-content: space-between; }
	.header-row h1 { margin-bottom: 2px; }
	.header-row p { margin: 0; }
	.header-row a { color: var(--text-muted); font-size: 13px; text-decoration: none; }
	.header-row a:hover { color: var(--text); }
	.header-actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding-top: 4px; }

	
	.yaml-block {
		margin: 0;
		padding: 24px;
		background: #1e1e1e;
		color: #d4d4d4;
		border-radius: var(--radius);
		overflow-x: auto;
		font-family: var(--font-mono);
		font-size: 13px;
		line-height: 1.6;
	}
</style>
