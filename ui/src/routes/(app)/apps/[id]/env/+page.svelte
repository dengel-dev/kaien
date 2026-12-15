<script lang="ts">
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	$: id = page.params.id;
	let keys: string[] = [];
	let newKey = '';
	let newValue = '';
	let adding = false;
	let error = '';

	onMount(load);

	async function load() {
		const res = await api.get(`/api/apps/${id}/env`);
		keys = res.keys ?? [];
	}

	async function addVar() {
		if (!newKey || !newValue) return;
		adding = true;
		try {
			await api.post(`/api/apps/${id}/env`, { key: newKey, value: newValue });
			newKey = '';
			newValue = '';
			await load();
		} catch (e: any) {
			error = e.message;
		} finally {
			adding = false;
		}
	}

	async function deleteVar(key: string) {
		await api.delete(`/api/apps/${id}/env/${encodeURIComponent(key)}`);
		await load();
	}
</script>

<svelte:head><title>Env Vars — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Environment Variables</h1>
	<p><a href="/apps/{id}">← Back to app</a></p>
</div>

<div class="page-content">
	<div class="env-card card">
		<div class="add-form">
			<input type="text" bind:value={newKey} placeholder="KEY" />
			<input type="password" bind:value={newValue} placeholder="value" />
			<button class="btn btn-primary" on:click={addVar} disabled={adding}>
				{adding ? '...' : 'Add'}
			</button>
		</div>

		{#if error}
			<p style="color:var(--danger); font-size:13px">{error}</p>
		{/if}

		{#if keys.length === 0}
			<p style="color:var(--text-muted); padding: 20px 0">No environment variables set.</p>
		{:else}
			<table>
				<thead>
					<tr><th>Key</th><th>Value</th><th></th></tr>
				</thead>
				<tbody>
					{#each keys as key}
						<tr>
							<td style="font-family:monospace; font-size:12px">{key}</td>
							<td style="color:var(--text-muted); font-size:12px">••••••••</td>
							<td>
								<button class="btn btn-ghost" on:click={() => deleteVar(key)}
									style="color:var(--danger); font-size:12px">Delete</button>
							</td>
						</tr>
					{/each}
				</tbody>
			</table>
		{/if}
	</div>
</div>

<style>
	.env-card { padding: 20px; }
	.add-form { display: flex; flex-wrap: wrap; gap: 10px; margin-bottom: 20px; }
	.add-form input { flex: 1 1 140px; padding: 8px 12px; border: 1px solid var(--border);
		border-radius: var(--radius); font-size: 13px; font-family: monospace;
		background: white; }
	table { width: 100%; border-collapse: collapse; }
	th { text-align: left; padding: 8px 12px; font-size: 11px; font-weight: 600;
		color: var(--text-muted); text-transform: uppercase; border-bottom: 1px solid var(--border); }
	td { padding: 10px 12px; border-bottom: 1px solid var(--border); }
	tr:last-child td { border-bottom: none; }
</style>
