<script lang="ts">
	let { alerts }: { alerts: any[] } = $props();

	let critical = $derived(alerts.filter((a: any) => a.severity === 'Critical'));
	let warnings  = $derived(alerts.filter((a: any) => a.severity !== 'Critical'));
	let isCritical = $derived(critical.length > 0);
</script>

{#if alerts.length > 0}
	<div class="banner" class:crit={isCritical}>
		<span class="icon">{isCritical ? '🔴' : '🟡'}</span>
		<div class="content">
			<strong>
				{#if isCritical}
					{critical.length} critical alert{critical.length > 1 ? 's' : ''}
				{:else}
					{warnings.length} warning{warnings.length > 1 ? 's' : ''}
				{/if}
			</strong>
			<ul class="list">
				{#each alerts.slice(0, 3) as a}
					<li><span class="cname">{a.container_name ?? a.container_id}</span> — {a.message}</li>
				{/each}
				{#if alerts.length > 3}
					<li class="more">+{alerts.length - 3} more…</li>
				{/if}
			</ul>
		</div>
	</div>
{/if}

<style>
	.banner {
		display: flex;
		align-items: flex-start;
		gap: 10px;
		padding: 10px 18px;
		background: #fffbeb;
		border-bottom: 1px solid #fcd34d;
		font-size: 12px;
		flex-shrink: 0;
	}
	.banner.crit {
		background: #fff1f2;
		border-color: #fca5a5;
	}
	.content { flex: 1; }
	.icon { font-size: 14px; line-height: 1.6; }
	strong { font-weight: 600; color: #111; }
	.list { margin: 3px 0 0 0; padding: 0; list-style: none; display: flex; flex-direction: column; gap: 2px; }
	.list li { color: #4b5563; }
	.cname { font-weight: 500; color: #111; }
	.more { color: #9ca3af; font-style: italic; }
</style>
