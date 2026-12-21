<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';
	import type { FleetHost } from '../../servers/fleet.ts';
	import { recoveryTargets, type RecoveryPlan } from './recovery';

	let { appId, sourceId, onApplied }: { appId: string; sourceId: string; onApplied: () => void } = $props();
	let hosts = $state<FleetHost[]>([]);
	let target = $state('');
	let plan = $state<RecoveryPlan | null>(null);
	let evidence = $state('');
	let error = $state('');
	let message = $state('');
	let busy = $state(false);
	let fleetError = $state(false);
	let targets = $derived(recoveryTargets(hosts, sourceId));
	let activeSource = $derived(hosts.some(host => host.id === sourceId && !host.local && host.maintenance));
	let valid = $derived(!!plan && plan.app_id === appId && plan.source_id === sourceId &&
		plan.target_id === target && targets.some(host => host.id === target));

	async function refresh() {
		try {
			const result = await api.get('/api/fleet');
			hosts = result.hosts;
			fleetError = false;
			if (target && !recoveryTargets(hosts, sourceId).some(host => host.id === target)) {
				target = '';
				plan = null;
				evidence = '';
			}
		} catch {
			fleetError = true;
		}
	}

	onMount(() => {
		void refresh();
		const interval = setInterval(refresh, 30000);
		return () => clearInterval(interval);
	});

	function changed() {
		plan = null;
		evidence = '';
		error = '';
		message = '';
	}

	async function prepare() {
		if (!target || fleetError || busy) return;
		const selected = target;
		busy = true;
		changed();
		try {
			const result: RecoveryPlan = await api.post(`/api/apps/${appId}/recovery/prepare`, { target_id: selected });
			if (target === selected && result.app_id === appId && result.source_id === sourceId && result.target_id === selected) plan = result;
			else error = 'Recovery selection changed. Prepare a new review.';
		} catch (cause) {
			error = String(cause);
			await refresh();
		} finally { busy = false; }
	}

	async function apply() {
		if (!plan || !valid || !evidence.trim() || fleetError || busy) return;
		if (!confirm('Confirm the source has been externally fenced and rebind this app?')) return;
		busy = true;
		error = '';
		try {
			const result: RecoveryPlan = await api.post(`/api/apps/${appId}/recovery/${plan.id}/apply`, {
				confirm: true, fence_evidence: evidence.trim()
			});
			plan = null;
			evidence = '';
			message = result.applied_at ? 'Rebound. The app is stopped. Deploy explicitly when ready.' : 'Recovery response did not confirm application. Refresh app state before retrying.';
			onApplied();
		} catch (cause) {
			error = String(cause);
			await refresh();
		} finally { busy = false; }
	}
</script>

{#if activeSource}
	<section class="card recovery">
		<h3>Recover to another host</h3>
		<p>Verify the application state backup separately. Before applying, externally fence the source by powering it off or stopping and removing all app containers. A reachable source agent must independently attest that none remain. An unreachable source requires operator-confirmed external fencing.</p>
		{#if fleetError}<p role="alert">Fleet refresh failed. Refresh before continuing.</p>{/if}
		<button class="btn btn-ghost" onclick={refresh} disabled={busy}>Refresh fleet</button>
		<label>Destination
			<select class="input" bind:value={target} onchange={changed} disabled={busy}>
				<option value="">Select a verified host</option>
				{#each targets as host (host.id)}<option value={host.id}>{host.name} ({host.id})</option>{/each}
			</select>
		</label>
		{#if !targets.length}<p>No eligible destinations available.</p>{/if}
		<button class="btn btn-ghost" onclick={prepare} disabled={!target || fleetError || busy}>Prepare review</button>
		{#if plan && valid}
			<div class="review">
				<p>Source key: <code>{plan.source_key}</code> ({plan.source_id})</p>
				<p>Destination key: <code>{plan.target_key}</code> ({plan.target_id})</p>
				<p>Image: <code>{plan.image_digest}</code></p>
				<p>Current receipt: <code>{plan.receipt_id}</code></p>
				<p>Domain: {plan.domain}</p>
				<label>External fencing evidence
					<textarea class="input" bind:value={evidence} disabled={busy} placeholder="Describe how you fenced and verified the source"></textarea>
				</label>
				<p>Applying rebinds the app and leaves it stopped. Record the source fence before continuing.</p>
				<button class="btn btn-primary" onclick={apply} disabled={!evidence.trim() || fleetError || busy}>Confirm rebind</button>
			</div>
		{/if}
		{#if error}<p role="alert">{error}</p>{/if}
		{#if message}<p role="status">{message}</p>{/if}
	</section>
{/if}

<style>
	.recovery { padding: 20px; margin-bottom: 16px; }
	p, label { font-size: 13px; overflow-wrap: anywhere; }
	label { display: grid; gap: 6px; margin: 12px 0; }
	.review { margin-top: 16px; border-top: 1px solid var(--border); padding-top: 12px; }
</style>
