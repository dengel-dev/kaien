<script lang="ts">
	import Operations from './Operations.svelte';
	import Connection from './Connection.svelte';
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';

	let config: any = null;
	let loading = true;
	let error = '';

	// Clipboard state
	let copiedUrl = false;

	onMount(async () => {
		try {
			config = await api.get('/api/system/config');
		} catch (err: any) {
			error = err.message || 'Failed to load system config';
		} finally {
			loading = false;
		}
	});

	function copyUrl() {
		if (!config?.mcp_url) return;
		navigator.clipboard.writeText(config.mcp_url);
		copiedUrl = true;
		setTimeout(() => (copiedUrl = false), 2000);
	}

</script>

<svelte:head><title>Settings — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Settings</h1>
	<p>System configuration and integrations</p>
</div>

<div class="page-content">
	{#if error}
		<div class="error-banner">{error}</div>
	{/if}

	{#if loading}
		<p style="color:var(--text-muted)">Loading config...</p>
	{:else if config}
		<div class="card panel-card" style="margin-bottom: 24px;">
			<h2 style="margin-top: 0; margin-bottom: 8px; font-size: 16px;">System</h2>
			<div class="info-row">
				<span class="label">Kaien Version</span>
				<span class="value">{config.kaien_version}</span>
			</div>
			<div class="info-row">
				<span class="label">Controller Domain</span>
				<span class="value">{config.domain}</span>
			</div>
		</div>

		<div class="card panel-card" style="margin-bottom: 24px;">
			<h2 style="margin-top: 0; margin-bottom: 8px; font-size: 16px;">MCP Integration (AI Agents)</h2>
			<p style="color: var(--text-muted); font-size: 13px; margin-bottom: 20px;">
				Connect AI coding agents like Claude Code or Cursor to this Kaien controller.
			</p>

			<div class="input-group">
				<div class="label-wrapper">
					<label for="mcp-server-url">MCP Server URL</label>
					<span class="description">Add this URL to your AI assistant's MCP configuration.</span>
				</div>
				<div class="copy-input">
					<input id="mcp-server-url" type="text" readonly value={config.mcp_url} class="input" on:focus={(e) => e.currentTarget.select()} />
					<div class="input-actions">
						<button class="btn btn-ghost copy-btn" on:click={copyUrl}>
							{copiedUrl ? 'Copied' : 'Copy'}
						</button>
					</div>
				</div>
			</div>

			<div class="input-group">
				<div class="label-wrapper">
					<span class="field-label">Agent credentials</span>
					<span class="description">Tokens are shown once and only their hashes are stored.</span>
				</div>
				<p class="agent-help"><code>kaien auth add-agent &lt;name&gt; --can read</code></p>
				<p class="description">{config.mcp_agent_count} agent credential(s) registered.</p>
			</div>

		</div>

		<div class="card panel-card">
			<h2 style="margin-top: 0; margin-bottom: 8px; font-size: 16px;">Add a Server Node</h2>
			<p style="color: var(--text-muted); font-size: 13px; margin-bottom: 0px;">
				The automated install script is coming soon. For now, please refer to the 
				<a href="https://dengel.dev/dengel/kaien" target="_blank" rel="noopener" style="color: var(--primary);">Manual Install Guide in the README</a>
				to build and deploy <code>kaien-agent</code>. Once deployed, register the server in the <a href="/servers" style="color: var(--primary);">Servers</a> tab.
			</p>
		</div>
	{/if}
	<Connection />
	<Operations />
</div>

<style>
	
	.info-row { display: flex; padding: 12px 0; border-bottom: 1px solid var(--border); font-size: 13px; }
	.info-row:last-child { border-bottom: none; padding-bottom: 0; }
	.info-row .label { width: 150px; font-weight: 500; color: var(--text-muted); }
	.info-row .value { color: var(--text); font-family: var(--font-mono); }
	
	.input-group { margin-bottom: 24px; }
	.input-group:last-child { margin-bottom: 0; }
	
	.label-wrapper { margin-bottom: 8px; }
	.label-wrapper label, .field-label { display: block; font-size: 13px; font-weight: 500; margin-bottom: 2px; }
	.label-wrapper .description { font-size: 12px; color: var(--text-muted); }
	.agent-help { margin: 0 0 6px; font-size: 13px; }
	
	.copy-input { position: relative; display: flex; align-items: center; }
	.copy-input .input { width: 100%; padding-right: 120px; }
	.input-actions { position: absolute; right: 4px; display: flex; gap: 4px; }
	.copy-btn { padding: 4px 12px; font-size: 12px; height: auto; }
</style>
