<script lang="ts">
	import { page } from '$app/state';
	import { onMount, onDestroy } from 'svelte';
	import { api } from '#lib/api.ts';

	$: id = page.params.id;
	let server: any = null;
	let metricsHistory: any[] = [];
	let loading = true;
	let error = '';
	let interval: any;
	let probe = '';
	let probing = false;

	async function ping() {
		probing = true;
		probe = '';
		try {
			const result = await api.post(`/api/servers/${id}/ping`, {});
			probe = `Healthy in ${result.latency_ms} ms`;
		} catch (err: any) {
			probe = err.message || 'Health check failed';
		} finally {
			probing = false;
		}
	}

	onMount(async () => {
		try {
			server = await api.get(`/api/servers/${id}`);
			await fetchMetrics();
			
			// Poll every 30s
			interval = setInterval(fetchMetrics, 30000);
		} catch (err: any) {
			error = err.message || 'Failed to load server data';
		} finally {
			loading = false;
		}
	});

	onDestroy(() => {
		if (interval) clearInterval(interval);
	});

	async function fetchMetrics() {
		try {
			metricsHistory = await api.get(`/api/servers/${id}/metrics/history`);
		} catch (err: any) {
			console.error("Failed to load metrics", err);
		}
	}

	$: latestMetrics = metricsHistory.length > 0 ? metricsHistory[metricsHistory.length - 1] : null;

	// Simple SVG Sparkline for CPU
	// CPU values are 0-100. We map them to an SVG height of 40px.
	$: sparklinePoints = (() => {
		if (metricsHistory.length === 0) return '';
		
		// History is oldest-to-newest.
		// If we have fewer than 60 readings, pad the left with 0s so the graph still aligns right
		const maxPoints = 60;
		const padded = Array(maxPoints).fill(0);
		for (let i = 0; i < metricsHistory.length; i++) {
			padded[maxPoints - metricsHistory.length + i] = metricsHistory[i].cpu_percent;
		}

		const width = 300;
		const height = 40;
		const step = width / (maxPoints - 1);
		
		return padded.map((val, i) => {
			const x = i * step;
			const y = height - (Math.min(100, Math.max(0, val)) / 100) * height;
			return `${x},${y}`;
		}).join(' ');
	})();
</script>

<svelte:head><title>{server?.name || 'Server'} — Kaien</title></svelte:head>

<div class="page-header">
	<div class="header-row">
		<div>
			<h1>{server?.name || 'Loading...'}</h1>
			<p><a href="/servers">← Back to servers</a></p>
		</div>
		<div class="header-actions">
			<span role="status">{probe}</span>
			<button class="btn btn-ghost" on:click={ping} disabled={probing || !server}>{probing ? 'Checking...' : 'Ping agent'}</button>
		</div>
	</div>
</div>

<div class="page-content">
	{#if error}
		<div class="error-banner">{error}</div>
	{/if}

	{#if loading}
		<p style="color:var(--text-muted)">Loading metrics...</p>
	{:else if !latestMetrics}
		<div class="empty-state card">
			<p>No metrics collected yet. Waiting for health monitor loop...</p>
		</div>
	{:else}
		<div class="metrics-grid">
			<div class="metric-card card">
				<div class="metric-label">CPU Usage</div>
				<div class="metric-value">{latestMetrics.cpu_percent.toFixed(1)}%</div>
				<div class="sparkline-container">
					<svg viewBox="0 0 300 40" preserveAspectRatio="none" class="sparkline">
						<polyline points={sparklinePoints} fill="none" stroke="var(--primary)" stroke-width="2" stroke-linejoin="round" />
					</svg>
				</div>
			</div>

			<div class="metric-card card">
				<div class="metric-label">Memory</div>
				<div class="metric-value">
					{latestMetrics.memory_used_mb.toFixed(0)} MB / {latestMetrics.memory_total_mb.toFixed(0)} MB
				</div>
				<div class="progress-bar-bg">
					<div 
						class="progress-bar-fill" 
						style="width: {Math.min(100, (latestMetrics.memory_used_mb / (latestMetrics.memory_total_mb || 1)) * 100)}%"
					></div>
				</div>
				<div class="metric-subtext">
					{((latestMetrics.memory_used_mb / (latestMetrics.memory_total_mb || 1)) * 100).toFixed(1)}% used
				</div>
			</div>

			<div class="metric-card card">
				<div class="metric-label">Disk</div>
				<div class="metric-value">
					{latestMetrics.disk_used_gb.toFixed(1)} GB / {latestMetrics.disk_total_gb.toFixed(1)} GB
				</div>
				<div class="progress-bar-bg">
					<div 
						class="progress-bar-fill disk-fill" 
						style="width: {Math.min(100, (latestMetrics.disk_used_gb / (latestMetrics.disk_total_gb || 1)) * 100)}%"
					></div>
				</div>
				<div class="metric-subtext">
					{((latestMetrics.disk_used_gb / (latestMetrics.disk_total_gb || 1)) * 100).toFixed(1)}% used
				</div>
			</div>

			<div class="metric-card card">
				<div class="metric-label">Containers</div>
				<div class="metric-value" style="font-size: 32px; margin-top: 10px;">
					{latestMetrics.container_count}
				</div>
				<div class="metric-subtext" style="margin-top: 10px;">
					Running containers detected
				</div>
			</div>
		</div>
	{/if}
</div>

<style>
	.header-row { display: flex; flex-wrap: wrap; gap: 12px; align-items: flex-start; justify-content: space-between; }
	.header-row h1 { margin-bottom: 2px; }
	.header-row p { margin: 0; }
	.header-row a { color: var(--text-muted); font-size: 13px; }
	.header-actions { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding-top: 4px; }
	
	.metrics-grid {
		display: grid;
		grid-template-columns: repeat(2, 1fr);
		gap: 20px;
	}
	
	.metric-card {
		padding: 24px;
		display: flex;
		flex-direction: column;
	}
	
	.metric-label {
		font-size: 11px; font-weight: 600; color: var(--text-muted);
		text-transform: uppercase; letter-spacing: 0.05em; margin-bottom: 12px;
	}
	
	.metric-value {
		font-size: 24px;
		font-weight: 600;
		margin-bottom: 16px;
	}
	
	.metric-subtext {
		font-size: 13px;
		color: var(--text-muted);
		margin-top: 8px;
	}
	
	.sparkline-container {
		width: 100%;
		height: 40px;
		margin-top: auto;
		border-bottom: 1px dashed var(--border);
	}
	
	.sparkline {
		width: 100%;
		height: 100%;
		overflow: visible;
	}
	
	.progress-bar-bg {
		width: 100%;
		height: 8px;
		background: var(--bg);
		border-radius: 4px;
		overflow: hidden;
		margin-top: auto;
	}
	
	.progress-bar-fill {
		height: 100%;
		background: var(--primary);
		border-radius: 4px;
		transition: width 0.3s ease;
	}
	
	.disk-fill {
		background: var(--accent);
	}

	.empty-state { padding: 40px; text-align: center; color: var(--text-muted); }
</style>
