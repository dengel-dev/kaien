<script lang="ts">
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import { placementRequest, formatCost, placementSummary, missingCosts, type Architecture, type Currency, type FleetHost,
		type OfferInput, type PlacementInput, type PlacementReview } from './placement.ts';

	export let initialApp: PlacementInput['app'];
	export let busy = false;
	let app = { ...initialApp };
	let demand: PlacementInput['demand'] = { memory_mb: 1024, disk_gb: 10, cpu_percent: 10, architecture: 'amd64', region: '' };
	let currency: Currency = 'EUR';
	let hosts: FleetHost[] = [];
	let offers: OfferInput[] = [];
	let loading = true;
	let comparing = false;
	let review: PlacementReview | null = null;
	let error = '';
	let version = 0;
	let alive = true;
	let deadline = 0;
	let expiry: ReturnType<typeof setTimeout>;
	let accepted = '';

	function expire() {
		invalidate();
		error = 'This comparison expired. Compare servers again to refresh capacity and review the costs.';
	}

	onMount(() => {
		const controller = new AbortController();
		void (async () => {
			try {
				const fleet: { hosts: FleetHost[] } = await api.get('/api/fleet', controller.signal);
				if (!Array.isArray(fleet.hosts)) throw new Error('Invalid fleet response.');
				hosts = fleet.hosts;
				offers = hosts.map(host => ({ id: host.id, region: '', base: '', extra: '', traffic: '' }));
			} catch (e) {
				if (!controller.signal.aborted) error = e instanceof Error ? e.message : 'Could not load servers.';
			} finally {
				if (!controller.signal.aborted) loading = false;
			}
		})();
		return () => { alive = false; clearTimeout(expiry); controller.abort(); };
	});

	function invalidate() {
		clearTimeout(expiry);
		version++;
		review = null;
		error = '';
	}
	async function compare() {
		if (loading || comparing || busy || accepted) return;
		invalidate();
		const current = version;
		// Start before the request so transport time cannot extend a review.
		const expires = Date.now() + 120_000;
		comparing = true;
		try {
			const body = placementRequest({ app, demand, currency, offers });
			const result: PlacementReview = await api.post('/api/placement/preview', body);
			if (alive && current === version) {
				if (!Array.isArray(result.hosts)) throw new Error('Invalid comparison response.');
				if (result.review && Date.now() >= expires) return expire();
				review = result;
				if (result.review) {
					deadline = expires;
					expiry = setTimeout(expire, Math.max(0, deadline - Date.now()));
				}
			}
		} catch (e) {
			if (alive && current === version) error = e instanceof Error ? e.message : 'Could not compare servers.';
		} finally {
			comparing = false;
		}
	}
	async function deploy() {
		if (busy || comparing || !review?.review || !review.recommended) return;
		if (Date.now() >= deadline) return expire();
		const token = review.review;
		clearTimeout(expiry);
		review = null;
		busy = true;
		error = '';
		try {
			const result: { app_id: string; deployment_id: string } = await api.post('/api/placement/deploy', { review: token });
			accepted = '/apps/' + encodeURIComponent(result.app_id) + '/deployments?placement=' + encodeURIComponent(result.deployment_id);
			if (alive) await goto(accepted);
		} catch (e) {
			review = null;
			if (!accepted) {
				error = (e instanceof Error ? e.message : 'Could not confirm the deployment.') +
					' Check Apps before comparing again. Registration may have succeeded.';
			}
		} finally {
			busy = false;
		}
	}
</script>

<section class="placement">
	<h2>Where can this app run?</h2>
	<p>Choose the lowest added monthly cost for one stateless image. You confirm before Kaien deploys. Automatic deployments stay off.</p>
	{#if error}<div class="error-banner" role="alert">{error}</div>{/if}
	{#if accepted}
		<p role="status">Deployment queued. <a href={accepted}>Track this deployment</a> before starting another.</p>
	{:else}
	<form on:submit|preventDefault={compare} on:input={invalidate} on:change={invalidate}>
		<fieldset disabled={busy}>
			<legend>Application</legend>
			<div class="grid">
				<label>App name <input required pattern="[a-z0-9-]+" bind:value={app.name} /></label>
				<label>Domain <input required bind:value={app.domain} /></label>
				<label>Image <input required placeholder="nginx" bind:value={app.image} /></label>
				<label>Tag <input required placeholder="latest" bind:value={app.tag} /></label>
				<label>Container port <input type="number" min="1" max="65535" required bind:value={app.port} /></label>
			</div>
		</fieldset>
		<fieldset disabled={busy}>
			<legend>Required capacity</legend>
			<div class="grid">
				<label>Memory (MiB) <input type="number" min="1" step="1" required bind:value={demand.memory_mb} /></label>
				<label>Disk (GiB) <input type="number" min="1" step="1" required bind:value={demand.disk_gb} /></label>
				<label>CPU (% of whole host) <input type="number" min="1" max="90" step="1" required bind:value={demand.cpu_percent} /></label>
				<label>Architecture
					<select bind:value={demand.architecture}><option value="amd64">amd64</option><option value="arm64">arm64</option></select>
				</label>
				<label>Required region (optional) <input placeholder="Any region" bind:value={demand.region} /></label>
			</div>
			<p class="hint">These are estimates, not runtime limits. Allow for peak load and image unpacking. Kaien keeps a 10% margin and checks the root disk. Verify space separately if Docker stores data elsewhere. You supply region labels.</p>
		</fieldset>
		<fieldset disabled={busy}>
			<legend>Existing server costs</legend>
			<label class="currency">Currency
				<select bind:value={currency}><option>EUR</option><option>USD</option><option>GBP</option></select>
			</label>
			<p class="hint">Enter monthly costs in {currency}. Leave unknown costs blank. Enter 0 for extra and traffic costs when spare capacity adds no cost.</p>
			{#if loading}<p>Loading servers...</p>{/if}
			{#if !loading && hosts.length === 0}<p>No servers available for comparison.</p>{/if}
			{#each offers as offer, i (offer.id)}
				<div class="offer">
					<strong>{hosts[i]?.name ?? offer.id}</strong>
					<small>Architecture: {hosts[i]?.sample?.metrics?.architecture ?? 'Unknown'}</small>
					<div class="grid">
						<label>Server region <input placeholder="Region label" bind:value={offer.region} /></label>
						<label>Current bill (optional) <input inputmode="decimal" placeholder="Unknown" bind:value={offer.base} /></label>
						<label>Extra monthly cost <input inputmode="decimal" placeholder="Unknown" bind:value={offer.extra} /></label>
						<label>Additional traffic cost <input inputmode="decimal" placeholder="Unknown" bind:value={offer.traffic} /></label>
					</div>
				</div>
			{/each}
		</fieldset>
		<button class="btn btn-primary" type="submit" disabled={loading || comparing || busy || !hosts.length}>
			{comparing ? 'Comparing...' : 'Compare servers'}
		</button>
	</form>
	{#if review}
		<div class="results" aria-live="polite">
			<h3>Review comparison</h3>
			{#if review.recommended}
				<p class="summary">{placementSummary(review, currency)}</p>
				<p>Kaien ranks the extra cost you entered, including traffic. The monthly total includes the existing bill for that server.</p>
			{/if}
			{#if review.incomplete}<p>Coverage is incomplete. Some hosts or costs could not be evaluated.</p>{/if}
			{#if review.tied}<p>Multiple servers have tied costs. The server ID breaks the tie. You can also register manually.</p>{/if}
			{#each review.hosts as host (host.id)}
				<div class="result">
					<strong>{host.name}{host.id === review.recommended ? ' - Recommended' : ''}</strong>
					{#if host.reason}
						<p>{host.reason}</p>
					{:else if host.added === null}
						<p>{missingCosts(offers.find(offer => offer.id === host.id))}</p>
					{/if}
					<p>Added monthly cost {formatCost(host.added, currency)} · Estimated monthly total {formatCost(host.total, currency)}</p>
					{#if host.warning}<p>{host.warning}</p>{/if}
				</div>
			{/each}
			{#if review.recommended}
				<p>Deploy <strong>{app.image}:{app.tag}</strong> on port {app.port} for {app.domain}. Confirm within two minutes of comparing. Kaien checks the server again before deployment.</p>
			{:else}
				<p>No eligible server has a complete additional cost. Check the exclusions or enter missing costs and compare again.</p>
			{/if}
			<button class="btn btn-primary" type="button" disabled={busy || !review.review || !review.recommended} on:click={deploy}>
				{busy ? 'Queuing deployment...' : 'Confirm and deploy'}
			</button>
		</div>
	{/if}
	{/if}
</section>

<style>
	.placement { display: grid; gap: 14px; }
	h2, h3, p { margin: 0; }
	fieldset { min-width: 0; border: 1px solid var(--border); border-radius: var(--radius); padding: 14px; margin: 0 0 16px; }
	legend, strong { font-weight: 600; }
	.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 170px), 1fr)); gap: 12px; }
	label { display: flex; min-width: 0; flex-direction: column; gap: 5px; font-size: 13px; }
	input, select { box-sizing: border-box; width: 100%; min-width: 0; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius); background: white; font: inherit; }
	.currency { max-width: 160px; }
	.hint, small { color: var(--text-muted); font-size: 12px; margin: 8px 0; }
	.offer, .result { border-top: 1px solid var(--border); padding: 12px 0; }
	.offer small { display: block; }
	.results { border: 1px solid var(--border); border-radius: var(--radius); padding: 16px; display: grid; gap: 10px; }
	.summary { font-weight: 600; overflow-wrap: anywhere; }
	.result p { margin-top: 4px; overflow-wrap: anywhere; }
	button { cursor: pointer; }
	button:disabled { cursor: default; }
</style>
