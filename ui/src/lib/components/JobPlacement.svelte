<script lang="ts">
	let { placement }: { placement?: { server_id: string; agent_key: string } | null } = $props();
</script>

{#if placement}
	<p>Remote host: <strong>{placement.server_id}</strong></p>
	<p class="key">Reviewed agent key: {placement.agent_key}</p>
{/if}

<style>
	p { color: var(--text-muted); font-size: 13px; overflow-wrap: anywhere; }
	.key { font-family: var(--font-mono); }
</style>
