<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	let stats: any = null;
	let apps: any[] = [];
	let loading = true;

	onMount(async () => {
		try {
			[stats, apps] = await Promise.all([
				api.get('/api/system/stats'),
				api.get('/api/apps'),
			]);
		} finally {
			loading = false;
		}
	});

	function statusBadge(status: any) {
		const s = status?.state ?? 'idle';
		return s.toLowerCase();
	}
</script>

<svelte:head>
	<title>Dashboard — Kaien</title>
</svelte:head>

<div class="page-header">
	<h1>Dashboard</h1>
	<p>App and container activity on this host</p>
</div>

<div class="page-content">
	{#if loading}
		<div class="loading">Loading...</div>
	{:else}
		<!-- Stats row -->
		<div class="stats-row">
			<div class="stat-card card">
				<div class="stat-label">Running apps</div>
				<div class="stat-value">
					{apps.filter(a => a.status?.state === 'Running').length}
				</div>
			</div>
			<div class="stat-card card">
				<div class="stat-label">Total apps</div>
				<div class="stat-value">{apps.length}</div>
			</div>
			<div class="stat-card card">
				<div class="stat-label">Docker containers</div>
				<div class="stat-value">{stats?.docker?.containers_running ?? '—'}</div>
			</div>
			<div class="stat-card card">
				<div class="stat-label">Docker images</div>
				<div class="stat-value">{stats?.docker?.images ?? '—'}</div>
			</div>
		</div>

		<!-- Apps table -->
		<div class="section-header">
			<h2>Apps</h2>
			{#if apps.length > 0}
				<a href="/apps/new" class="btn btn-primary">+ New app</a>
			{/if}
		</div>

		{#if apps.length === 0}
			<div class="empty-state card">
				<svg width="48" height="48" viewBox="0 0 48 48" fill="none" stroke="currentColor"
					stroke-width="1.7" stroke-linejoin="round" aria-hidden="true">
					<path d="M24 3 5 13.5v21L24 45l19-10.5v-21z" fill="white" />
					<path d="M5 13.5 24 24l19-10.5L24 3z" fill="var(--accent)" />
					<path d="M24 24v21m-9.5-36.75 19 10.5v7" />
				</svg>
				<h3>No apps yet</h3>
				<p>Start with a container image, a Git repository or a Score file.</p>
				<a href="/apps/new" class="btn btn-primary">Create app</a>
			</div>
		{:else}
			<div class="app-table card">
				<table>
					<thead>
						<tr>
							<th>Name</th>
							<th>Domain</th>
							<th>Status</th>
							<th>Last deployed</th>
							<th></th>
						</tr>
					</thead>
					<tbody>
						{#each apps as app}
							<tr>
								<td class="app-name">
									<a href="/apps/{app.id}">{app.name}</a>
								</td>
								<td class="domain">
									<a href="https://{app.domain}" target="_blank" rel="noopener">
										{app.domain} ↗
									</a>
								</td>
								<td>
									<span class="badge badge-{statusBadge(app.status)}">
										{app.status?.state ?? 'idle'}
									</span>
								</td>
								<td class="muted">
									{app.last_deployed_at ? new Date(app.last_deployed_at).toLocaleDateString() : 'Never'}
								</td>
								<td>
									<a href="/apps/{app.id}" class="btn btn-ghost">View</a>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	{/if}
</div>

<style>
	.loading { color: var(--text-muted); padding: 40px 0; }

	.stats-row {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		gap: 16px;
		margin-bottom: 32px;
	}

	.stat-card { padding: 18px 20px; }
	.stat-card:first-child { box-shadow: inset 0 3px var(--accent), var(--shadow); }
	@media (max-width: 960px) {
		.stats-row { grid-template-columns: 1fr 1fr; gap: 12px; }
		.stat-card { padding: 12px; }
	}

	.stat-label {
		font-size: 12px;
		color: var(--text-muted);
		font-weight: 550;
		letter-spacing: .01em;
		margin-bottom: 8px;
	}

	.stat-value {
		font-size: 30px;
		font-variant-numeric: tabular-nums;
		line-height: 1.15;
		font-weight: 600;
		letter-spacing: -0.02em;
	}

	.section-header {
		display: flex;
		align-items: center;
		justify-content: space-between;
		margin-bottom: 16px;
	}

	.section-header h2 {
		font-size: 16px;
		font-weight: 600;
		margin: 0;
	}

	.app-table {
		overflow-x: auto;
	}

	table {
		width: 100%;
		border-collapse: collapse;
	}

	th {
		text-align: left;
		padding: 10px 16px;
		font-size: 11px;
		font-weight: 600;
		color: var(--text-muted);
		text-transform: uppercase;
		letter-spacing: 0.05em;
		border-bottom: 1px solid var(--border);
	}

	td {
		padding: 12px 16px;
		border-bottom: 1px solid var(--border);
	}

	tr:last-child td { border-bottom: none; }

	.app-name a {
		font-weight: 500;
		color: var(--text);
	}


	.domain a {
		color: var(--text-muted);
		font-size: 13px;
	}
	.domain a:hover { color: var(--primary); }

	.muted { color: var(--text-muted); font-size: 13px; }

	.empty-state {
		padding: clamp(32px, 6vw, 64px) 20px;
		text-align: center;
	}
	.empty-state svg { margin-bottom: 12px; }
	.empty-state h3 { margin: 0 0 6px; font-size: 16px; }
	.empty-state p { color: var(--text-muted); margin: 0 0 20px; }
</style>
