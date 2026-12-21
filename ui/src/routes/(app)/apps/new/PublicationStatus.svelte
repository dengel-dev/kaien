<script lang="ts">
	import { onMount } from 'svelte';
	import { api } from '#lib/api.ts';
	import { developer } from '#lib/deploymentView.ts';
	import { publicationStatus, sameAutomaticSource, type Source } from './project.ts';

	export let source: Source;
	export let refreshOnMount = false;

	const controller = new AbortController();
	let publication = refreshOnMount ? undefined : source.publication;
	let refreshing = false;
	$: status = publicationStatus(publication);

	onMount(() => {
		if (refreshOnMount) void refresh();
		return () => controller.abort();
	});

	async function refresh() {
		if (refreshing) return;
		refreshing = true;
		try {
			const data = await api.get('/api/projects/sources', controller.signal);
			const current: Source | undefined = data.sources.find((item: Source) => item.name === source.name);
			publication = source.git && sameAutomaticSource(source.git, current?.git) ? current?.publication : undefined;
		} catch {
			publication = undefined;
		} finally {
			refreshing = false;
		}
	}
</script>

<section class:watching={status.state === 'watching'} aria-label="Automatic Git update status">
	<div aria-live="polite">
		<strong>{refreshing ? 'Checking publication status…' : status.label}</strong>
		{#if !refreshing}
			{#if status.state === 'awaiting_approval'}
				<p>Review and publish this configured source once to start automatic updates.</p>
			{:else if status.state === 'watching'}
				<p>Kaien checks for a new publication on main about every minute. Pending proposals stay out.</p>
			{:else if status.state === 'waiting_for_push'}
				<p>Authenticated pushes can be deployed during a configured window.</p>
			{:else if status.state === 'unchanged'}
                <p>Only independent folders changed. The previous release is still serving.</p>
            {:else if status.state === 'deploying'}
				<p>A release is in progress. Check the result before starting another.</p>
			{:else if status.state === 'deferred'}
				<p>The update is saved and will be checked against the branch tip during a deployment window.</p>
				{#if status.pendingCount}<p>Pending authenticated candidates: {status.pendingCount}</p>{/if}
				{#if status.nextWindow}<p>Next window: {status.nextWindow.replace('T', ' ').slice(0, 16)} UTC</p>{/if}
			{:else if status.state === 'review_required'}
				<p>Review this revision before retrying. Later publications can still deploy automatically.</p>
			{:else}
				<p>Kaien couldn’t confirm the publication status. Refresh or check the controller.</p>
			{/if}
			{#if status.serving}<code>Serving commit {$developer ? status.serving : status.serving.slice(0,12)}</code>{/if}
			{#if status.commit && status.commit !== status.serving}
				<code>Candidate commit {$developer ? status.commit : status.commit.slice(0,12)}</code>
			{/if}
			{#if $developer && status.receipt}<code>Serving receipt {status.receipt}</code>{/if}
			{#if $developer && status.job}<code>Job {status.job}</code>{/if}
		{/if}
	</div>
	<div class="links">
		{#if status.job}<a href="/apps/new?job={status.job}">View job</a>{/if}
		<button type="button" disabled={refreshing} on:click={refresh}>Refresh status</button>
	</div>
</section>

<style>
	section { display: grid; gap: 6px; margin: 16px 0; padding: 14px 16px 4px; background: #f7f8f3; color: #151711; border: 1px solid #dce0d4; border-radius: 12px; overflow-wrap: anywhere; }
	.watching { background: #f5fcda; border-color: #b7cd69; }
	section p { margin: 4px 0 0; font-size: 14px; line-height: 1.5; color: #53584d; }
	code { display: block; font-size: 12px; margin-top: 6px; overflow-wrap: anywhere; }
	.links { display: flex; flex-wrap: wrap; align-items: center; gap: 0 20px; }
	button, a { display: inline-flex; align-items: center; min-height: 44px; margin: 0; padding: 0; background: transparent; border: none; color: inherit; font-size: 14px; text-decoration: underline; text-underline-offset: 3px; font-weight: 600; }
</style>
