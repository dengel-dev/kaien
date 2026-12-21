<script lang="ts">
	import { type FleetHost, measurement, age } from './fleet';
	export let host: FleetHost;
	export let stale = false;
	$: metrics = host.sample?.metrics;
</script>

<div class="card panel">
	<h3>Measured resources</h3>
	<p class="muted">{#if host.sample}{host.sample_stale || stale ? 'Stale sample' : 'Latest sample'} · Age {age(host.sample_age_seconds)} · {host.sample.observed_at}{:else}No sample available{/if}</p>
	<div class="grid">
		<div><small>CPU</small><strong>{measurement(metrics?.cpu_percent, '%', 1)}</strong></div>
		<div><small>Memory used / total</small><strong>{measurement(metrics?.memory_used_mb, 'MB')} / {measurement(metrics?.memory_total_mb, 'MB')}</strong></div>
		<div><small>Disk used / total</small><strong>{measurement(metrics?.disk_used_gb, 'GB', 1)} / {measurement(metrics?.disk_total_gb, 'GB', 1)}</strong></div>
		<div><small>Containers</small><strong>{measurement(metrics?.container_count, '').trim()}</strong></div>
	</div>
</div>
<div class="card panel">
	<h3>Applications</h3>
	<p class="muted">Controller-recorded application states.</p>
	<p>{host.app_counts.registered} registered · {host.app_counts.running} running · {host.app_counts.sleeping} sleeping · {host.app_counts.transitioning} transitioning</p>
	<p class="muted">{host.app_counts.building} building · {host.app_counts.deploying} deploying · {host.app_counts.idle} idle · {host.app_counts.failed} failed · {host.app_counts.stopped} stopped</p>
	<p>Configured memory: {host.app_counts.configured_memory_mb} MB · {host.app_counts.unbounded_apps} unbounded apps</p>
	<p class="muted">Configured limits are not measured usage or reserved capacity.</p>
</div>
<div class="card panel">
	<h3>Jobs and workers</h3>
	{#if host.job_counts}
		<p>{host.job_counts.active_jobs} active jobs · {host.job_counts.active_workers} active workers</p>
		<p class="muted">{host.job_counts.enabled_workers} enabled workers · {host.job_counts.enabled_schedules} enabled schedules</p>
	{:else}
		<p class="muted">Job and worker counts are available for the local controller.</p>
	{/if}
</div>

<style>
	.panel { padding: 20px; margin-bottom: 16px; }
	h3 { margin: 0 0 10px; font-size: 15px; }
	p { margin: 6px 0; font-size: 13px; }
	.muted, small { color: var(--text-muted); }
	.grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(150px, 1fr)); gap: 16px; margin-top: 16px; }
	small, strong { display: block; }
	strong { margin-top: 5px; font-size: 16px; }
</style>
