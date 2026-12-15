<script lang="ts">
	import { developer, setView } from '#lib/deploymentView.ts';
</script>

<div class="view" role="group" aria-label="Deployment view">
	<button type="button" aria-pressed={!$developer} on:click={() => setView(false)}>Guided</button>
	<button type="button" aria-pressed={$developer} on:click={() => setView(true)}>Developer</button>
</div>

<style>
	.view { display: inline-flex; gap: 4px; background: #eff1e9; border-radius: 14px; padding: 4px; }
	button { color: #595e53; background: none; font-weight: 600; border: 1px solid transparent; border-radius: 11px; min-height: 44px; padding: 6px 16px; }
	button[aria-pressed=true] { border-color: #dbe0ce; color: var(--primary); background: white; box-shadow: 0 1px 5px #1f280c1a; }
	button:hover { border-color: #748533; }
</style>
