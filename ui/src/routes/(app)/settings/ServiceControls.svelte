<script lang="ts">
	import { api } from '#lib/api.ts';

	export let id: string;
	export let name: string;
	export let reload: () => Promise<void>;
	type Runtime = {
		managed: boolean;
		restoring: boolean;
		status: { state: string };
		bindings: { app_id: string; key: string }[];
		backups: string[];
		backup_id?: string;
		restored_service_id?: string;
	};
	let runtime: Runtime | null = null;
	let apps: { id: string; name: string }[] = [];
	let app = '';
	let version = '';
	let notice = '';
	let error = '';
	let busy = false;

	async function run(action: string, body: Record<string, string> = {}) {
		if (busy) return;
		if (['rotate','deprovision','upgrade','detach','restore'].includes(action) &&
			!confirm(`Confirm ${action} for ${name}?`)) return;
		error = notice = '';
		busy = true;
		try {
			const path = `/api/services/${id}/${action}`;
			if (action === 'runtime') {
				apps = await api.get('/api/apps');
				runtime = await api.get(path);
			} else {
				const result: Runtime = await api.post(path, body);
				runtime = result;
				if (result.restored_service_id) {
					notice = `Created service ${result.restored_service_id}. Check it before switching apps.`;
					await reload();
					runtime = await api.get(`/api/services/${id}/runtime`);
				} else if (action === 'attach' || action === 'detach') {
					notice = 'Redeploy the app to apply its binding change.';
					app = '';
				} else {
					notice = result.backup_id ? `Backup saved. ID ${result.backup_id}` : `Completed ${action}.`;
				}
			}
		} catch (err) {
			error = err instanceof Error ? err.message : 'Service request failed';
		} finally {
			busy = false;
		}
	}
</script>

<details on:toggle={(event) => { if (event.currentTarget.open) void run('runtime'); }}>
	<summary>Manage {name}</summary>
	{#if error}<p role="alert">{error}</p>{/if}
	<p role="status">{busy ? 'Waiting for the node…' : notice}</p>
	<fieldset disabled={busy}>
		<button class="btn btn-ghost" on:click={() => run('runtime')}>Refresh</button>
		{#if runtime}
			<strong>{runtime.managed ? runtime.status.state : 'Registered'}</strong>
			{#if runtime.restoring}
				<span>Restore pending. Check health before attaching.</span>
			{:else}
				<button class="btn btn-primary" on:click={() => run('provision')}>{runtime.managed ? 'Start' : 'Provision'}</button>
			{/if}
			{#if runtime.managed}
				<button class="btn btn-ghost" on:click={() => run('health')}>Check health</button>
				<button class="btn btn-ghost" on:click={() => run('backup')}>Back up</button>
				{#each runtime.bindings as binding}
					<div>
						{apps.find((a) => a.id === binding.app_id)?.name ?? binding.app_id}
						<code>{binding.key}</code>
						<button class="btn btn-ghost" on:click={() => run('detach', { app_id: binding.app_id })}>Detach</button>
					</div>
				{/each}
				<div>
					<select class="input" aria-label="App to attach" bind:value={app}>
						<option value="">Choose an app</option>
						{#each apps.filter((a) => !runtime?.bindings.some((b) => b.app_id === a.id)) as available}
							<option value={available.id}>{available.name}</option>
						{/each}
					</select>
					<button class="btn btn-ghost" disabled={!app || runtime.restoring} on:click={() => run('attach', { app_id: app })}>Attach</button>
				</div>
				{#each runtime.backups as backup}
					<div>
						<code>{backup}</code>
						<button class="btn btn-ghost" on:click={() => run('restore', { backup_id: backup })}>Restore to new service</button>
					</div>
				{/each}
				{#if !runtime.bindings.length}
					<div>
						<input class="input" placeholder="Target version" aria-label="Target version" bind:value={version} />
						<button class="btn btn-ghost" disabled={!version.trim()} on:click={() => run('upgrade', { version: version.trim() })}>Upgrade a copy</button>
						<button class="btn btn-ghost" on:click={() => run('rotate')}>Rotate credentials</button>
						<button class="btn btn-ghost" on:click={() => run('deprovision')}>Stop and keep data</button>
					</div>
				{/if}
			{/if}
		{/if}
	</fieldset>
</details>

<style>
	details { flex: 1 1 100%; }
	summary { cursor: pointer; color: var(--text-muted); }
	fieldset, div { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; border: 0; padding: 6px 0; min-width: 0; }
	div { width: 100%; border-top: 1px solid var(--border); }
	input, select { flex: 1; min-width: 120px; }
	[role="alert"] { color: var(--danger); }
	p { overflow-wrap: anywhere; }
</style>
