<script lang="ts">
	import { login } from '#lib/api.ts';
	import Brand from '#lib/components/Brand.svelte';
	import { goto } from '$app/navigation';

	let password = '';
	let error = '';
	let loading = false;

	async function submit() {
		if (!password || loading) return;
		loading = true;
		error = '';
		try {
			if (await login(password)) await goto('/');
			else error = 'Invalid password.';
		} catch {
			error = 'Could not reach Kaien. Check the connection and try again.';
		} finally {
			loading = false;
		}
	}
</script>

<svelte:head><title>Sign in to Kaien by Dengel</title></svelte:head>

<main>
	<Brand />
	<h1>Sign in</h1>
	<p>Manage apps and servers on this Kaien host.</p>
	<form on:submit|preventDefault={submit}>
		<label for="password">Admin password</label>
		<input class="input" id="password" type="password" bind:value={password}
			autocomplete="current-password" required disabled={loading} />
		{#if error}
			<div class="error-banner" role="alert">{error}</div>
		{/if}
		<button class="btn btn-primary" type="submit" disabled={loading || !password}>
			{loading ? 'Signing in…' : 'Sign in'}
		</button>
	</form>
</main>

<style>
	main { max-width: 460px; margin: 10vh auto; padding: var(--gutter); }
	h1 { margin: 32px 0 6px; font-size: 28px; font-weight: 650; line-height: 1.2; letter-spacing: -.025em; }
	p { margin: 0; color: var(--text-muted); }
	form { display: flex; flex-direction: column; margin-top: 28px; }
	label { font-size: 13px; font-weight: 600; margin-bottom: 8px; }
	input { margin-bottom: 18px; font-size: 16px; }
	button { font-size: 14px; min-height: 44px; }
</style>
