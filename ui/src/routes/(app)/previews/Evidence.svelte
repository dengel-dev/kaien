<script lang="ts">
	import { developer } from '#lib/deploymentView.ts';
	import { formatted, outcomes, short, type Preview } from './preview.ts';

	export let item: Preview;
	$: proof = item.receipt;
	$: response = item.response?.revision;
</script>

<div class="tests">
	{#each outcomes(item) as outcome}
		<div class:pass={outcome.verdict === 'passed'} class:fail={outcome.verdict === 'failed'} class:unclear={outcome.verdict === 'inconclusive'}>
			<span>{outcome.label}</span>
			<strong>{outcome.verdict}</strong>
		</div>
	{/each}
</div>

{#if item.recovery && item.status === 'rolled_back'}
	<div class="note">
		<strong>Restored staging release</strong>
		<p>Commit <code>{$developer ? item.recovery.commit : short(item.recovery.commit)}</code></p>
		{#each outcomes(item.recovery) as outcome}
			<p>{outcome.label} · {outcome.verdict}</p>
		{/each}
		{#if $developer}
			<p>Image <code>{item.recovery.image_digest}</code></p>
			<p>Signing key <code>{item.recovery.receipt?.signing_key_id ?? 'Unavailable'}</code></p>
		{/if}
	</div>
{/if}

{#if response}
	<div class="note" role="status">
		<strong>Preview response</strong>
		<p>Revision <code>{$developer ? response : short(response)}</code></p>
		{#if response !== item.commit}<p role="alert">This response differs from the candidate. Verify the preview before continuing.</p>{/if}
	</div>
{/if}

{#if $developer}
	<dl>
		<div><dt>Preview ID</dt><dd><code>{item.id}</code></dd></div>
		<div><dt>Commit</dt><dd><code>{item.commit}</code></dd></div>
		<div><dt>Image digest</dt><dd><code>{item.image_digest}</code></dd></div>
		<div><dt>Configuration</dt><dd><code>{item.config_hash}</code></dd></div>
		{#if item.verified_job}<div><dt>Verified worker job</dt><dd><code>{item.verified_job}</code></dd></div>{/if}
		<div><dt>Serving commit</dt><dd><code>{item.live_commit || 'None'}</code></dd></div>
		<div><dt>Staging ID</dt><dd><code>{item.live_id || 'None'}</code></dd></div>
		{#if item.approval_id}<div><dt>Approval ID</dt><dd><code>{item.approval_id}</code></dd></div>{/if}
		{#if item.rollback_id}<div><dt>Recovery target</dt><dd><code>{item.rollback_id}</code></dd></div>{/if}
		{#if item.log_ref}<div><dt>Log reference</dt><dd><code>{item.log_ref}</code></dd></div>{/if}
	</dl>
{/if}

{#if proof?.payload}
	<details class="note">
		<summary>Signed record · {proof.payload.action}</summary>
		<p>{proof.payload.actor} · {formatted(proof.payload.at)}</p>
		<p>Inspect the controller’s record below. This browser does not verify its signature.</p>
		<dl>
			<div><dt>Commit</dt><dd><code>{proof.payload.commit}</code></dd></div>
			<div><dt>Image</dt><dd><code>{proof.payload.image_digest}</code></dd></div>
			<div><dt>Configuration</dt><dd><code>{proof.payload.config_hash}</code></dd></div>
			{#if $developer}
				<div><dt>Previous release</dt><dd><code>{proof.payload.previous_live_id || 'None'}</code></dd></div>
				<div><dt>Signing key</dt><dd><code>{proof.signing_key_id}</code></dd></div>
				<div><dt>Signature</dt><dd><code>{proof.signature}</code></dd></div>
			{/if}
		</dl>
	</details>
{/if}
{#if item.events?.length}
	<details class="note">
		<summary>Activity · {item.events.length}</summary>
		{#each item.events.slice().reverse() as event}
			<p><strong>{event.action.replaceAll('_', ' ')}</strong> · {event.actor} · {formatted(event.at)}</p>
		{/each}
	</details>
{/if}

<style>
	.tests { display: grid; grid-template-columns: repeat(auto-fit,minmax(min(126px,100%),1fr)); gap: 8px; margin-top: 20px; }
	.tests div { background: #f3f5ef; border-radius: 12px; padding: 14px; }
	.tests .pass { background: #f2fad8; color: #355210; }
	.tests .fail { background: #fff0ec; color: #a42e1e; }
	.tests .unclear { background: #fff4d8; color: #835406; }
	.tests strong { display: block; text-transform: capitalize; margin-top: 4px; }
	.tests span { font-size: 13px; }
	summary { font-weight: 600; min-height: 36px; }
</style>
