<script lang="ts">
	import { Handle, Position } from '@xyflow/svelte';

	let { data }: { data: any } = $props();

	let cpuPercent = $derived(data.cpu_percent ?? 0);
	let memPercent = $derived(
		data.memory_limit_mb > 0
			? (data.memory_used_mb / data.memory_limit_mb) * 100
			: 0
	);
	let isRunning = $derived(data.status?.state === 'Running');
	let isWarning = $derived(isRunning && (cpuPercent > 80 || memPercent > 85));
	let isCritical = $derived(!isRunning);
	let imageShort = $derived(
		(data.image ?? '').split(':')[0].split('/').pop() ?? ''
	);
</script>

<div
	class="cnode"
	class:running={isRunning && !isWarning}
	class:warning={isWarning}
	class:critical={isCritical}
>
	<Handle type="target" position={Position.Left} />

	<div class="cnode-header">
		<div class="dot" class:green={isRunning && !isWarning} class:amber={isWarning} class:red={isCritical}></div>
		<span class="cnode-name" title={data.name}>{data.name}</span>
	</div>

	<div class="cnode-image">{imageShort}</div>

	{#if data.kaien_domain}
		<div class="cnode-domain">⬡ {data.kaien_domain}</div>
	{/if}

	<div class="metric">
		<span class="mlabel">CPU</span>
		<div class="bar"><div class="fill" class:high={cpuPercent > 80} style="width:{Math.min(cpuPercent,100)}%"></div></div>
		<span class="mval">{cpuPercent.toFixed(1)}%</span>
	</div>

	<div class="metric">
		<span class="mlabel">MEM</span>
		<div class="bar"><div class="fill" class:high={memPercent > 85} style="width:{Math.min(memPercent,100)}%"></div></div>
		<span class="mval">{data.memory_used_mb}MB</span>
	</div>

	{#if data.ports?.length}
		<div class="ports">
			{#each data.ports.slice(0, 3) as p}
				<span class="port-chip">{p.container_port}</span>
			{/each}
			{#if data.ports.length > 3}
				<span class="port-chip muted">+{data.ports.length - 3}</span>
			{/if}
		</div>
	{/if}

	<Handle type="source" position={Position.Right} />
</div>

<style>
	.cnode {
		background: #fff;
		border: 1.5px solid var(--border, #e8e8e8);
		border-radius: 8px;
		padding: 10px 12px;
		min-width: 180px;
		font-family: 'Inter', sans-serif;
		cursor: pointer;
		transition: box-shadow 0.15s, border-color 0.15s;
		user-select: none;
	}
	.cnode:hover { box-shadow: 0 4px 14px rgba(0,0,0,0.12); }
	.cnode.warning  { border-color: #f59e0b; }
	.cnode.critical { border-color: #ef4444; background: #fff8f8; }

	.cnode-header {
		display: flex;
		align-items: center;
		gap: 6px;
		margin-bottom: 3px;
	}

	.dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		flex-shrink: 0;
	}
	.dot.green { background: #22c55e; }
	.dot.amber { background: #f59e0b; }
	.dot.red   { background: #ef4444; }

	.cnode-name {
		font-size: 12px;
		font-weight: 600;
		color: #111;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
		max-width: 145px;
	}

	.cnode-image { font-size: 10px; color: #9ca3af; margin-bottom: 6px; }
	.cnode-domain { font-size: 10px; color: #6366f1; margin-bottom: 5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }

	.metric { display: flex; align-items: center; gap: 5px; margin-bottom: 3px; }
	.mlabel { font-size: 9px; color: #9ca3af; width: 26px; text-transform: uppercase; }
	.bar { flex: 1; height: 4px; background: #f3f4f6; border-radius: 2px; overflow: hidden; }
	.fill { height: 100%; background: #22c55e; border-radius: 2px; transition: width 0.6s ease; }
	.fill.high { background: #ef4444; }
	.mval { font-size: 9px; color: #6b7280; width: 36px; text-align: right; }

	.ports { display: flex; gap: 4px; flex-wrap: wrap; margin-top: 5px; }
	.port-chip {
		font-size: 9px;
		background: #f9fafb;
		border: 1px solid #e5e7eb;
		border-radius: 3px;
		padding: 1px 5px;
		color: #6b7280;
	}
	.port-chip.muted { color: #9ca3af; }
</style>
