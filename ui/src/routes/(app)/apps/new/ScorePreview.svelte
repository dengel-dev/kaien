<script lang="ts">
	import { api } from '#lib/api.ts';

	type Preview = {
		name: string;
		image: string;
		port: number;
		health_path: string | null;
		variable_keys: string[];
		required_env: string[];
		services: { name: string; kind: string; variable: string }[];
	};

	let preview: Preview | null = null;
	let loading = false;
	let error = '';

	async function validate(file?: File) {
		preview = null;
		error = '';
		if (!file) return;
		if (file.size > 65536) {
			error = 'Select a Score file of at most 64 KiB.';
			return;
		}
		loading = true;
		try {
			const yaml = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
			preview = await api.post('/api/score/preview', { yaml });
		} catch (e) {
			error = e instanceof Error ? e.message : 'Could not validate this Score file.';
		} finally {
			loading = false;
		}
	}
</script>

<p>Kaien sends the file to this server for validation. Use environment placeholders to keep secrets out of the file.</p>
<label>
	Score file
	<input type="file" accept=".yaml,.yml" disabled={loading}
		on:change={(event) => validate(event.currentTarget.files?.[0])} />
</label>
<div aria-live="polite">
	{#if loading}
		<p>Checking workload...</p>
	{:else if error}
		<div class="error-banner" role="alert">{error}</div>
	{:else if preview}
		<h3>Preview for {preview.name}</h3>
		<dl>
			<dt>Image</dt><dd>{preview.image === '.' ? 'Build from checkout' : preview.image}</dd>
			<dt>Container port</dt><dd>{preview.port}</dd>
			<dt>Readiness path</dt><dd>{preview.health_path ?? 'Unspecified'}</dd>
			<dt>Variable names</dt><dd>{preview.variable_keys.join(', ') || 'None'}</dd>
			<dt>Required inputs</dt><dd>{preview.required_env.join(', ') || 'None'}</dd>
			<dt>Service bindings</dt>
			<dd>
				{#each preview.services as service}
					<div>{service.name} ({service.kind}) → {service.variable}</div>
				{:else}
					None
				{/each}
			</dd>
		</dl>
		<div class="next">
			<strong>No changes made.</strong>
			Select <strong>Deploy project</strong> to review and deploy this file, or run <code>kaien deploy .</code> from your checkout.
			{#if preview.required_env.length}
				Provide inputs with <code>--env-file</code>.
			{/if}
			{#if preview.services.length}
				Approve each service with <code>--bind</code> or <code>--provision</code>.
			{/if}
		</div>
	{/if}
</div>

<style>
	p, .next { color: var(--text-muted); line-height: 1.5; font-size: 13px; }
	label { display: grid; gap: 8px; font-size: 13px; font-weight: 500; margin: 20px 0; }
	input {
		width: 100%;
		padding: 12px;
		border: 1px dashed #b7b9ac;
		border-radius: var(--radius);
		background: var(--bg);
		font-size: 13px;
	}
	input::file-selector-button {
		background: white;
		color: var(--primary);
		cursor: pointer;
		border: 1px solid var(--border);
		border-radius: var(--radius);
		margin-right: 12px;
		padding: 7px 12px;
		font: inherit;
		font-weight: 600;
	}
	input::file-selector-button:hover { background: var(--accent); }
	.next { background: var(--bg); border-left: 3px solid var(--accent); padding: 12px; margin: 20px 0 0; }
	code, strong { color: var(--primary); }
	code { white-space: nowrap; font-size: 12px; }
	h3 { font-size: 16px; border-top: 1px solid var(--border); padding-top: 16px; }
	dl { display: grid; grid-template-columns: auto 1fr; gap: 12px 16px; font-size: 13px; }
	dt { color: var(--text-muted); }
	dd { margin: 0; }
	h3, dd, .next { overflow-wrap: anywhere; }
	@media (max-width: 480px) { dl { grid-template-columns: 1fr; gap: 2px; } dt:not(:first-child) { margin-top: 10px; } }
</style>
