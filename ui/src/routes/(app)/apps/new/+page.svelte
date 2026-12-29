<script lang="ts">
	import { onMount } from 'svelte';
	import ViewSwitch from '#lib/components/ViewSwitch.svelte';
	import { projectAddress } from './project.ts';
	import { goto } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import ScorePreview from './ScorePreview.svelte';
	import DeployProject from './DeployProject.svelte';
	import Placement from './Placement.svelte';

	let mode: 'project' | 'manual' | 'preview' | 'placement' = 'project';
	let deploying = false;

	let name = '';
	let domain = '';
	let port = 3000;
	let sourceType: 'Image' | 'Git' = 'Image';
	let image = '';
	let tag = 'latest';
	let gitUrl = '';
	let branch = 'main';
	let servers: {id: string; name: string}[] = [];
	let serverId = '';
	let deployNow = true;
	let autoDeploy = false;
	let registered = '';
	let placementBusy = false;

	onMount(async () => {
		try {
			servers = await api.get('/api/servers');
		} catch {
			error = 'Could not load fleet servers. Only local deployment is available.';
		}
	});
	let submitting = false;
	let error = '';

	async function submit() {
		submitting = true;
		error = '';
		try {
			const source = sourceType === 'Image'
				? { type: 'Image', registry: null, image, tag }
				: { type: 'Git', url: projectAddress(gitUrl)?.clone ?? gitUrl, branch, commit: null };

			const created = await api.post('/api/apps', {
				name, domain, source, port, auto_deploy: autoDeploy,
				server_id: sourceType === 'Image' && serverId ? serverId : null
			});
			registered = created.id;
			if (deployNow) await api.post(`/api/apps/${registered}/deploy`, {});
			await goto(`/apps/${registered}`);
		} catch (e: any) {
			error = e.message ?? 'Failed to create app';
		} finally {
			submitting = false;
		}
	}
</script>

<svelte:head><title>New App — Kaien</title></svelte:head>

<div class="page-content new-app">
	<div class:project={mode === 'project'} class="form-card" class:card={mode !== 'project'}>
		<div class="toolbar">
		<div class="source-toggle">
			<button type="button" class:active={mode === 'project'} aria-pressed={mode === 'project'}
				disabled={submitting || placementBusy} on:click={() => mode = 'project'}>Deploy project</button>
			<button type="button" class:active={mode === 'placement'} aria-pressed={mode === 'placement'}
				disabled={submitting || deploying || !!registered} on:click={() => mode = 'placement'}>Compare servers</button>
			<button type="button" class:active={mode === 'manual'} aria-pressed={mode === 'manual'}
				disabled={deploying || placementBusy} on:click={() => mode = 'manual'}>Advanced registration</button>
			<button type="button" class:active={mode === 'preview'} aria-pressed={mode === 'preview'}
				disabled={submitting || deploying || placementBusy} on:click={() => mode = 'preview'}>Preview score.yaml</button>
		</div>
			<ViewSwitch />
		</div>
		<div hidden={mode !== 'project'}><DeployProject bind:deploying /></div>
		{#if mode === 'preview'}
			<ScorePreview />
		{:else if mode === 'placement'}
			<Placement initialApp={{ name, domain, image, tag, port }} bind:busy={placementBusy} />
		{:else if mode === 'manual'}
		{#if error}
			<div class="error-banner">{error}</div>
		{/if}

		<form on:submit|preventDefault={submit}>
			<p class="git-hint">Use registration for fleet placement, webhooks or saving an app for later. For a reviewed Git or Docker deployment, choose <button type="button" disabled={submitting || placementBusy} on:click={() => mode = 'project'}>Deploy project</button>.</p>
			<div class="form-section">
				<h3>General</h3>

				<label>
					<span>App name</span>
					<input type="text" bind:value={name} placeholder="my-app" required pattern="[a-z0-9-]+" />
					<small>Lowercase, hyphens only</small>
				</label>

				<label>
					<span>Domain</span>
					<input type="text" bind:value={domain} placeholder="app.yourdomain.com" required />
				</label>

				<label>
					<span>Container port</span>
					<input type="number" bind:value={port} min="1" max="65535" required />
				</label>
			</div>

			<div class="form-section">
				<h3>Source</h3>

				<div class="source-toggle">
					<button
						type="button"
						class:active={sourceType === 'Image'}
						on:click={() => sourceType = 'Image'}
					>Docker Image</button>
					<button
						type="button"
						class:active={sourceType === 'Git'}
						on:click={() => sourceType = 'Git'}
					>Git Repository</button>
				</div>

				{#if sourceType === 'Image'}
					<label>
						<span>Image</span>
						<input type="text" bind:value={image} placeholder="nginx" required />
					</label>
					<label>
						<span>Tag</span>
						<input type="text" bind:value={tag} placeholder="latest" required />
					</label>
				{:else}
					<label>
						<span>Repository URL</span>
						<input type="text" bind:value={gitUrl} placeholder="https://dengel.dev/team/project" required />
						<small>Use a Dengel Git or GitHub address without credentials.</small>
					</label>
					<label>
						<span>Branch</span>
						<input type="text" bind:value={branch} placeholder="main" required />
					</label>
				{/if}
			</div>

			{#if sourceType === 'Image'}
				<label>
					<span>Deploy to</span>
					<select bind:value={serverId}>
						<option value="">Local server</option>
						{#each servers as server}
							<option value={server.id}>{server.name}</option>
						{/each}
					</select>
				</label>
			{/if}
			<label class="choice"><input type="checkbox" bind:checked={autoDeploy} /> Auto-deploy on webhook</label>
			<label class="choice"><input type="checkbox" bind:checked={deployNow} /> Deploy after registration</label>
			{#if registered}
				<a href="/apps/{registered}">App registered. Open the app to check deployment.</a>
			{/if}
			<div class="form-actions">
				<a href="/apps" class="btn btn-ghost">Cancel</a>
				<button type="submit" class="btn btn-primary" disabled={submitting || !!registered}>
					{submitting ? 'Creating...' : deployNow ? 'Create & Deploy' : 'Register app'}
				</button>
			</div>
		</form>
		{/if}
	</div>
</div>

<style>
	.git-hint { font-size: 13px; line-height: 1.5; color: var(--text-muted); }
	.git-hint button { padding: 0; border: 0; background: none; font: inherit; font-weight: 600; color: var(--primary); cursor: pointer; text-decoration: underline; }
	.new-app { max-width: 1120px; }
	.toolbar { display: flex; align-items: center; justify-content: space-between; gap: 12px; margin-bottom: 26px; flex-wrap: wrap-reverse; }
	.toolbar .source-toggle { margin: 0; border-radius: 12px; background: white; }
	.toolbar .source-toggle button { padding: 10px 15px; flex: auto; min-height: 44px; }
	.form-card.project { max-width: none; padding: 0; }
	@media(max-width: 720px) {
		.toolbar { margin-bottom: 18px; gap: 8px; }
		.toolbar .source-toggle { width: 100%; }
		.toolbar .source-toggle button { padding: 6px; font-size: 12px; }
	}
	.form-card { padding: clamp(16px, 3vw, 28px); max-width: 640px; }

	.form-section { margin-bottom: 28px; }
	.form-section h3 { font-size: 13px; font-weight: 600; color: var(--text-muted);
		text-transform: uppercase; letter-spacing: 0.05em; margin: 0 0 16px; }

	label { display: flex; flex-direction: column; gap: 5px; margin-bottom: 16px; }
	label > span { font-size: 13px; font-weight: 500; }
	label small { font-size: 12px; color: var(--text-muted); }

	.choice { flex-direction: row; align-items: center; }
	input, select {
		padding: 8px 12px;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		font-size: 13px;
		font-family: inherit;
		transition: border-color 0.15s;
		background: white;
	}

	.source-toggle {
		display: flex;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		overflow: hidden;
		margin-bottom: 16px;
	}
	.source-toggle button {
		flex: 1;
		padding: 10px 6px;
		font-size: 13px;
		font-weight: 600;
		border: none;
		background: transparent;
		color: var(--text-muted);
		border-right: 1px solid var(--border);
		transition: all 0.12s;
	}
	.source-toggle button:last-child { border-right: none; }
	.source-toggle button:focus-visible { outline-offset: -3px; }
	.source-toggle button:hover { background: var(--bg); color: var(--primary); }
	.source-toggle button.active { background: var(--accent); color: var(--primary); }

	.form-actions {
		display: flex;
		justify-content: flex-end;
		gap: 10px;
		padding-top: 20px;
		border-top: 1px solid var(--border);
	}
</style>
