<script lang="ts">
	import ServiceControls from './ServiceControls.svelte';
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	type Service = { id: string; name: string; template: { type: string; version?: string; tag?: string } };
	let services: Service[] = [];
	let proxy: {
		available: boolean; workers: number; requests: number; upstream_reused: number;
		upstream_connections: number; mean_upstream_header_ms: number | null;
		cache_hits: number; cache_misses: number; proxy_errors: number; responses_5xx: number;
		keepalive_pool: number; idle_timeout_seconds: number | null; cache_assets: number;
		upstream_responses: number;
	} | undefined;
	let routes: Record<string, string> = {};
	let name = '';
	let kind = 'Postgres';
	let version = '';
	let error = '';
	let report = '';
	let busy = true;

	async function refresh(action?: () => Promise<void>) {
		error = '';
		busy = true;
		try {
			await action?.();
			services = await api.get('/api/services');
			({ routes, proxy } = await api.get('/api/system/routes'));
		} catch (err: any) {
			error = err.message || 'Failed to load registrations or routes';
		} finally {
			busy = false;
		}
	}

	onMount(() => { void refresh(); });

	function register() {
		return refresh(async () => {
			await api.post('/api/services', { name: name.trim(), template: { type: kind, version: version.trim() } });
			name = '';
			version = '';
		});
	}

	function remove(service: Service) {
		if (confirm(`Remove the registration for ${service.name}?`)) {
			return refresh(() => api.delete(`/api/services/${service.id}`));
		}
	}

	function reload() {
		if (!confirm('Re-register routes for all running apps?')) return;
		report = '';
		return refresh(async () => {
			const result = await api.post('/api/system/routes/reload', {});
			report = `${result.registered.length} registered, ${result.unresolved.length} unresolved. `
				+ result.unresolved.map((item: any) => `${item.app}: ${item.error}`).join(', ');
		});
	}
</script>

<section class="card panel-card">
	<h2>Services</h2>
	<p>Register PostgreSQL 16.x or Valkey 8.x.y with an exact version, then open Manage to provision it. Other templates are registration only.</p>
	{#if error}<p role="alert">{error}</p>{/if}
	{#each services as service (service.id)}
		<div class="row">
			<strong>{service.name}</strong>
			<span>{service.template.type} {service.template.version || service.template.tag}</span>
			<button class="btn btn-ghost" disabled={busy} on:click={() => remove(service)}>Remove</button>
			{#if ['Postgres','Valkey'].includes(service.template.type)}
				<ServiceControls id={service.id} name={service.name} reload={() => refresh()} />
			{/if}
		</div>
	{/each}
	<form on:submit|preventDefault={register}>
		<input class="input" aria-label="Service name" placeholder="Service name" required bind:value={name} />
		<select class="input" aria-label="Template" bind:value={kind}>
			{#each ['Postgres', 'Valkey', 'Redis', 'SurrealDB', 'Minio'] as type}<option>{type}</option>{/each}
		</select>
		<input class="input" aria-label="Version" placeholder="Version" required bind:value={version} />
		<button class="btn btn-primary" disabled={busy || !name.trim() || !version.trim()}>Register service</button>
	</form>
</section>
<section class="card panel-card">
	<h2>Live routes</h2>
	{#if proxy?.available}
		<h3>Pingora since startup</h3>
		<p>{proxy.requests} requests · {proxy.responses_5xx} server errors (5xx) · {proxy.proxy_errors} proxy errors</p>
		<p>Mean time to upstream headers {proxy.mean_upstream_header_ms == null ? 'unavailable' : proxy.mean_upstream_header_ms + ' ms'} across {proxy.upstream_responses} responses</p>
		<p>Reused {proxy.upstream_reused} of {proxy.upstream_connections} upstream connections</p>
		<p>{proxy.cache_assets} configured assets · {proxy.cache_hits} cache hits · {proxy.cache_misses} misses</p>
		<p>{proxy.workers} workers · Pool size {proxy.keepalive_pool} · Idle timeout {proxy.idle_timeout_seconds == null ? 'default' : proxy.idle_timeout_seconds + ' s'}</p>
	{:else if !busy && !error}
		<p>Proxy metrics unavailable.</p>
	{/if}
	{#each Object.entries(routes) as [domain, upstream]}
		<div class="row"><strong>{domain}</strong><code>{upstream}</code></div>
	{:else}
		{#if !busy && !error}<p>No active routes.</p>{/if}
	{/each}
	<p role="status">{report}</p>
	<button class="btn btn-ghost" disabled={busy} on:click={() => refresh()}>Refresh</button>
	<button class="btn btn-ghost" disabled={busy} on:click={reload}>Reload routes</button>
</section>

<style>
	section { margin-top: 24px; font-size: 13px; }
	h2 { font-size: 16px; }
	p { color: var(--text-muted); margin: 10px 0; }
	[role="alert"] { color: var(--danger); }
	.row, form { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; padding: 10px 0; }
	.row { border-bottom: 1px solid var(--border); overflow-wrap: anywhere; }
	.row strong, .input { flex: 1 1 120px; min-width: 0; }
</style>
