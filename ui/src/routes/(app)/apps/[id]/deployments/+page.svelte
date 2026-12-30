<script lang="ts">
	import { reviewedStep, receiptOutcome } from './reviewed.ts';
	import { page } from '$app/state';
	import ViewSwitch from '#lib/components/ViewSwitch.svelte';
	import { controllerDefault, developer } from '#lib/deploymentView.ts';
	import { rollbackPair, priorSource, deploymentTrigger } from '../../new/project.ts';
	import GitRevision from '../../new/GitRevision.svelte';
	import '#lib/deployment.css';
	import { onMount, onDestroy, tick } from 'svelte';
	import { api, waitForDeployment } from '#lib/api.ts';

	$: id = page.params.id;
	let deployments: any[] = [];
	let loading = true;
	let error = '';
	let notice = '';
	let placementId = '';
	let placementApp = '';
	let tracking = false;
	let rollingBack = false;
	let restoring = false;
	let restored = false;
	let rollbackId = '';
	$: pair = rollbackPair(deployments);
	$: prior = receipts.find(receipt => receipt.id === pair?.target.id);
	$: previous = priorSource(prior);
	const lifetime = new AbortController();
	onDestroy(() => lifetime.abort());

	type Receipt = {
		trigger?: { type: string };
		id: string;
		source?: string;
		deployed_at: string;
		commit: string | null;
		image_digest: string | null;
		image_ref: string;
	};
	let receipts: Receipt[] = [];
	let verifications: Record<string, string> = {};

	let expandedId: string | null = null;
	let logs: Record<string, string> = {};
	let logsLoading: Record<string, boolean> = {};

	onMount(async () => {
		void api.get('/api/projects/sources', lifetime.signal)
			.then(data => controllerDefault(data.guided_by_default)).catch(() => {});
		await fetchDeployments();
		await tick();
		const params = new URLSearchParams(location.search);
		const requested = params.get('placement');
		if (id && requested && /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i.test(requested)) {
			placementId = requested;
			placementApp = id;
			const appId = id;
			tracking = true;
			try {
				await waitForDeployment(appId, requested, lifetime.signal);
				if (appId === id && !lifetime.signal.aborted) await fetchDeployments();
			} catch {
				if (!lifetime.signal.aborted) error = 'Could not follow this deployment. Refresh history before retrying.';
			} finally {
				tracking = false;
			}
			return;
		}
		const logs = params.get('logs');
		if (logs && deployments.some(row => row.id === logs)) await toggleLogs(logs);
		if (params.get('restore') === '1') beginRollback();
	});

	function beginRollback() {
		error = '';
		notice = '';
		if (!pair) {
			error = 'No previous successful version is available in recent history, or another deployment is running.';
			return;
		}
		restored = false;
		restoring = true;
		rollbackId = '';
		window.scrollTo(0, 0);
	}

	async function fetchDeployments() {
		try {
			loading = true;
			[deployments, receipts] = await Promise.all([
				api.get(`/api/apps/${id}/deployments`, lifetime.signal),
				api.get(`/api/apps/${id}/receipts`, lifetime.signal),
			]);
		} catch (err: any) {
			error = err.message || 'Failed to load deployments';
		} finally {
			loading = false;
		}
	}

	async function toggleLogs(deployId: string) {
		if (expandedId === deployId) {
			expandedId = null;
			return;
		}
		
		expandedId = deployId;
		if (!logs[deployId]) {
			try {
				logsLoading[deployId] = true;
				const details = await api.get(`/api/apps/${id}/deployments/${deployId}`);
				logs[deployId] = details.log || 'No logs available.';
			} catch (err) {
				logs[deployId] = 'Failed to load logs.';
			} finally {
				logsLoading[deployId] = false;
			}
		}
	}

	async function rollback() {
		if (!id || rollingBack || !pair || !restoring) return;
		const appId = id;
		const approved = pair;
		rollingBack = true;
		error = '';
		try {
			const rows = await api.get(`/api/apps/${appId}/deployments`, lifetime.signal);
			const latest = rollbackPair(rows);
			if (latest?.current.id !== approved.current.id || latest?.target.id !== approved.target.id) {
				restoring = false;
				await fetchDeployments();
				error = 'The running version changed. Review the rollback again.';
				return;
			}
			const response = await api.post(`/api/apps/${appId}/rollback`, {});
			rollbackId = response.deployment_id;
			if (!rollbackId) throw new Error('No rollback ID returned.');
			const status = await waitForDeployment(appId, rollbackId, lifetime.signal);
			await fetchDeployments();
			if (status === 'Success') {
				await verifyReceipt(rollbackId);
				const receipt = receipts.find(item => item.id === rollbackId);
				const logged = deployments.find(row => row.id === rollbackId);
				restored = verifications[rollbackId] === 'Signature verified' && !!receipt &&
					logged?.trigger?.to_deploy_id === approved.target.id;
				if (!restored) error = 'Rollback completed. Check the target and signature in deployment history.';
			} else if (status === 'Failed') {
				error = 'The previous version did not start. Open the rollback log before retrying.';
				await toggleLogs(rollbackId);
			} else {
				notice = 'Rollback is still pending. Refresh history before trying again.';
			}
		} catch (cause) {
			if (!lifetime.signal.aborted) error = 'Check deployment history before retrying. ' + String(cause);
		} finally {
			rollingBack = false;
			restoring = false;
		}
	}

	async function verifyReceipt(receiptId: string) {
		verifications = { ...verifications, [receiptId]: 'Verifying…' };
		try {
			const result = await api.get(`/api/apps/${id}/receipts/${receiptId}/verify`, lifetime.signal);
			const outcome = receiptOutcome(receiptId, result);
			verifications = { ...verifications, [receiptId]: outcome };
		} catch (cause) {
			verifications = { ...verifications, [receiptId]: String(cause) };
		}
	}

	function formatDate(d: string) {
		return new Date(d).toLocaleString();
	}

	function statusBadge(status: any) {
		if (typeof status === 'string') return status.toLowerCase();
		if (status?.type) return status.type.toLowerCase();
		return 'unknown';
	}
</script>

<svelte:head><title>Deployments — Kaien</title></svelte:head>

<div class="page-header publish">
	<div class="header-row">
		<div>
			<h1>{rollingBack ? 'Restoring your app' : restoring ? 'Restore the previous version?' : restored ? 'Previous version restored' : 'Deployment history'}</h1>
			<p><a href="/apps/{id}">← Back to app</a></p>
		</div>
		<ViewSwitch />
	</div>
	{#if restoring || restored}
		<div class="columns">
			<div class="sheet">
				{#if rollingBack}
					<h2>Waiting for the previous version to start</h2>
				{:else if restored}
					<h2>Receipt verified</h2>
					<p>Kaien verified the signed record for the restored release.</p>
				{:else if pair}
					<h2>Visitors will see the older app.</h2>
					<p class="note">Restore the version from {formatDate(pair.target.started_at)}. This replaces the running release. Restoring an app does not undo changes to data, services or environment settings.</p>
					{#if prior?.commit}<p class="note">Previous commit <code>{prior.commit.slice(0,12)}</code></p>{/if}
					{#if $developer}
						{#if previous}<GitRevision git={previous.git}/>{/if}
						<dl>
							<div><dt>Current deployment</dt><dd><code>{pair.current.id}</code></dd></div>
							<div><dt>Restore deployment</dt><dd><code>{pair.target.id}</code></dd></div>
							<div><dt>Image</dt><dd><code>{prior?.image_digest || pair.target.image}</code></dd></div>
						</dl>
					{/if}
				{/if}
				{#if pair || restored}
					<p class="note">Rollback stops automatic Git updates. To resume, review and publish the configured source again.</p>
				{/if}
				{#if $developer && rollbackId}<p class="note">Rollback <code>{rollbackId}</code></p>{/if}
			</div>
			<aside class="sheet impact">
				<div class="micro">{restored ? 'Restored' : 'Rollback'}</div>
				<h2>{restored ? 'Back online' : 'Existing website'}</h2>
				<p>{rollingBack ? 'Kaien is checking the release.' : restored ? 'Check the signed record below.' : 'The controller will recheck the selected release. Price unavailable.'}</p>
				{#if restored}
					<a class="action" href="/apps/{id}">View app</a>
					<button class="alternate" on:click={() => restored = false}>Back to history</button>
				{:else if !rollingBack}
					<button class="action" on:click={rollback}>Restore previous version</button>
					<button class="alternate" on:click={() => restoring = false}>Keep current version</button>
				{/if}
			</aside>
		</div>
	{:else if !loading}
		<div class="header-actions">
			<button class="btn btn-ghost" on:click={beginRollback}>Review rollback</button>
			<button class="btn btn-ghost" on:click={fetchDeployments}>Refresh history</button>
		</div>
	{/if}
</div>

<div class="page-content">
	{#if placementId && placementApp === id && !restoring && !restored}
		{@const attempt = deployments.find(row => row.id === placementId)}
		<div class="placement-status card" role="status">
			<strong>Reviewed deployment <code>{placementId.slice(0, 8)}</code></strong>
			{#if attempt?.status === 'Success'}
				{@const step = reviewedStep(placementId, receipts, verifications)}
				<p>Deployment succeeded. Check the signed receipt for this exact deployment.</p>
				{#if step === 'missing'}
					<p>No matching receipt yet. Refresh history before trying another deployment.</p>
				{:else if step === 'routes'}
					<p>Signature verified. Check both HTTPS addresses from outside your network. Confirm the expected revision on each one.</p>
					<details>
						<summary>Try a second release within seven days</summary>
						<p>Keep the time of your first healthy result privately. Return to this app in a separate session, choose a different known-good revision, then verify its new receipt and both addresses again.</p>
						<p>A retry of this deployment does not count. Kaien sends no exercise results.</p>
					</details>
				{:else}
					{#if step === 'blocked'}
						<p>Could not verify this receipt. Check the signing key and deployment history before continuing.</p>
					{/if}
					<button class="btn btn-ghost" disabled={step === 'checking'} on:click={() => verifyReceipt(placementId)}>
						{step === 'checking' ? 'Verifying…' : 'Verify this receipt'}
					</button>
				{/if}
				<a href="/apps/{id}">Open app</a> · <a href="/apps/new">Deploy another app</a>
			{:else if attempt?.status === 'Failed'}
				<p>Deployment failed. Inspect its log and the registered app before retrying.</p>
				<button class="btn btn-ghost" on:click={() => toggleLogs(placementId)}>{expandedId === placementId ? 'Hide deployment log' : 'View deployment log'}</button>
			{:else}
				<p>{tracking || loading ? 'Checking the reviewed deployment…' : 'No final result yet. Refresh history before trying another deployment.'}</p>
			{/if}
		</div>
	{/if}
	{#if notice}<p role="status">{notice}</p>{/if}
	{#if error}
		<div class="error-banner">{error}</div>
	{/if}

	{#if loading}
		<p style="color:var(--text-muted)">Loading deployments...</p>
	{:else if deployments.length === 0}
		<div class="empty-state card">
			<p>No deployments yet.</p>
		</div>
	{:else}
		<div class="deploy-table card">
			<table>
				<thead>
					<tr>
						<th>Time</th>
						<th>Status</th>
						<th>Trigger</th>
						{#if $developer}<th>Image</th><th>Deployment ID</th>{/if}
						<th>Logs</th>
					</tr>
				</thead>
				<tbody>
					{#each deployments as deploy}
						<tr class="deploy-row" class:expanded={expandedId === deploy.id}>
							<td>{formatDate(deploy.started_at)}</td>
							<td>
								<span class="badge badge-{statusBadge(deploy.status)}">
									{typeof deploy.status === 'string' ? deploy.status : deploy.status?.type || 'Unknown'}
								</span>
							</td>
							<td>{deploymentTrigger(deploy.trigger)}</td>
							{#if $developer}<td class="mono">{deploy.image || 'Source build'}</td><td><code>{deploy.id}</code></td>{/if}
							<td><button class="btn btn-ghost" aria-expanded={expandedId === deploy.id} on:click={() => toggleLogs(deploy.id)}>{expandedId === deploy.id ? 'Hide logs' : 'View logs'}</button></td>
						</tr>
						{#if expandedId === deploy.id}
							<tr class="logs-row">
								<td colspan={$developer ? 6 : 4}>
									<div class="log-terminal">
										{#if logsLoading[deploy.id]}
											<span class="muted">Loading logs...</span>
										{:else}
											{logs[deploy.id]}
										{/if}
									</div>
								</td>
							</tr>
						{/if}
					{/each}
				</tbody>
			</table>
		</div>
	{/if}
</div>

<section class="page-content" aria-labelledby="receipts-heading">
	<h2 id="receipts-heading">Signed deployment receipts</h2>
	{#if receipts.length === 0 && !loading}
		<p>No signed receipts recorded for this app.</p>
	{/if}
	{#each receipts as receipt (receipt.id)}
		<div class="card panel-card">
			<p>{formatDate(receipt.deployed_at)}{#if $developer} · {receipt.image_ref}{/if}</p>
			<p>Receipt <code>{receipt.id}</code></p>
			{#if receipt.trigger?.type === 'DengelPublication'}<p>Trigger · Dengel Git publication</p>{/if}
			{#if receipt.commit}<p>Commit <code>{receipt.commit}</code></p>{/if}
			{#if $developer}
				{@const resolved = priorSource(receipt)}
				{#if resolved}<GitRevision git={resolved.git} />{/if}
				<p>Image digest <code>{receipt.image_digest ?? 'Unavailable'}</code></p>
			{/if}
			<button class="btn btn-ghost" disabled={verifications[receipt.id] === 'Verifying…'} on:click={() => verifyReceipt(receipt.id)}>Verify signature</button>
			<span role="status">{verifications[receipt.id] ?? ''}</span>
		</div>
	{/each}
</section>

<style>
	.placement-status { padding: 16px; margin-bottom: 16px; overflow-wrap: anywhere; }
	.placement-status p { margin: 8px 0; }
	.header-row { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-start; justify-content: space-between; }
	.header-row h1 { margin-bottom: 2px; }
	.header-row p { margin: 0; }
	.header-row a { color: var(--text-muted); font-size: 13px; }
	
	.deploy-table { overflow: auto; }
	.header-actions { margin-top: 20px; }
	.header-actions button { min-height: 46px; }
	.panel-card { overflow-wrap: anywhere; }
	.deploy-table code { overflow-wrap: anywhere; }
	.deploy-table button { min-height: 44px; }
	table { width: 100%; border-collapse: collapse; }
	th { text-align: left; padding: 10px 16px; font-size: 11px; font-weight: 600;
		color: var(--text-muted); text-transform: uppercase; letter-spacing: 0.05em;
		border-bottom: 1px solid var(--border); }
	td { padding: 12px 16px; border-bottom: 1px solid var(--border); font-size: 13px; }
	
	.deploy-row { transition: background 0.1s; }
	.deploy-row:hover { background: var(--bg); }
	.deploy-row.expanded { background: var(--bg); border-bottom: none; }
	.deploy-row.expanded td { border-bottom: none; }
	
	.mono { font-family: var(--font-mono); font-size: 12px; color: var(--text-muted); }
	
	.logs-row td { padding: 0 16px 16px 16px; background: var(--bg); }
	.log-terminal {
		background: #0d0d0d;
		color: #e2e2e2;
		font-family: 'JetBrains Mono', 'Fira Code', monospace;
		font-size: 12px;
		line-height: 1.65;
		padding: 16px;
		border-radius: var(--radius);
		max-height: 400px;
		overflow-y: auto;
		white-space: pre-wrap;
		word-break: break-all;
	}
	.muted { color: #555; }
	.empty-state { padding: 40px; text-align: center; color: var(--text-muted); }
	.placement-status details { margin: 12px 0; }
	.placement-status summary { cursor: pointer; font-weight: 600; }
</style>
