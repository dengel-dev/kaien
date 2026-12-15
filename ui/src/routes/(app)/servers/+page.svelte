<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	let servers: any[] = [];
	let loading = true;
	let newServerName = '';
	let newServerUrl = '';
	let newServerToken = '';
	let adding = false;
	let error = '';

	async function loadServers() {
		try {
			loading = true;
			servers = await api.get('/api/servers');
		} catch (err: any) {
			error = err.message || 'Failed to load servers';
		} finally {
			loading = false;
		}
	}

	onMount(loadServers);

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
			await loadServers();
		} catch (err: any) {
			error = err.message || 'Failed to add server';
		} finally {
			adding = false;
		}
	}

	async function deleteServer(id: string) {
		if (!confirm('Are you sure you want to delete this server? Apps deployed here may stop working properly if the server is removed.')) return;
		try {
			await api.delete(`/api/servers/${id}`);
			await loadServers();
		} catch (err: any) {
			error = err.message || 'Failed to delete server';
		}
	}

	function formatLatency(status: any) {
		if (status?.Online) {
			return `${status.Online.latency_ms}ms`;
		}
		if (status?.type === 'Online') {
			return `${status.latency_ms}ms`;
		}
		return 'Offline';
	}
	
	function isOnline(status: any) {
		return status?.Online !== undefined || status?.type === 'Online';
	}
</script>

<svelte:head><title>Servers — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Servers</h1>
	<p>Fleet agents for remote deployments</p>
</div>

<div class="page-content">
	{#if error}
		<div class="error-banner">{error}</div>
	{/if}

	<div class="card add-server">
		<h3 style="margin-top:0; margin-bottom:12px; font-size:14px;">Add Server</h3>
		<form on:submit|preventDefault={addServer} class="server-form">
			<input type="text" bind:value={newServerName} placeholder="Name (e.g. fra-1)" required class="input" />
			<input type="url" bind:value={newServerUrl} placeholder="Agent URL (https://agent.internal:7700)" required class="input" />
			<input type="password" bind:value={newServerToken} placeholder="Agent Token" required class="input" />
			<button type="submit" class="btn btn-primary" disabled={adding}>
				{adding ? 'Adding...' : 'Add Server'}
			</button>
		</form>
	</div>

	{#if loading}
		<p style="color:var(--text-muted)">Loading...</p>
	{:else if servers.length === 0}
		<div class="empty-state card">
			<p>No servers registered.</p>
		</div>
	{:else}
		<div class="server-table card">
			<table>
				<thead>
					<tr>
						<th>Name</th>
						<th>URL</th>
						<th>Status</th>
						<th>Latency</th>
						<th></th>
					</tr>
				</thead>
				<tbody>
					{#each servers as server}
						<tr class="server-row">
							<td style="font-weight:500"><a href="/servers/{server.id}" style="text-decoration: none; color: inherit;">{server.name}</a></td>
							<td style="color:var(--text-muted)">{server.agent_url}</td>
							<td>
								<span class="badge badge-{isOnline(server.status) ? 'running' : 'failed'}">
									{isOnline(server.status) ? 'Online' : 'Offline'}
								</span>
							</td>
							<td style="color:var(--text-muted); font-family:var(--font-mono); font-size:12px;">
								{formatLatency(server.status)}
							</td>
							<td style="text-align:right;">
								<button class="btn btn-ghost" style="color:var(--danger)" on:click={() => deleteServer(server.id)}>Delete</button>
							</td>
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
	th { text-align: left; padding: 10px 16px; font-size: 11px; font-weight: 600;
		color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.05em;
		border-bottom: 1px solid var(--border); }
	td { padding: 12px 16px; border-bottom: 1px solid var(--border); font-size: 13px; }
	tr:last-child td { border-bottom: none; }
	.empty-state { padding: 40px; text-align: center; color: var(--text-muted); }
	
	.add-server {
		padding: 20px;
		margin-bottom: 24px;
	}
	.server-form {
		display: grid;
		grid-template-columns: 1fr 2fr 2fr auto;
		gap: 12px;
		align-items: center;
	}
	@media (max-width: 1000px) { .server-form { grid-template-columns: 1fr; } }
</style>
