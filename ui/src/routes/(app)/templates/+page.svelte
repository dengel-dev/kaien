<script lang="ts">
	import catalog from '../../../../../templates/catalog.json';

	type Kind = 'app' | 'job' | 'worker' | 'service';
	let filter = $state<'all' | Kind>('all');
	let entries = $derived(catalog.templates.filter(t => filter === 'all' || t.kind === filter));
	let verifiedCount = $derived(entries.filter(t => t.verification.status === 'verified').length);
</script>

<svelte:head><title>Templates — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Templates</h1>
	<p>Browse workload starting points and review their requirements.</p>
</div>

<div class="page-content">
	<p class="notice">Catalog entries are descriptive. Review setup and permissions before deploying through the usual workflow.</p>
	<div class="filters">
		<label for="kind">Workload type</label>
		<select id="kind" class="input" bind:value={filter}>
			<option value="all">All types</option>
			<option value="app">Apps</option>
			<option value="job">Jobs</option>
			<option value="worker">Workers</option>
			<option value="service">Services</option>
		</select>
		<span aria-live="polite">{entries.length} {entries.length === 1 ? 'template' : 'templates'} · {verifiedCount} verified</span>
	</div>
	<div class="catalog">
		{#if entries.length === 0}<p class="muted">No templates match this workload type.</p>{/if}
		{#each entries as entry (entry.id)}
			<article class="card panel-card">
				<div class="heading">
					<h2>{entry.title}</h2>
					<span class="badge" class:badge-running={entry.verification.status === 'verified'} class:badge-idle={entry.verification.status !== 'verified'}>{entry.verification.status === 'verified' ? 'Verified' : 'Candidate'}</span>
				</div>
				<p class="muted">{entry.kind} · {entry.version} · {entry.maintainer}</p>
				<p>{entry.summary}</p>
				{#if entry.kind === 'service'}<p class="muted">Private service. Follow its setup instructions.</p>{/if}
				<dl>
					<dt>Source</dt>
					<dd><code>{entry.source.type === 'image' ? entry.source.image : entry.source.path}</code></dd>
					{#if entry.source.type === 'example' && entry.source.image_input}
						<dt>Image input</dt><dd>Published workload image digest required</dd>
					{/if}
					<dt>Suggested limits</dt>
					<dd>{entry.resources.memory_mb} MB · {entry.resources.cpu_millis} mCPU · {entry.resources.pids} PIDs</dd>
					<dt>Permissions</dt>
					<dd>Network: {entry.permissions.network}<br />Secrets: {entry.permissions.secrets.join(', ') || 'None'}<br />Volumes: {entry.permissions.volumes.join(', ') || 'None'}</dd>
					<dt>Health check</dt><dd>{entry.health_check}</dd>
					{#if entry.verification.status === 'verified'}
						<dt>Verification</dt><dd>{entry.verification.tested_version} · {entry.verification.tested_at}<br />{entry.verification.evidence}</dd>
					{:else}
						<dt>Verification</dt><dd>Awaiting clean-host qualification</dd>
					{/if}
				</dl>
				<details>
					<summary>Setup and teardown</summary>
					<h3>Setup</h3>
					<ol>{#each entry.setup as step}<li>{step}</li>{/each}</ol>
					<h3>Teardown</h3>
					<ol>{#each entry.teardown as step}<li>{step}</li>{/each}</ol>
				</details>
			</article>
		{/each}
	</div>
	<section class="card panel-card guide">
		<h2>Contribute a template</h2>
		<p>Edit <code>templates/catalog.json</code> in the Kaien source repository. Use a digest-pinned image or an existing example directory. Include resource limits, minimum permissions and cleanup instructions. Keep secrets out of metadata.</p>
		<p>Run <code>python3 scripts/validate-templates.py</code> and review <code>docs/templates.md</code>. Mark entries verified only after clean-host qualification with recorded evidence.</p>
	</section>
</div>

<style>
	.notice, .muted, .filters span { color: var(--text-muted); }
	.filters { display: flex; flex-wrap: wrap; align-items: center; gap: 12px; margin: 20px 0; }
	.catalog { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 340px), 1fr)); gap: 16px; align-items: start; }
	.heading { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
	h2 { font-size: 19px; margin: 0; }
	h3 { font-size: 14px; margin: 12px 0 0; }
	.muted { margin: 4px 0; font-size: 12px; }
	dl { display: grid; grid-template-columns: 90px minmax(0, 1fr); gap: 10px; font-size: 13px; }
	dt { font-weight: 600; }
	dd { margin: 0; overflow-wrap: anywhere; }
	code { font-size: 12px; overflow-wrap: anywhere; }
	details { border-top: 1px solid var(--border); padding-top: 12px; }
	summary { font-weight: 600; }
	ol { padding-left: 20px; }
	.guide { margin-top: 20px; }
</style>
