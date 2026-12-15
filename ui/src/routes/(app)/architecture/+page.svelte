<script lang="ts">
	import { SvelteFlow, Background, Controls, MiniMap } from '@xyflow/svelte';
	import '@xyflow/svelte/dist/style.css';
	import { api } from '#lib/api.ts';
	import ContainerNode from '#lib/components/ContainerNode.svelte';
	import AlertBanner from '#lib/components/AlertBanner.svelte';
	import ContainerDetail from '#lib/components/ContainerDetail.svelte';
	import { architectureState } from '#lib/stores/architecture.svelte.ts';

	// ── State ──────────────────────────────────────────────────────────────────
	let nodes = $state<any[]>([]);
	let edges = $state<any[]>([]);
	let alerts = $state<any[]>([]);
	let loading = $state(true);
	let error = $state('');
	let selectedContainer = $state<any>(null);
	let detailOpen = $state(false);

	const nodeTypes = { container: ContainerNode };

	// ── Load + SSE ────────────────────────────────────────────────────────────
	$effect(() => {
		let metricsEs: EventSource | null = null;

		(async () => {
			try {
				const graph = await api.get('/api/architecture');
				nodes = graph.nodes.map(nodeToFlow);
				edges = graph.edges.map(edgeToFlow);
				alerts = graph.alerts ?? [];
				architectureState.alertCount = alerts.length;
			} catch (e: any) {
				error = e?.message ?? 'Failed to load architecture';
			} finally {
				loading = false;
			}
		})();

		metricsEs = new EventSource('/api/architecture/stream');
		metricsEs.onmessage = (e) => {
			try {
				applyMetricsUpdates(JSON.parse(e.data));
			} catch {
				// ignore malformed frames
			}
		};

		return () => metricsEs?.close();
	});

	// ── Helpers ───────────────────────────────────────────────────────────────
	function nodeToFlow(node: any) {
		return {
			id: node.id,
			type: 'container',
			position: node.position,
			data: { ...node },
		};
	}

	function edgeToFlow(edge: any) {
		return {
			id: edge.id,
			source: edge.source,
			target: edge.target,
			label: edge.label,
			style: 'stroke: #e5e7eb; stroke-width: 1.5;',
			labelStyle: 'font-size: 10px; fill: #9ca3af;',
		};
	}

	function applyMetricsUpdates(payload: any) {
		const updates = Array.isArray(payload) ? payload : [payload];
		const byId = new Map(updates.map((update: any) => [update.container_id, update]));
		nodes = nodes.map((n) => {
			const update: any = byId.get(n.id);
			if (!update) return n;
			return {
				...n,
				data: {
					...n.data,
					cpu_percent: update.cpu_percent,
					memory_used_mb: update.memory_used_mb,
					status: { state: update.status },
				},
			};
		});

		const updatedIds = new Set(updates.map((update: any) => update.container_id));
		alerts = [
			...alerts.filter((alert: any) => !updatedIds.has(alert.container_id)),
			...updates.flatMap((update: any) => update.alerts ?? []),
		];
		architectureState.alertCount = alerts.length;
	}

	function handleNodeClick(event: any) {
		selectedContainer = event?.node?.data ?? null;
		if (selectedContainer) detailOpen = true;
	}

	function closeDetail() {
		detailOpen = false;
		selectedContainer = null;
	}
</script>

<svelte:head><title>Architecture — Kaien</title></svelte:head>

<div class="arch-page">
	<!-- Header -->
	<div class="arch-header">
		<div>
			<h1>Architecture</h1>
			<p class="sub">
				{loading ? 'Loading…' : `${nodes.length} containers · ${edges.length} connections`}
			</p>
		</div>
		<div class="header-right">
			<span class="live-label">live</span>
			<div class="live-dot"></div>
		</div>
	</div>

	<!-- Alert banner -->
	{#if alerts.length > 0}
		<AlertBanner {alerts} />
	{/if}

	<!-- Canvas -->
	<div class="canvas-wrap">
		{#if loading}
			<div class="center-msg">Loading containers…</div>
		{:else if error}
			<div class="center-msg error">{error}</div>
		{:else if nodes.length === 0}
			<div class="center-msg muted">No containers found.</div>
		{:else}
			<SvelteFlow
				{nodes}
				{edges}
				{nodeTypes}
				fitView
				onnodeclick={handleNodeClick}
			>
				<Background bgColor="#f8f9fb" patternColor="#e5e7eb" gap={22} />
				<Controls />
				<MiniMap
					nodeColor={(n: any) => {
						const s = n.data?.status?.state;
						if (s === 'Running') return '#22c55e';
						if (s === 'Restarting') return '#f59e0b';
						return '#ef4444';
					}}
				/>
			</SvelteFlow>
		{/if}
	</div>

	<!-- Detail panel -->
	{#if detailOpen && selectedContainer}
		<ContainerDetail container={selectedContainer} onClose={closeDetail} />
	{/if}
</div>

<style>
	.arch-page {
		display: flex;
		flex-direction: column;
		height: 100vh;
		overflow: hidden;
		background: var(--bg, #fafafa);
	}

	.arch-header {
		display: flex;
		justify-content: space-between;
		align-items: center;
		padding: 20px 28px 14px;
		border-bottom: 1px solid var(--border, #e8e8e8);
		flex-shrink: 0;
	}
	.arch-header h1 { font-size: 20px; font-weight: 700; margin: 0 0 2px; color: var(--text, #1a1a1a); }
	.sub { font-size: 12px; color: var(--text-muted, #6b7280); margin: 0; }
	.header-right { display: flex; align-items: center; gap: 6px; }
	.live-label { font-size: 11px; color: var(--text-muted, #6b7280); font-family: 'JetBrains Mono', monospace; }
	.live-dot {
		width: 8px; height: 8px; border-radius: 50%; background: #22c55e;
		animation: pulse 2s infinite;
	}
	@keyframes pulse { 0%, 100% { opacity: 1; } 50% { opacity: 0.35; } }

	.canvas-wrap {
		flex: 1;
		position: relative;
		background: #f8f9fb;
		overflow: hidden;
	}
	.center-msg {
		position: absolute; inset: 0;
		display: flex; align-items: center; justify-content: center;
		font-size: 14px; color: var(--text-muted, #6b7280);
	}
	.center-msg.error { color: #ef4444; }
	.center-msg.muted { color: #9ca3af; }
</style>
