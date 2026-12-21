<script lang="ts">
	import { version } from '../../../package.json';
	import { page } from '$app/state';
	import Brand from '#lib/components/Brand.svelte';
	import { architectureState } from '#lib/stores/architecture.svelte.ts';
	import type { Snippet } from 'svelte';

	let { children }: { children: Snippet } = $props();

	const nav = [
		{ href: '/', label: 'Dashboard', path: 'M3 3h7v10H3z M14 3h7v6h-7z M3 17h7v4H3z M14 13h7v8h-7z' },
		{ href: '/apps', label: 'Apps', path: 'M12 2 3 7v10l9 5 9-5V7z M3 7l9 5 9-5 M12 12v10 M7.5 4.5l9 5' },
		{ href: '/templates', label: 'Templates', path: 'M3 3h8v8H3z M15 3h6v8h-6z M3 15h8v6H3z M15 15h6v6h-6z' },
		{ href: '/jobs', label: 'Jobs', path: 'M8 5h8l5 5v10H3V5h5z M8 5V2h8v3 M7 12l3 3-3 3 M13 18h4' },
		{ href: '/previews', label: 'Previews', path: 'M2 12Q12 -3 22 12Q12 27 2 12Z M15 12A3 3 0 1 1 9 12A3 3 0 1 1 15 12Z' },
		{ href: '/servers', label: 'Servers', path: 'M3 4h18v6H3z M3 14h18v6H3z M6 7h1 M6 17h1' },
		{ href: '/architecture', label: 'Architecture', path: 'M9 2h6v5H9z M2 17h6v5H2z M16 17h6v5h-6z M12 7v5 M5 17v-5h14v5' },
		{ href: '/settings', label: 'Settings', path: 'M3 6h4m4 0h10 M3 12h10m4 0h4 M3 18h4m4 0h10 M7 4h4v4H7z M13 10h4v4h-4z M7 16h4v4H7z' },
	];

	let currentPath = $derived(page.url.pathname);
	let alertCount = $derived(architectureState.alertCount);

	function isActive(href: string) {
		return currentPath === href || currentPath.startsWith(href + '/');
	}
</script>

<div class="shell">
	<aside class="sidebar">
		<div class="sidebar-logo"><Brand /></div>
		<nav aria-label="Main">
			{#each nav as item}
				<a href={item.href} aria-current={isActive(item.href) ? 'page' : undefined}>
					<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor"
						stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
						<path d={item.path} />
					</svg>
					<span>{item.label}</span>
					{#if item.href === '/architecture' && alertCount > 0}
						<span class="nav-badge">{alertCount}</span>
					{/if}
				</a>
			{/each}
		</nav>
		<footer>
			<a href="https://dengel.dev/dengel/kaien">dengel.dev ↗</a>
			<span>v{import.meta.env.VITE_VERSION ?? version}</span>
		</footer>
	</aside>

	<main>{@render children()}</main>
</div>

<style>
	.shell { display: grid; grid-template-columns: 224px minmax(0, 1fr); min-height: 100vh; }
	.sidebar {
		background: var(--bg-card);
		border-right: 1px solid var(--border);
		display: flex;
		flex-direction: column;
		position: sticky;
		top: 0;
		height: 100dvh;
		overflow-y: auto;
	}
	.sidebar-logo { display: flex; padding: 22px 24px; border-bottom: 1px solid var(--border); }
	nav { flex: 1; padding: 18px 12px; display: flex; flex-direction: column; gap: 4px; }
	nav a {
		display: flex;
		align-items: center;
		gap: 10px;
		padding: 10px 12px;
		border-radius: 4px;
		color: var(--text-muted);
		font-size: 13px;
		font-weight: 500;
		transition: background .15s, color .15s;
	}
	nav a:hover, nav a[aria-current] {
		background: var(--bg);
		color: var(--text);
		text-decoration: none;
	}
	nav a[aria-current] {
		background: #f4f6ed;
		box-shadow: inset 3px 0 var(--accent);
		border-radius: 0 4px 4px 0;
		font-weight: 650;
	}
	.nav-badge {
		margin-left: auto;
		background: var(--danger);
		color: #fff;
		font-size: 11px;
		font-weight: 700;
		padding: 1px 6px;
		border-radius: 100px;
	}
	footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		border-top: 1px solid var(--border);
		font-size: 12px;
		padding: 16px 20px;
		color: var(--text-muted);
	}
	footer span { font: 11px var(--font-mono); }
	@media (max-width: 760px) {
		.shell { display: block; }
		.sidebar { position: static; height: auto; border: 0; border-bottom: 1px solid var(--border); }
		.sidebar-logo { padding: 10px 16px; border: 0; }
		nav { flex-direction: row; padding: 0 8px; overflow-x: auto; }
		nav a { flex-direction: column; gap: 4px; flex: 1; font-size: 11px; padding: 10px 3px; position: relative; }
		nav a[aria-current] { box-shadow: inset 0 -3px var(--accent); border-radius: 4px 4px 0 0; }
		.nav-badge { position: absolute; top: 2px; right: 0; }
		footer { display: none; }
	}
	@media (max-width: 430px) {
		nav { display: grid; grid-template-columns: repeat(3, 1fr); gap: 0; }
		nav a { flex-direction: row; justify-content: center; min-height: 44px; }
	}
</style>
