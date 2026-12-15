<script lang="ts">
	import { page } from '$app/state';
	import { onMount, onDestroy } from 'svelte';

	$: id = page.params.id;
	let lines: string[] = [];
	let es: EventSource | null = null;
	let logEl: HTMLElement;

	onMount(() => {
		es = new EventSource(`/api/apps/${id}/logs`);
		es.onmessage = (e) => {
			if (e.data.trim()) {
				lines = [...lines.slice(-500), e.data]; // keep last 500 lines
				requestAnimationFrame(() => {
					logEl?.scrollTo(0, logEl.scrollHeight);
				});
			}
		};
	});

	onDestroy(() => es?.close());
</script>

<svelte:head><title>Logs — Kaien</title></svelte:head>

<div class="page-header">
	<h1>Logs</h1>
	<p><a href="/apps/{id}">← Back to app</a></p>
</div>

<div class="page-content">
	<div class="log-terminal" bind:this={logEl}>
		{#if lines.length === 0}
			<span class="muted">Waiting for log output...</span>
		{:else}
			{#each lines as line}
				<div class="log-line">{line}</div>
			{/each}
		{/if}
	</div>
</div>

<style>
	.log-terminal {
		background: #0d0d0d;
		color: #e2e2e2;
		font-family: 'JetBrains Mono', 'Fira Code', monospace;
		font-size: 12px;
		line-height: 1.65;
		padding: 20px;
		border-radius: var(--radius);
		height: calc(100vh - 200px);
		overflow-y: auto;
		white-space: pre-wrap;
		word-break: break-all;
	}
	.log-line { padding: 1px 0; }
	.muted { color: #555; }
</style>
