<script lang="ts">
	import { projectAddress, providers, repositoryUrl, type GitRevision } from './project.ts';
	export let git: GitRevision;
	$: project = projectAddress(git.repository);
	$: link = project?.provider === 'github' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(git.commit)
		? project.page + '/commit/' + git.commit : null;
</script>

<div class="revision">
	{#if project}
		<strong><a href={project.page} target="_blank" rel="noopener noreferrer">{providers[project.provider]} · {project.slug} ↗</a></strong>
		<code>{project.clone}</code>
	{:else}
		<strong>{git.repository === 'local' ? 'Local Git repository' : repositoryUrl(git.repository) ?? 'Unavailable repository'}</strong>
	{/if}
	<div>Branch <code>{git.branch}</code> · Folder <code>{git.subdirectory}</code></div>
	<div>Commit
		{#if link}<a href={link} target="_blank" rel="noopener noreferrer"><code>{git.commit}</code> ↗</a>{:else}<code>{git.commit}</code>{/if}
	</div>
	<div>Tree <code>{git.tree}</code></div>
	{#if git.selected_tree && git.selected_tree !== git.tree}<div>Subdirectory tree <code>{git.selected_tree}</code></div>{/if}
</div>

<style>
	.revision { display: grid; min-width: 0; gap: 6px; background: var(--bg); padding: 14px; border-left: 4px solid var(--accent); margin: 14px 0; border-radius: var(--radius); overflow-wrap: anywhere; font-size: 13px; }
	a { text-decoration: underline; }
</style>
