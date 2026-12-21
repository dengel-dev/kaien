<script lang="ts">
	import { page } from '$app/state';
	import Recovery from './Recovery.svelte';
	import ViewSwitch from '#lib/components/ViewSwitch.svelte';
	import { controllerDefault, developer } from '#lib/deploymentView.ts';
	import { priorSource, projectAddress, providers, sameAutomaticSource, updatePolicy, type Source } from '../new/project.ts';
	import GitRevision from '../new/GitRevision.svelte';
	import PublicationStatus from '../new/PublicationStatus.svelte';
	import { onMount, onDestroy } from 'svelte';
	import { goto } from '$app/navigation';
	import { api, waitForDeployment } from '#lib/api.ts';

	let app: any = null;
	let loading = true;
	let deploying = false;
	let checkingDrift = false;
	let drift: { status: string; checked_at: string; findings: string[] } | undefined;
	const driftLabels: Record<string, string> = {
		in_sync: 'In sync', drift: 'Drift detected', unavailable: 'Observation unavailable',
		transitioning: 'Application is transitioning', inactive: 'Inactive', sleeping: 'Sleeping'
	};
	async function checkDrift() {
		checkingDrift = true;
		drift = undefined;
		try {
			drift = await api.get(`/api/apps/${id}/drift`, lifetime.signal);
		} catch {
			if (!lifetime.signal.aborted) drift = {status: 'unavailable', checked_at: new Date().toISOString(), findings: ['Could not retrieve a drift observation.']};
		} finally {
			checkingDrift = false;
		}
	}

	let notice = '';
	let error = '';
	const lifetime = new AbortController();
	onDestroy(() => lifetime.abort());
	
	let showToken = false;
	let copiedToken = false;
	let deployToken = '';
	let previous: ReturnType<typeof priorSource>;
	let sources: Source[] = [];
	$: automatic = previous?.git.auto_deploy && sources.find(item => item.name === previous?.alias &&
		item.git && sameAutomaticSource(item.git, previous.git));
	$: origin = previous && projectAddress(previous.git.repository);
	$: if (!$developer) showToken = false;

	$: id = page.params.id;

	onMount(async () => {
		void api.get('/api/projects/sources', lifetime.signal)
			.then(data => {
				controllerDefault(data.guided_by_default);
				sources = data.sources ?? [];
			}).catch(() => {});
		void api.get(`/api/apps/${id}/receipts`, lifetime.signal).then(async rows => {
			const receipt = rows.find((row: { source?: string }) => priorSource(row));
			if (!receipt) return;
			const proof = await api.get(`/api/apps/${id}/receipts/${encodeURIComponent(receipt.id)}/verify`, lifetime.signal);
			if (proof.verified) previous = priorSource(receipt);
		}).catch(() => {});
		try {
			app = await api.get(`/api/apps/${id}`);
		} catch (cause) {
			error = String(cause);
		} finally {
			loading = false;
		}
	});

	async function deploy(action: 'deploy' | 'restart') {
		const appId = id;
		if (!appId) return;
		deploying = true;
		notice = '';
		error = '';
		try {
			const { deployment_id } = await api.post(`/api/apps/${id}/${action}`, {});
			notice = `Queued deployment ${deployment_id}`;
			const status = await waitForDeployment(appId, deployment_id, lifetime.signal);
			notice = status ? `Deployment ${deployment_id} · ${status}` : `Deployment ${deployment_id} is still pending. Follow it in Deployments.`;
			app = await api.get(`/api/apps/${id}`, lifetime.signal);
		} catch (cause) {
			if (!lifetime.signal.aborted) error = String(cause);
		} finally {
			deploying = false;
		}
	}

	async function refreshApp() {
		try { app = await api.get(`/api/apps/${id}`, lifetime.signal); }
		catch (cause) { if (!lifetime.signal.aborted) error = String(cause); }
	}

	async function stop() {
		error = '';
		try {
			await api.post(`/api/apps/${id}/stop`, {});
			app = await api.get(`/api/apps/${id}`);
		} catch (cause) {
			error = String(cause);
		}
	}

	async function removeApp() {
		if (!confirm(`Stop and remove ${app.name}?`)) return;
		try {
			await api.delete(`/api/apps/${id}`);
			await goto('/apps');
		} catch (cause) {
			error = String(cause);
		}
	}

	function statusBadge(status: any) {
		return (status?.state ?? 'idle').toLowerCase();
	}

	function formatDate(d: string | null) {
		if (!d) return 'Never';
		return new Date(d).toLocaleString();
	}
	
	async function loadToken() {
		if (deployToken) return deployToken;
		const response = await api.get(`/api/apps/${id}/deploy-token`);
		deployToken = response.deploy_token;
		return deployToken;
	}

	async function toggleToken() {
		if (!showToken) await loadToken();
		showToken = !showToken;
	}

	async function copyToken() {
		const token = await loadToken();
		if (!token) return;
		navigator.clipboard.writeText(token);
		copiedToken = true;
		setTimeout(() => (copiedToken = false), 2000);
	}
</script>

<svelte:head><title>{app?.name ?? 'App'} — Kaien</title></svelte:head>

<div class="page-header">
	<div class="header-row">
		<div>
			<h1>{app?.name ?? 'Loading...'}</h1>
			{#if app}
				<p>
					<a href="https://{app.domain}" target="_blank" rel="noopener">{app.domain} ↗</a>
				</p>
			{/if}
		</div>
		<ViewSwitch />
	</div>
		{#if app}
			<div class="header-actions">
				{#if previous}<a href="/apps/new?from={id}" class="btn btn-primary">Review update</a>{/if}
				<a href="/apps/{id}/deployments" class="btn btn-ghost">Deployment history</a>
				<a href="/apps/{id}/deployments?restore=1" class="btn btn-ghost">Review rollback</a>
				{#if $developer}
				<a href="/apps/{id}/config" class="btn btn-ghost">Config</a>
				<a href="/apps/{id}/logs" class="btn btn-ghost">Logs</a>
				<a href="/apps/{id}/env" class="btn btn-ghost">Env vars</a>

				<button on:click={stop} class="btn btn-ghost" disabled={deploying}>Stop</button>
				<button on:click={() => deploy('restart')} class="btn btn-ghost" disabled={deploying}>Restart</button>
				<button on:click={removeApp} class="btn btn-ghost" disabled={deploying}>Remove app</button>
				<button on:click={() => deploy('deploy')} class="btn btn-primary" disabled={deploying}>
					{deploying ? 'Deploying...' : 'Deploy'}
				</button>
				{/if}
			</div>
		{/if}
</div>

<div class="page-content">
	{#if error}<p role="alert">{error}</p>{/if}
	{#if notice}<p role="status">{notice}</p>{/if}
	{#if loading}
		<p style="color:var(--text-muted)">Loading...</p>
	{:else if app}
		<div class="info-grid">
			<div class="info-card card">
				<div class="info-label">Status</div>
				<span class="badge badge-{statusBadge(app.status)}">
					{app.status?.state ?? 'idle'}
				</span>
			</div>
			<div class="info-card card">
				<div class="info-label">Port</div>
				<div class="info-value">{app.port}</div>
			</div>
			<div class="info-card card">
				{#if automatic}
					<div class="info-label">Update policy</div>
					<div class="info-value">{updatePolicy(automatic.git) === 'publication' ? 'On publication' : 'On push'}</div>
				{:else}
					<div class="info-label">Auto deploy</div>
					<div class="info-value">{app.auto_deploy ? 'Yes' : 'No'}</div>
				{/if}
			</div>
			<div class="info-card card">
				<div class="info-label">Last deployed</div>
				<div class="info-value" style="font-size:13px">{formatDate(app.last_deployed_at)}</div>
			</div>
		</div>

		<div class="detail-card card">
			<div class="detail-label">Deployment drift</div>
			<p>Compare the running app and proxy route with the signed release.</p>
			<button class="btn btn-ghost" disabled={checkingDrift} on:click={checkDrift}>{checkingDrift ? 'Checking…' : 'Check drift'}</button>
			{#if drift}
				<div aria-live="polite">
					<strong>{driftLabels[drift.status] ?? 'Observation unavailable'}</strong>
					<p>Checked {formatDate(drift.checked_at)}</p>
					{#each drift.findings as finding}<p>{finding}</p>{/each}
				</div>
			{/if}
		</div>

		{#if app.server_id && app.source?.type === 'Image' && Array.isArray(app.volumes) && app.volumes.length === 0}
			<Recovery appId={app.id} sourceId={app.server_id} onApplied={refreshApp} />
		{/if}

		{#if previous}
			<div class="detail-card card">
				<div class="detail-label">Latest verified Git deployment</div>
				<strong>{origin ? providers[origin.provider] + ' · ' + origin.slug : previous.alias || 'Git source'}</strong>
				{#if automatic && automatic.publication && (updatePolicy(automatic.git) === 'publication' || automatic.git?.deployment_windows)}
					<PublicationStatus source={automatic} />
				{/if}
				{#if $developer}<GitRevision git={previous.git} />{:else}<p>{previous.git.branch} · {previous.git.commit.slice(0,12)}</p>{/if}
			</div>
		{/if}
		{#if $developer}
		<div class="detail-card card">
			<div class="detail-label">Source</div>
			<pre>{app.source?.type} {app.source?.image || app.source?.branch || ''}</pre>
		</div>

		<div class="detail-card card">
			<div class="detail-label">CI/CD Deploy Webhook</div>
			{#if automatic && updatePolicy(automatic.git) === 'publication'}
				<p>Dengel Git publication checks work independently of this optional deployment webhook.</p>
			{/if}
			<p style="font-size: 13px; color: var(--text-muted); margin: 0 0 10px 0;">
				Trigger a deployment by sending a POST request with this token, or set this token as the "Secret" when creating a webhook on GitHub/Gitea.
			</p>
			<div style="background: var(--bg); padding: 12px; border-radius: var(--radius); border: 1px solid var(--border); margin-bottom: 10px;">
				<code style="font-size: 12px; color: var(--text);">POST https://your-domain/webhooks/deploy/{id}</code>
			</div>
			<div class="copy-input">
				<input 
					type={showToken ? "text" : "password"} 
					readonly 
					value={deployToken || 'Reveal to load credential'}
					class="input"
					style="font-family: monospace;"
					on:focus={(e) => e.currentTarget.select()}
				/>
				<div class="input-actions">
					<button class="btn btn-ghost icon-btn" on:click={toggleToken} title={showToken ? "Hide token" : "Show token"}>
						{showToken ? 'Hide' : 'Show'}
					</button>
					<button class="btn btn-ghost copy-btn" on:click={copyToken}>
						{copiedToken ? 'Copied' : 'Copy'}
					</button>
				</div>
			</div>
		</div>
		{/if}
	{/if}
</div>

<style>
	.header-row { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-start; justify-content: space-between; }
	.header-row h1 { margin-bottom: 2px; }
	.header-row p { margin: 0; }
	.header-row a { color: var(--text-muted); font-size: 13px; }
	.header-actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding-top: 18px; }
	.header-actions .btn { min-height: 46px; }

	.info-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 14px; margin-bottom: 24px; }
	.info-card { padding: 16px 18px; }
	.info-label { font-size: 11px; font-weight: 600; color: var(--text-muted);
		text-transform: uppercase; letter-spacing: 0.05em; margin-bottom: 8px; }
	.info-value { overflow-wrap: anywhere; font-size: 15px; font-weight: 500; }

	.detail-card { padding: 20px; margin-bottom: 16px; }
	.detail-label { font-size: 11px; font-weight: 600; color: var(--text-muted);
		text-transform: uppercase; letter-spacing: 0.05em; margin-bottom: 10px; }
	pre { overflow-wrap: anywhere; white-space: pre-wrap; margin: 0; font-size: 12px; color: var(--text-muted); line-height: 1.7; }
	
	.copy-input { position: relative; display: flex; align-items: center; }
	.copy-input .input { width: 100%; padding: 8px 12px; padding-right: 120px; border: 1px solid var(--border); border-radius: var(--radius); font-size: 13px; background: var(--bg); color: var(--text-muted); }
	.input-actions { position: absolute; right: 4px; display: flex; gap: 4px; }
	.copy-btn { padding: 4px 12px; font-size: 12px; height: auto; }
	.icon-btn { padding: 4px 8px; font-size: 12px; height: auto; color: var(--text-muted); }
	.icon-btn:hover { color: var(--text); }
</style>
