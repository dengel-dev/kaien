<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';
	import { type FleetHost, age, measurement } from './fleet';

	let hosts: FleetHost[] = [];
	let loading = true;
	let newServerName = '';
	let newServerUrl = '';
	let newServerToken = '';
	let adding = false;
	let error = '';
	let loadError = '';
	let fetching = false;

	async function loadFleet() {
		if (fetching) return;
		fetching = true;
		try {
			const result = await api.get('/api/fleet');
			hosts = result.hosts;
			loadError = '';
		} catch (err: any) {
			loadError = err.message || 'Failed to load fleet';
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

	async function addServer() {
		if (!newServerName || !newServerUrl || !newServerToken) return;
		try {
			adding = true;
			error = '';
			await api.post('/api/servers', {
				name: newServerName,
				agent_url: newServerUrl,
				agent_token: newServerToken,
			});
			newServerName = '';
			newServerUrl = '';
			newServerToken = '';
			await loadFleet();
		} catch (err: any) {
			error = err.message || 'Failed to add server';
		} finally {
			adding = false;
		}
	}

	async function deleteServer(id: string) {
		const host = hosts.find((item) => item.id === id);
		if (!host || host.local || host.app_counts.registered > 0 || loadError) return;
		if (!confirm('Are you sure you want to delete this server?')) return;
		try {
			await api.delete(`/api/servers/${id}`);
			await loadFleet();
		} catch (err: any) {
			error = err.message || 'Failed to delete server';
		}
	}

</script>

<svelte:head><title>Fleet - Kaien</title></svelte:head>
<div class="page-header">
	<h1>Fleet</h1>
	<p>Local and enrolled deployment hosts</p>
</div>
<div class="page-content">
	{#if error}<div class="error-banner">{error}</div>{/if}
	{#if loadError}<div class="error-banner">Fleet refresh failed: {loadError}. Displayed data may be outdated.</div>{/if}
	<div class="card add-server">
		<h3 style="margin-top:0; margin-bottom:12px; font-size:14px;">Add Server</h3>
		<form on:submit|preventDefault={addServer} class="server-form">
			<input aria-label="Server name" type="text" bind:value={newServerName} placeholder="Name (e.g. fra-1)" required class="input" />
			<input aria-label="Agent URL" type="url" bind:value={newServerUrl} placeholder="Agent URL (https://agent.internal:7700)" required class="input" />
			<input aria-label="Agent token" type="password" bind:value={newServerToken} placeholder="Agent Token" required class="input" />
			<button type="submit" class="btn btn-primary" disabled={adding}>{adding ? 'Adding...' : 'Add Server'}</button>
		</form>
	</div>
	{#if loading}
		<p style="color:var(--text-muted)">Loading...</p>
	{:else if hosts.length === 0 && !loadError}
		<div class="empty-state card">No hosts available.</div>
	{:else}
		<div class="server-table card">
			<table>
				<thead><tr><th>Host</th><th>Status</th><th>Identity / version</th><th>Sample</th><th>Measured resources</th><th>Controller applications</th><th></th></tr></thead>
				<tbody>
					{#each hosts as host (host.id)}
						<tr>
							<td><a href="/servers/{host.id}">{host.name}</a><small>{host.local ? 'Local' : host.hostname || host.agent_url || 'Hostname unknown'}</small></td>
							<td><span class="badge badge-{host.status.state === 'Online' ? 'running' : 'failed'}">{host.status.state}</span>{#if host.maintenance && !host.local}<small>Maintenance</small>{/if}
								{#if !host.local && host.status.latency_ms != null}<small>{host.status.latency_ms} ms</small>{/if}</td>
							<td>{host.identity}<small>{host.version || 'Version unknown'}</small><small>Last contact: {host.last_contact_at || 'Unknown'}</small></td>
							<td>{host.sample ? (host.sample_stale || loadError ? 'Stale' : 'Latest') : 'Unavailable'}<small>Age {age(host.sample_age_seconds)}</small></td>
							<td>CPU {measurement(host.sample?.metrics.cpu_percent, '%', 1)}<small>Memory {measurement(host.sample?.metrics.memory_used_mb, 'MB')} / {measurement(host.sample?.metrics.memory_total_mb, 'MB')}</small><small>Disk {measurement(host.sample?.metrics.disk_used_gb, 'GB', 1)} / {measurement(host.sample?.metrics.disk_total_gb, 'GB', 1)}</small></td>
							<td>{host.app_counts.registered} registered<small>{host.app_counts.running} running · {host.app_counts.sleeping} sleeping</small><small>{host.app_counts.configured_memory_mb} MB configured</small></td>
							<td>{#if !host.local}
								<button class="btn btn-ghost" style="color:var(--danger)" disabled={host.app_counts.registered > 0 || !!loadError} title={host.app_counts.registered > 0 ? 'Remove registered apps first' : 'Delete server'} on:click={() => deleteServer(host.id)}>Delete</button>
							{/if}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>
<style>
	.server-table { overflow-x: auto; }
	table { width: 100%; border-collapse: collapse; }
	th { text-align: left; padding: 10px 16px; font-size: 11px; font-weight: 600; color: var(--text-muted); text-transform: uppercase; border-bottom: 1px solid var(--border); }
	td { padding: 12px 16px; border-bottom: 1px solid var(--border); font-size: 13px; vertical-align: top; }
	tr:last-child td { border-bottom: none; }
	small { display: block; color: var(--text-muted); margin-top: 4px; }
	.empty-state { padding: 40px; text-align: center; color: var(--text-muted); }
	.add-server { padding: 20px; margin-bottom: 24px; }
	.server-form { display: grid; grid-template-columns: 1fr 2fr 2fr auto; gap: 12px; align-items: center; }
	@media (max-width: 1000px) { .server-form { grid-template-columns: 1fr; } }
</style>
