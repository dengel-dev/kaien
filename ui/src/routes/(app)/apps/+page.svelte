<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	let apps: any[] = [];
	let loading = true;

	onMount(async () => {
		try {
			apps = await api.get('/api/apps');
		} finally {
			loading = false;
		}
	});

	function statusBadge(status: any) {
		return (status?.state ?? 'idle').toLowerCase();
	}
</script>

<svelte:head><title>Apps — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Apps</h1>
	<p>All deployed applications</p>
</div>

<div class="page-content">
	<div style="display:flex; justify-content:flex-end; margin-bottom:16px;">
		<a href="/apps/new" class="btn btn-primary">+ New app</a>
	</div>

	{#if loading}
		<p style="color:var(--text-muted)">Loading...</p>
	{:else if apps.length === 0}
		<div class="empty-state card">
			<p>No apps yet. <a href="/apps/new">Create one →</a></p>
		</div>
	{:else}
		<div class="app-table card">
			<table>
				<thead>
					<tr>
						<th>Name</th><th>Domain</th><th>Status</th><th>Port</th><th></th>
					</tr>
				</thead>
				<tbody>
					{#each apps as app}
						<tr>
							<td><a href="/apps/{app.id}" style="font-weight:500">{app.name}</a></td>
							<td style="color:var(--text-muted)">{app.domain}</td>
							<td><span class="badge badge-{statusBadge(app.status)}">{app.status?.state ?? 'idle'}</span></td>
							<td style="color:var(--text-muted)">{app.port}</td>
							<td><a href="/apps/{app.id}" class="btn btn-ghost">View</a></td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>

<style>
	.app-table { overflow-x: auto; }
	table { width: 100%; border-collapse: collapse; }
	th { text-align: left; padding: 10px 16px; font-size: 11px; font-weight: 600;
		color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.05em;
		border-bottom: 1px solid var(--border); }
	td { padding: 12px 16px; border-bottom: 1px solid var(--border); font-size: 13px; }
	tr:last-child td { border-bottom: none; }
	.empty-state { padding: 40px; text-align: center; color: var(--text-muted); }
</style>
