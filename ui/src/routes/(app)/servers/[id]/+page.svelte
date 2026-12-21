<script lang="ts">
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';
	import { type FleetHost } from '../fleet';
	import FleetMetrics from '../FleetMetrics.svelte';

	let hosts = $state<FleetHost[]>([]);
	let history = $state<{ cpu_percent: number; recorded_at: string }[]>([]);
	let historyHost = $state('');
	let historyError = $state(false);
	let loading = $state(true);
	let error = $state('');
	let probe = $state('');
	let probing = $state(false);
	let changing = $state(false);
	let fetching = false;
	let id = $derived(page.params.id);
	let host = $derived(hosts.find((item) => item.id === id));
	let points = $derived.by(() => {
		if (historyHost !== id || history.length < 2) return '';
		const samples = history.filter((sample) => Number.isFinite(sample.cpu_percent) && sample.cpu_percent >= 0 && sample.cpu_percent <= 100 && Number.isFinite(Date.parse(sample.recorded_at)))
			.sort((a, b) => Date.parse(a.recorded_at) - Date.parse(b.recorded_at));
		if (samples.length < 2) return '';
		const first = Date.parse(samples[0].recorded_at);
		const last = Date.parse(samples[samples.length - 1].recorded_at);
		if (last <= first) return '';
		return samples.map((sample) => `${300 * (Date.parse(sample.recorded_at) - first) / (last - first)},${40 * (1 - sample.cpu_percent / 100)}`).join(' ');
	});

	async function loadHistory(target: string) {
		try {
			const result = await api.get(`/api/servers/${target}/metrics/history`);
			if (target !== id) return;
			history = result;
			historyHost = target;
			historyError = false;
		} catch {
			if (target === id) historyError = true;
		}
	}

	async function loadFleet() {
		if (fetching) return;
		fetching = true;
		try {
			const result = await api.get('/api/fleet');
			hosts = result.hosts;
			error = '';
			if (id && result.hosts.some((item: FleetHost) => item.id === id)) await loadHistory(id);
		} catch (err: any) {
			error = err.message || 'Failed to load fleet';
		} finally {
			loading = false;
			fetching = false;
		}
	}

	onMount(() => {
		void loadFleet();
		const interval = setInterval(loadFleet, 30000);
		return () => clearInterval(interval);
	});

	async function maintenance() {
		if (!host || host.local || error || changing) return;
		const target = host.id;
		const enabled = !host.maintenance;
		if (!confirm(`${enabled ? 'Enable' : 'Disable'} maintenance for ${host.name}?`)) return;
		changing = true;
		probe = '';
		try {
			const result = await api.post(`/api/servers/${target}/maintenance`, { enabled, confirm: true });
			hosts = hosts.map(item => item.id === target ? { ...item, maintenance: result.maintenance } : item);
			probe = result.maintenance ? 'Maintenance enabled' : 'Maintenance disabled';
			await loadFleet();
		} catch (err: any) {
			probe = err.message || 'Maintenance change failed';
		} finally {
			changing = false;
		}
	}

	async function ping() {
		probing = true;
		probe = '';
		try {
			const result = await api.post(`/api/servers/${id}/ping`, {});
			probe = result.identity === 'verified' ? `Verified agent in ${result.latency_ms} ms` : `Agent reachable in ${result.latency_ms} ms · ${result.identity}`;
			await loadFleet();
		} catch (err: any) {
			probe = err.message || 'Health check failed';
		} finally {
			probing = false;
		}
	}
</script>

<svelte:head><title>{host?.name || 'Host'} - Kaien</title></svelte:head>
<div class="page-header">
	<div class="header-row">
		<div><h1>{host?.name || (loading ? 'Loading...' : 'Host')}</h1><p><a href="/servers">Back to fleet</a></p></div>
		{#if host && !host.local}
			<div class="header-actions">
				<span role="status">{probe}</span>
				<button class="btn btn-ghost" onclick={maintenance} disabled={changing || !!error}>{host.maintenance ? 'Disable maintenance' : 'Enable maintenance'}</button>
				<button class="btn btn-ghost" onclick={ping} disabled={probing}>{probing ? 'Checking...' : 'Ping agent'}</button>
			</div>
		{/if}
	</div>
</div>
<div class="page-content">
	{#if error}<div class="error-banner">Fleet refresh failed: {error}. Displayed data may be outdated.</div>{/if}
	{#if loading}
		<p>Loading host...</p>
	{:else if !host}
		<p>Host unavailable or not found.</p>
	{:else}
		<div class="card panel">
			<h3>Host identity</h3>
			{#if host.maintenance && !host.local}<p>Maintenance enabled</p>{/if}
			<p>Status: <strong>{host.status.state}</strong>{#if !host.local && host.status.latency_ms != null} · {host.status.latency_ms} ms{/if}</p>
			<p>Identity: {host.identity} · Version: {host.version || 'Unknown'}</p>
			<p>Hostname: {host.hostname || 'Unknown'} · {host.local ? 'Local host' : host.agent_url || 'Agent URL unknown'}</p>
			<p>Key ID: {host.key_id || 'Unknown'}</p>
			<p>Last contact: {host.last_contact_at || 'Unknown'}</p>
			<p>Last attempt: {host.last_attempt_at || 'Unknown'}</p>
		</div>
		<FleetMetrics host={host} stale={!!error} />
		<div class="card panel">
			<h3>Recorded CPU history</h3>
			{#if historyError}<p class="muted">History refresh failed.</p>{/if}
			{#if points}
				<p class="muted">Last recorded samples · 0–100%</p>
				<svg viewBox="0 0 300 40" preserveAspectRatio="none" class="sparkline" role="img" aria-label="Recorded CPU samples over time">
					<polyline {points} fill="none" stroke="var(--primary)" stroke-width="1.5" stroke-linejoin="round" />
				</svg>
			{:else}<p class="muted">Waiting for recorded samples.</p>{/if}
		</div>
	{/if}
</div>
<style>
	.header-row { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-start; justify-content: space-between; }
	.header-row h1 { margin-bottom: 2px; }
	.header-row p { margin: 0; }
	.header-row a { color: var(--text-muted); font-size: 13px; }
	.header-actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; }
	.panel { padding: 20px; margin-bottom: 16px; }
	h3 { margin: 0 0 10px; font-size: 15px; }
	p { margin: 6px 0; font-size: 13px; }
	.muted { color: var(--text-muted); }
	.sparkline { width: 100%; height: 70px; margin-top: 12px; }
</style>
