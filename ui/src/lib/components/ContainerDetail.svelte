<script lang="ts">
	import { api } from '#lib/api.ts';

	let { container, onClose }: { container: any; onClose: () => void } = $props();

	let logLines = $state<string[]>([]);
	let logEl: HTMLDivElement | undefined = $state();

	let memPercent = $derived(
		container.memory_limit_mb > 0
			? ((container.memory_used_mb / container.memory_limit_mb) * 100).toFixed(1)
			: '—'
	);
	let stateLabel = $derived(
		typeof container.status?.state === 'string'
			? container.status.state
			: (Object.keys(container.status?.state ?? {})[0] ?? 'Unknown')
	);

	$effect(() => {
		if (!container.app_id) return;
		const es = new EventSource(`/api/apps/${container.app_id}/logs`);
		es.onmessage = (e) => {
			if (!e.data) return;
			logLines = [...logLines.slice(-199), e.data];
			// Auto-scroll
			setTimeout(() => {
				if (logEl) logEl.scrollTop = logEl.scrollHeight;
			}, 0);
		};
		es.onerror = () => {
			es.close(); // container not a Kaien app — stop silently
		};
		return () => es.close();
	});

	async function restart() {
		if (!container.app_id) return;
		await api.post(`/api/apps/${container.app_id}/restart`, {});
	}
</script>

<!-- Backdrop -->
<div
	class="backdrop"
	role="button"
	tabindex="0"
	onclick={onClose}
	onkeydown={(e) => e.key === 'Escape' && onClose()}
></div>

<!-- Panel -->
<aside class="detail-panel">
	<!-- Header -->
	<div class="dh">
		<div>
			<h2 class="dh-name">{container.name}</h2>
			<span class="dh-image">{container.image}</span>
		</div>
		<button class="close-btn" onclick={onClose} aria-label="Close">✕</button>
	</div>

	<!-- Metrics row -->
	<div class="metrics-row">
		<div class="mcard">
			<span class="mc-label">CPU</span>
			<span class="mc-val">{container.cpu_percent.toFixed(1)}%</span>
		</div>
		<div class="mcard">
			<span class="mc-label">Memory</span>
			<span class="mc-val">{container.memory_used_mb} <small>MB</small></span>
		</div>
		<div class="mcard">
			<span class="mc-label">Mem%</span>
			<span class="mc-val">{memPercent}{memPercent !== '—' ? '%' : ''}</span>
		</div>
		<div class="mcard">
			<span class="mc-label">Status</span>
			<span class="mc-val mc-state">{stateLabel}</span>
		</div>
	</div>

	<!-- Domain -->
	{#if container.kaien_domain}
		<div class="dsection inline-row">
			<span class="dlabel">Domain</span>
			<a href="https://{container.kaien_domain}" target="_blank" rel="noopener noreferrer" class="domain-link">
				{container.kaien_domain} ↗
			</a>
		</div>
	{/if}

	<!-- Ports -->
	{#if container.ports?.length}
		<div class="dsection">
			<h3 class="dsection-title">Ports</h3>
			{#each container.ports as p}
				<div class="port-row">
					<code class="port">{p.container_port}/{p.protocol}</code>
					{#if p.host_port}
						<span class="arrow">→</span>
						<code class="port host">{p.host_port}</code>
					{/if}
				</div>
			{/each}
		</div>
	{/if}

	<!-- Networks -->
	{#if container.networks?.length}
		<div class="dsection">
			<h3 class="dsection-title">Networks</h3>
			<div class="network-list">
				{#each container.networks as net}
					<span class="net-chip">{net}</span>
				{/each}
			</div>
		</div>
	{/if}

	<!-- Actions -->
	<div class="dsection">
		{#if container.app_id}
			<button class="btn-restart" onclick={restart}>↺ Restart</button>
		{:else}
			<span class="log-empty">Not managed by Kaien</span>
		{/if}
	</div>

	<!-- Logs -->
	{#if container.app_id}
	<div class="dsection logs-section">
		<h3 class="dsection-title">Live logs <span class="live-dot"></span></h3>
		<div class="log-tail" bind:this={logEl}>
			{#if logLines.length === 0}
				<span class="log-empty">Waiting for output…</span>
			{/if}
			{#each logLines as line}
				<div class="log-line">{line}</div>
			{/each}
		</div>
	</div>
	{/if}
</aside>

<style>
	.backdrop {
		position: fixed;
		inset: 0;
		z-index: 99;
		background: transparent;
	}

	.detail-panel {
		position: fixed;
		right: 0; top: 0; bottom: 0;
		width: 390px;
		background: #fff;
		border-left: 1px solid var(--border, #e8e8e8);
		box-shadow: -6px 0 28px rgba(0,0,0,0.1);
		display: flex;
		flex-direction: column;
		overflow-y: auto;
		z-index: 100;
		font-family: 'Inter', sans-serif;
	}

	.dh {
		display: flex;
		justify-content: space-between;
		align-items: flex-start;
		padding: 20px 20px 16px;
		border-bottom: 1px solid var(--border, #e8e8e8);
		flex-shrink: 0;
	}
	.dh-name { font-size: 15px; font-weight: 700; margin: 0 0 3px; color: #111; }
	.dh-image { font-size: 11px; color: #9ca3af; }

	.close-btn {
		background: none; border: none; font-size: 18px;
		color: #9ca3af; cursor: pointer; line-height: 1; padding: 0;
	}
	.close-btn:hover { color: #111; }

	.metrics-row {
		display: grid;
		grid-template-columns: repeat(4, 1fr);
		border-bottom: 1px solid var(--border, #e8e8e8);
		flex-shrink: 0;
	}
	.mcard {
		padding: 12px 10px;
		display: flex; flex-direction: column; gap: 3px;
		border-right: 1px solid var(--border, #e8e8e8);
	}
	.mcard:last-child { border-right: none; }
	.mc-label { font-size: 9px; text-transform: uppercase; letter-spacing: 0.05em; color: #9ca3af; }
	.mc-val { font-size: 13px; font-weight: 600; color: #111; }
	.mc-val small { font-size: 10px; font-weight: 400; color: #6b7280; }
	.mc-state { font-size: 11px; }

	.dsection {
		padding: 13px 20px;
		border-bottom: 1px solid #f3f4f6;
		flex-shrink: 0;
	}
	.dsection-title {
		font-size: 10px; text-transform: uppercase;
		letter-spacing: 0.05em; color: #9ca3af;
		margin: 0 0 8px; font-weight: 600;
	}
	.inline-row { display: flex; align-items: center; gap: 8px; }
	.dlabel { font-size: 11px; color: #9ca3af; }
	.domain-link { font-size: 12px; color: #6366f1; }

	.port-row { display: flex; align-items: center; gap: 6px; margin-bottom: 4px; }
	.port { font-size: 11px; background: #f9fafb; border: 1px solid #e5e7eb; border-radius: 4px; padding: 2px 6px; }
	.port.host { color: #6366f1; }
	.arrow { color: #d1d5db; }

	.network-list { display: flex; gap: 6px; flex-wrap: wrap; }
	.net-chip { font-size: 11px; background: #f9fafb; border: 1px solid #e5e7eb; border-radius: 4px; padding: 2px 8px; color: #4b5563; }

	.btn-restart {
		width: 100%; background: #111; color: #fff; border: none;
		border-radius: 6px; padding: 9px 16px; font-size: 13px;
		font-weight: 500; cursor: pointer; transition: background 0.12s;
	}
	.btn-restart:hover { background: #1f2937; }

	.logs-section { flex: 1; display: flex; flex-direction: column; min-height: 180px; border-bottom: none; }
	.live-dot {
		display: inline-block; width: 6px; height: 6px; border-radius: 50%;
		background: #22c55e; margin-left: 4px; vertical-align: middle;
		animation: pulse 1.5s infinite;
	}
	@keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.3; } }
	.log-tail {
		flex: 1; background: #0f172a; border-radius: 6px;
		padding: 10px 12px; overflow-y: auto; max-height: 260px;
		font-size: 10px; line-height: 1.7;
		font-family: 'JetBrains Mono', 'Fira Code', monospace;
	}
	.log-line { color: #cbd5e1; white-space: pre-wrap; word-break: break-all; }
	.log-empty { color: #475569; font-style: italic; }
</style>
