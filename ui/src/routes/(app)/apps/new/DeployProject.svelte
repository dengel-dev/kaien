<script lang="ts">
	import { onMount, tick } from 'svelte';
	import { replaceState } from '$app/navigation';
	import { api } from '#lib/api.ts';
	import { controllerDefault, developer, preference, remember, setView } from '#lib/deploymentView.ts';
	import '#lib/deployment.css';
	import GitRevision from './GitRevision.svelte';
	import PublicationStatus from './PublicationStatus.svelte';
	import {
		approvedUrl, canApply, directProject, planRequest, priorSource, projectAddress, providerKey, providers,
		repositoryUrl, validRevision, updatePolicy, sameAutomaticSource, type Provider, type Source, type Builder, type Plan, type Job, type Input, type Choice
	} from './project.ts';

	export let deploying = false;
	const choices: Provider[] = ['dengel', 'github'];
	let enabled = { dengel: false, github: false };
	let provider: Provider | undefined;
	let sources: Source[] = [];
	let loading = true;
	let selected = '';
	let repository = '';
	let branch = '';
	let subdirectory = '';
	let builder: Builder = 'auto';
	let file: File | undefined;
	let name = '';
	let domain = '';
	let port: number | undefined;
	let health = '';
	let inputs: Input[] = [];
	let services: Choice[] = [];
	let planning = false;
	let applying = false;
	let error = '';
	let gitHint = false;
	let plan: Plan | null = null;
	let reviewed: Plan | null = null;
	let expiresAt = 0;
	let job: Job | null = null;
	let timer: ReturnType<typeof setTimeout>;
	const controller = new AbortController();
	const { signal } = controller;

	$: source = sources.find(item => item.name === selected);
	$: direct = selected === '@direct';
	$: git = direct || !!source?.git;
	$: standalone = selected === '@image';
	$: fixedInputs = source?.has_inputs || source?.git?.auto_deploy;
	$: fixed = fixedInputs || source?.git?.pinned;
	$: score = standalone || !!file || source?.has_score;
	$: parsed = projectAddress(source?.git?.repository ?? repository);
	$: activeProvider = direct ? provider : parsed?.provider;
	$: dengel = activeProvider === 'dengel';
	$: running = job?.status === 'queued' || job?.status === 'running';
	$: deploying = planning || applying || !!running;
	$: complete = !!plan?.plan_id;
	$: editing = !job && !complete;
	$: current = job ? job.result ?? reviewed : plan;
	$: revision = current?.git;
	$: origin = revision ? projectAddress(revision.repository) : undefined;
	$: site = job?.result && approvedUrl(job.result.url);
	$: appId = job?.result?.app_id ?? job?.app_id;
	$: operation = job?.result?.deployment_id ?? job?.deployment_id;
	$: verified = job?.status === 'success' && job?.result?.verified === true;
	$: policy = updatePolicy(revision ?? source?.git);
	$: automatic = policy !== 'manual';
	$: publicationSource = automatic ? sources.find(item =>
		item.name === (current?.source || source?.name || current?.name) && item.git && item.publication && (policy === 'publication' || item.git.deployment_windows) &&
		sameAutomaticSource(item.git, revision ?? source?.git)) : undefined;
	$: overrides = [
		branch && 'Branch ' + branch, subdirectory && 'Folder ' + subdirectory, builder !== 'auto' && builder,
		name && 'App ' + name, domain && 'Domain ' + domain, port && 'Port ' + port, health && 'Check ' + health,
		file && !standalone && 'Custom Score file', inputs.length && inputs.length + ' runtime inputs'
	].filter(Boolean).join(' · ');
	$: selectedLabel = source?.name || (standalone ? 'Score image' : parsed?.slug || (provider ? providers[provider] : 'Your project'));
	$: serviceCount = current?.services?.length ?? 0;
	$: heading = job ? running ? 'Publishing your app' : verified ? 'Your app is live' : job.status === 'failed' ? 'The update didn’t start' : 'Check the deployment'
		: complete ? 'Ready to publish?' : plan ? 'Finish setting up' : 'Publish your app';

	function focusStep() {
		void tick().then(() => {
			if (signal.aborted) return;
			document.getElementById('publish-title')?.focus({ preventScroll: true });
			window.scrollTo(0, 0);
		});
	}

	onMount(() => {
		const params = new URLSearchParams(location.search);
		const id = params.get('job');
		if (id && /^[a-zA-Z0-9_-]+$/.test(id)) {
			job = { job_id: id, status: 'queued' };
			void poll(id);
		}
		void loadSources(!job ? params.get('from') : null);
		return () => { controller.abort(); clearTimeout(timer); };
	});

	async function loadSources(from?: string | null) {
		loading = true;
		try {
			const data = await api.get('/api/projects/sources', signal);
			if (!Array.isArray(data.sources)) throw new Error();
			controllerDefault(data.guided_by_default);
			sources = data.sources;
			enabled = { dengel: data.dengel_enabled === true, github: data.github_enabled === true };
			const last = preference(providerKey);
			provider = choices.find(choice => enabled[choice] && choice === last);
			if (!provider && enabled.dengel !== enabled.github) provider = enabled.dengel ? 'dengel' : 'github';
			selected = enabled.dengel || enabled.github ? '@direct' : sources.length ? '' : '@image';
			if (from && /^[a-zA-Z0-9_-]+$/.test(from)) await restoreSource(from);
		} catch {
			if (!job && !signal.aborted) error = 'Could not load project sources. Reload the page to try again.';
		} finally {
			loading = false;
		}
	}

	async function restoreSource(id: string) {
		selected = '';
		try {
			const base = '/api/apps/' + id;
			const [app, receipts] = await Promise.all([api.get(base, signal), api.get(base + '/receipts', signal)]);
			const first = receipts.find((receipt: { source?: string }) => priorSource(receipt));
			const prior = priorSource(first);
			if (!prior || !(await api.get(base + '/receipts/' + encodeURIComponent(first.id) + '/verify', signal)).verified) throw new Error();
			const alias = sources.find(s => s.name === prior.alias && s.git?.repository === prior.git.repository);
			const address = projectAddress(prior.git.repository);
			if (alias) {
				selected = alias.name;
			} else if (!prior.alias && address && enabled[address.provider]) {
				selected = '@direct';
				provider = address.provider;
				repository = address.page;
			} else throw new Error();
			if (!prior.git.pinned && !alias?.git?.pinned && !alias?.git?.auto_deploy && !alias?.has_inputs) {
				branch = prior.git.branch;
				subdirectory = prior.git.subdirectory;
			}
			if (!alias?.git?.auto_deploy) name = app.name;
			domain = app.domain;
		} catch {
			error = 'The previous source could not be verified. Select a source and review it again.';
		}
	}

	function invalidate() {
		clearTimeout(timer);
		error = '';
		gitHint = false;
		plan = null;
	}

	function clearSettings() {
		invalidate();
		builder = 'auto';
		repository = branch = subdirectory = name = domain = health = '';
		port = undefined;
		inputs = [];
		services = [];
		file = undefined;
	}

	function selectProvider(next: Provider) {
		if (!enabled[next]) return;
		if (direct && provider === next) return;
		const shorthand = direct && !parsed ? repository : '';
		clearSettings();
		selected = '@direct';
		provider = next;
		repository = shorthand;
		remember(providerKey, next);
	}

	function enterRepository(value: string) {
		const address = projectAddress(value);
		if (address && address.provider !== provider) {
			provider = address.provider;
			branch = '';
		}
		repository = value;
		chooseFile();
	}

	function retry() {
		if (!reviewed) return reset();
		replaceState('/apps/new', {});
		job = null;
		reviewed = null;
		inputs = [];
		services = [];
		invalidate();
		setView(true);
		focusStep();
	}

	function defaults() {
		invalidate();
		port = undefined;
		builder = 'auto';
		health = '';
	}
	function chooseFile(next?: File) {
		invalidate();
		inputs = [];
		services = [];
		file = next;
	}

	function expired() {
		invalidate();
		error = 'This plan expired. Review a new plan before deploying.';
	}

	async function review() {
		if (deploying || job) return;
		invalidate();
		planning = true;
		try {
			if (direct && !repository.trim()) throw new Error('Enter a public project address.');
			const expected = direct ? directProject(repository, provider) : undefined;
			if (expected && !enabled[expected.provider]) throw new Error('This provider is disabled. Choose a configured source.');
			const body = await planRequest({ source, repository, provider: direct ? provider : undefined, branch, subdirectory, builder, file, name, domain, port, health, inputs, services });
			if (signal.aborted) return;
			const result: Plan = await api.post('/api/projects/plan', body);
			if (signal.aborted) return;
			if (!Array.isArray(result.missing_env) || !Array.isArray(result.missing_services)) {
				throw new Error('The controller returned an invalid plan.');
			}
			if (git && (!validRevision(result.git) || result.git?.auto_deploy !== !!source?.git?.auto_deploy)) {
				throw new Error('Missing Git revision or unexpected deployment policy. Check the source and review again.');
			}
			if (source?.git?.auto_deploy && (!sameAutomaticSource(source.git, result.git) || result.name !== source.name)) {
				throw new Error('The configured Git source changed. Reload the page and review the new settings.');
			}
			if (expected && result.git?.repository !== expected.clone) {
				throw new Error('Kaien returned a different repository. Check the source before trying again.');
			}
			if (expected) remember(providerKey, expected.provider);
			if (result.missing_env.length && fixedInputs) {
				throw new Error('The controller input file is incomplete. Ask the operator to update it.');
			}
			for (const key of result.missing_env) {
				if (!inputs.some(item => item.key === key)) inputs = [...inputs, { key, value: '', required: true }];
			}
			for (const service of result.services) {
				if (result.missing_services.includes(service.name) && !services.some(s => s.name === service.name)) {
					services = [...services, { ...service, action: '', version: '' }];
				}
			}
			if (result.missing_env.length || result.missing_services.length) {
				if (result.plan_id) throw new Error('The controller returned an incomplete plan. Review the project again.');
			} else {
				expiresAt = Date.now() + result.expires_in * 1000;
				if (!canApply(result, expiresAt)) throw new Error('No current plan ID. Review the project again.');
				timer = setTimeout(expired, result.expires_in * 1000);
			}
			plan = result;
			if (plan.plan_id) focusStep();
			else void tick().then(() => document.getElementById('decisions')?.focus());
		} catch (e) {
			error = e instanceof Error ? e.message : 'Could not prepare this plan.';
			gitHint = git;
		} finally {
			planning = false;
		}
	}

	async function apply() {
		if (deploying || job || !plan) return;
		if (!canApply(plan, expiresAt)) return expired();
		reviewed = plan;
		const plan_id = plan.plan_id;
		invalidate();
		inputs = [];
		applying = true;
		try {
			const submitted: Job = await api.post('/api/projects/apply', { plan_id, confirm: true });
			if (signal.aborted) return;
			if (!submitted.job_id) throw new Error('No job ID returned. Check deployments before retrying.');
			job = submitted;
			focusStep();
			replaceState('?job=' + encodeURIComponent(job.job_id), {});
			void poll(job.job_id);
		} catch (e) {
			error = e instanceof Error ? e.message : 'Check deployment history before retrying.';
		} finally {
			applying = false;
		}
	}

	async function poll(id: string) {
		error = '';
		try {
			const status: Job = await api.get('/api/projects/jobs/' + encodeURIComponent(id), signal);
			if (signal.aborted) return;
			if (status.job_id !== id || !['queued', 'running', 'success', 'failed'].includes(status.status)) {
				throw new Error();
			}
			job = status;
			if (status.status === 'failed' || status.status === 'success') focusStep();
			if (status.status === 'queued' || status.status === 'running') {
				timer = setTimeout(() => poll(id), 1500);
			}
		} catch {
			if (!signal.aborted) error = 'Could not read the job status. The deployment may still be running.';
		}
	}

	function reset() {
		replaceState('/apps/new', {});
		job = null;
		reviewed = null;
		clearSettings();
		focusStep();
		void loadSources();
	}
</script>

<div class="publish">
	<h1 id="publish-title" tabindex="-1">{heading}</h1>
	<p class="lede">{job ? running ? 'Kaien is preparing this release and checking that it starts.' : verified ? 'Kaien verified the signed deployment receipt.' : 'Check the current release before retrying.'
		: complete ? 'Review the website and what will change for visitors.' : plan ? 'Complete the missing decisions, then review again.' : 'Choose a project. Kaien will work out how to run it.'}</p>

	<div class="columns">
		<div class="sheet">
			<form id="project-form" hidden={!editing} on:submit|preventDefault={review} on:input={invalidate} on:change={invalidate}>
				<fieldset disabled={deploying || loading}>
					<h2>Where is your code?</h2>
					<div class="providers" role="group" aria-label="Git provider">
						{#each choices as item}
							<button type="button" class="provider" aria-pressed={activeProvider === item} disabled={!enabled[item]}
								on:click={() => selectProvider(item)}>
								{#if item === 'dengel'}
									<img src="/favicon.svg" width="30" height="30" alt="" />
								{:else}
									<svg width="30" height="30" viewBox="0 0 32 32" stroke="currentColor" fill="none" stroke-width="2.5" aria-hidden="true">
										<circle cx="8" cy="7" r="3.5"/><circle cx="24" cy="7" r="3.5"/><circle cx="8" cy="25" r="3.5"/>
										<path d="M8 11v10m16-10c0 11-16 1-16 11"/>
									</svg>
								{/if}
								{providers[item]}
							</button>
						{/each}
					</div>
					{#if !loading && (!enabled.github || !enabled.dengel)}
						<small>Direct access is disabled for {choices.filter(p => !enabled[p]).map(p => providers[p]).join(' and ')}. Configured sources remain available.</small>
					{/if}
					{#if direct}
						<label>Project address
							<input required class="input" type="text" value={repository} placeholder="Paste a project URL or enter owner/repo"
								autocomplete="off" spellcheck="false" on:input={(event) => enterRepository(event.currentTarget.value)} />
						</label>
						{#if provider && !enabled[provider]}
							<p role="alert" class="problem">Direct access to {providers[provider]} is disabled. Choose a configured source.</p>
						{:else if dengel}
							<small>Kaien uses the latest published change on main. Pending proposals and private branches stay out of this deployment.</small>
						{:else if provider}
							<small>Kaien reads your public GitHub branch. Your code stays on GitHub.</small>
						{:else}
							<small>Paste a public address from either provider. For owner/repo, choose a provider above.</small>
						{/if}
						{#if repository.trim() && provider && enabled[provider]}
							<small>Direct addresses deploy once. {sources.some(item => item.git?.auto_deploy) ? 'For automatic updates, choose a source marked “Automatic” below.' : 'For automatic updates, ask the operator to configure a source.'}</small>
						{/if}
					{/if}

					<label class="sources">{direct ? 'Or use a configured source' : 'Project source'}
						<select aria-label="Project source" class="input" required bind:value={selected} on:change={clearSettings}>
							{#if !enabled.github && !enabled.dengel || !selected}<option value="" disabled>{loading ? 'Loading…' : 'Choose a source'}</option>{/if}
							{#if enabled.github || enabled.dengel}<option value="@direct">Public Git project</option>{/if}
							{#each sources as item}
								{@const host = item.git && projectAddress(item.git.repository)}
								<option value={item.name}>{item.name}{host ? ' · ' + providers[host.provider] : item.git ? ' · Git' : ' · Checkout'}{item.git?.auto_deploy ? ' · Automatic' : ''}</option>
							{/each}
							<option value="@image">Standalone Score image</option>
						</select>
					</label>

					{#if source?.git}
						<small>{parsed ? providers[parsed.provider] + ' · ' + parsed.slug : source.git.repository === 'local' ? 'Local Git repository' : repositoryUrl(source.git.repository) ?? 'Unavailable repository'} · {source.git.branch} · {source.git.subdirectory}</small>
					{/if}
					{#if source?.git?.auto_deploy}
						<small>The controller sets the app name, branch, folder, Score file and runtime inputs.</small>
					{/if}
					{#if source?.has_inputs}<small>The controller supplies runtime inputs. Score and input overrides are disabled.</small>{/if}
					{#if source?.has_score && !file}<small>Kaien will read score.yaml from this checkout.</small>{/if}
					{#if selected}
						<div class="stack" hidden={!$developer}>
							{#if git}
								{#if parsed}<small>Clone address <code>{parsed.clone}</code></small>{/if}
								<div class="grid">
									<label>Branch
										<input class="input" readonly={fixed || (direct && dengel)} value={fixed ? source?.git?.branch : direct && dengel ? 'main' : branch}
											placeholder={source?.git?.branch ?? 'main'} spellcheck="false" on:input={e => { branch = e.currentTarget.value; chooseFile(); }} />
									</label>
									<label>Subdirectory
										<input class="input" readonly={fixed} value={fixed ? source?.git?.subdirectory : subdirectory}
											placeholder={source?.git?.subdirectory ?? '.'} spellcheck="false" on:input={e => { subdirectory = e.currentTarget.value; chooseFile(); }} />
									</label>
								</div>
								<small>{fixed ? 'The controller pins the branch, folder and Score file.' : 'Use . for the repository root or a folder such as apps/site.'}</small>
							{/if}
							{#if !standalone}
								<label>Build method
									<select class="input" bind:value={builder}>
										<option value="auto">Auto</option><option value="railpack">Railpack</option><option value="dockerfile">Dockerfile</option>
									</select>
								</label>
							{/if}
						</div>
						{#if !fixed}
							<div hidden={!standalone && !$developer}>
								{#key JSON.stringify([selected, provider, repository, branch, subdirectory])}
									<label>{standalone ? 'Score file' : 'Score file override (optional)'}
										<input type="file" class="input" accept=".yaml,.yml" required={standalone} on:change={event => chooseFile(event.currentTarget.files?.[0])} />
									</label>
								{/key}
								<small>Use placeholders for secrets. {standalone ? 'Set the image to a tag or digest.' : 'An uploaded file replaces the project manifest.'}</small>
							</div>
						{/if}
						<div class="grid" hidden={!$developer}>
							{#if !source?.git?.auto_deploy}<label>App name<input class="input" bind:value={name} placeholder={score ? 'From Score' : 'From project'} /></label>{/if}
							<label>Domain<input class="input" bind:value={domain} placeholder="Automatic" /></label>
							<label>Container port<input class="input" type="number" min="1" max="65535" disabled={!$developer} bind:value={port} placeholder="Automatic" /></label>
							<label>Readiness path<input class="input" bind:value={health} placeholder="/ready" /></label>
						</div>
						{#if $developer && (builder !== 'auto' || port !== undefined || health)}
							<button type="button" class="minor" on:click={defaults}>Reset build method, port and health check</button>
						{/if}
						{#if inputs.length || services.length || ($developer && !score && !fixedInputs)}
							<h3 id="decisions" tabindex="-1">Runtime settings</h3>
							{#each inputs as input, i}
								<div class="grid">
									{#if !input.required}
										<label>Variable name<input class="input" bind:value={input.key} required pattern="[A-Za-z_][A-Za-z0-9_]*" /></label>
									{/if}
									<label>{input.required ? input.key : 'Value'}<input class="input" type="password" autocomplete="new-password" bind:value={input.value} required={input.required} /></label>
									{#if !input.required}
										<button type="button" class="minor" on:click={() => { invalidate(); inputs = inputs.filter((_, n) => n !== i); }}>Remove variable</button>
									{/if}
								</div>
							{/each}
							{#if $developer && !score && !fixedInputs}
								<button type="button" class="minor" on:click={() => { invalidate(); inputs = [...inputs, { key: '', value: '', required: false }]; }}>Add variable</button>
							{/if}
							{#each services as service}
								<div class="grid">
									<label>{service.name} ({service.kind})
										<select class="input" required bind:value={service.action}>
											<option value="" disabled>Choose an action</option><option value="bind">Use existing service</option><option value="provision">Create new service</option>
										</select>
									</label>
									{#if service.action === 'provision'}
										<label>Version for {service.name}<input class="input" bind:value={service.version} required placeholder={service.kind === 'postgres' ? '16.x' : '8.x.y'} /></label>
									{/if}
								</div>
							{/each}
						{/if}
					{/if}
				</fieldset>
			</form>
			{#if error}
				<p class="problem" role="alert">{error}</p>
				{#if gitHint}
					<p class="note">{dengel ? 'Confirm that the project is public and the change is published on main.' : 'Check the repository and branch.'} Check the project folder and build settings in Developer.</p>
				{/if}
			{/if}
			{#if editing && !$developer && selected}
				<div class="note">
					<strong>{overrides ? 'Custom settings' : 'Automatic setup'}</strong>
					<p>{overrides || 'Kaien will check the project and suggest a build method, port and website address.'}</p>
					<button type="button" class="link" on:click={() => setView(true)}>Edit technical settings</button>
				</div>
			{/if}
			{#if publicationSource && !running && !applying}
				{#key [publicationSource.name, job?.job_id].join('/')}
					<PublicationStatus source={publicationSource} refreshOnMount={!!job} />
				{/key}
			{/if}
			{#if job || complete}
				<h2>{current?.name ?? 'Your deployment'}</h2>
				{#if running}
					<div class="note" role="status"><strong>{job?.status === 'queued' ? 'Waiting to start' : 'Deployment in progress'}</strong><p>You can reopen this page to check progress.</p></div>
				{:else if job?.status === 'failed'}
					<div class="problem" role="alert"><strong>Deployment failed</strong>
						<p>{(/health|ready|readiness|start/i.test(job.error ?? '')) ? 'Check that your app listens on the selected port and answers the readiness check.' : 'Check the deployment log, then review your settings before retrying.'}</p>
					</div>
				{:else if job}
					{#if verified}<div class="note"><strong>Receipt verified</strong><p>The running release matched the signed record when Kaien checked it.</p></div>
					{:else}<p class="problem" role="alert">Kaien could not verify this release. Check the deployment history.</p>{/if}
				{/if}
				{#if revision}
					<div class="note">
						<strong>{origin ? providers[origin.provider] + ' · ' + origin.slug : current?.source || 'Git repository'}</strong>
						<p>{origin?.provider === 'dengel' && !current?.source ? 'Published revision' : 'Revision'} <code>{revision.commit.slice(0,12)}</code> · {revision.branch}
							{revision.subdirectory !== '.' ? ' · ' + revision.subdirectory : ''}</p>
					</div>
				{:else if current?.image}
					<div class="note"><strong>Container image</strong><p>{current.image}</p></div>
				{:else if current?.source}
					<div class="note"><strong>Configured source</strong><p>{current.source}</p></div>
				{/if}
				{#if current?.analysis}
                    <details>
                        <summary>{current.analysis.summary}</summary>
                        <p>Check these hints before deploying. Only the selected project will be built.</p>
                        {#each current.analysis.apps as hint}
                            <p><strong>{hint.root}</strong> {hint.runtime.join(', ')} {hint.ports.join(', ')} {hint.services.join(', ')} {hint.variables.join(', ')}</p>
                        {/each}
                    </details>
                {/if}
                {#if current?.capacity}<p>{current.capacity.summary}</p>{/if}
                {#if current?.builder}
					<div class="note">
						<strong>{current.builder === 'image' ? 'Ready-built image' : current.builder === 'dockerfile' ? 'Dockerfile build' : 'Railpack build'}</strong>
						<p>Port {current.port} · {current.health_path ? 'Readiness check at ' + current.health_path : 'No custom readiness path'}</p>
					</div>
				{/if}
				{#if overrides && !$developer && !job}
					<div class="note"><strong>Custom settings</strong><p>{overrides}</p></div>
				{/if}
				{#if current?.previous && !job}
					<div class="note"><strong>This replaces the running release.</strong><p>Restoring a previous app version won’t undo data changes.</p></div>
				{/if}
				{#if serviceCount}
					<div class="note"><strong>Service changes</strong>
						{#each current?.services ?? [] as service}
							<p>{current?.approvals?.[service.name] ? 'Create ' + service.kind + ' ' + current.approvals[service.name] : 'Connect existing ' + service.kind} · {service.name} ({service.variable})</p>
						{/each}
					</div>
				{/if}
				{#if complete && automatic}
					<div class="note">
						{#if policy === 'publication'}
							<strong>Future publications on main will deploy automatically</strong>
							<p>After this release succeeds, Kaien checks Dengel Git about every 60 seconds. A new published revision can go live without another confirmation. Pending proposals never trigger a deployment.</p>
							{#if $developer}<p>Kaien polls the published main branch. No webhook is needed.</p>{/if}
						{:else}
							<strong>Future pushes will deploy automatically</strong>
							<p>After success, authenticated pushes to {revision?.branch} deploy without another confirmation. Only continue if you trust everyone who can push to this branch.</p>
						{/if}
						{#if revision?.deployment_windows || source?.git?.deployment_windows}<p>Automatic admission is limited to the configured UTC deployment windows.</p>{/if}
						<p>Rollback stops automatic updates. To resume, review and publish this configured source again.</p>
					</div>
				{/if}
			{/if}
			{#if $developer && (current || job)}
				{#if revision}<GitRevision git={revision} />{/if}
				<dl>
					{#if job}<div><dt>Job</dt><dd><code>{job.job_id}</code></dd></div>{/if}
					{#if operation}<div><dt>Deployment</dt><dd><code>{operation}</code></dd></div>{/if}
					{#if job?.result?.image_digest}<div><dt>Image digest</dt><dd><code>{job.result.image_digest}</code></dd></div>{/if}
					{#if current?.source}<div><dt>Source</dt><dd>{current.source}</dd></div>{/if}
					{#if current?.builder}<div><dt>Builder</dt><dd>{current.builder} {current.railpack_version ?? ''}</dd></div>{/if}
					{#if current?.frontend}<div><dt>Build frontend</dt><dd><code>{current.frontend}</code></dd></div>{/if}
					{#if current?.previous}<div><dt>Previous release</dt><dd><code>{current.previous}</code></dd></div>{/if}
					{#if current?.variable_keys?.length}<div><dt>Variable names</dt><dd>{current.variable_keys.join(', ')}</dd></div>{/if}
					{#if current?.required_env?.length}<div><dt>Required inputs</dt><dd>{current.required_env.join(', ')}</dd></div>{/if}
					{#if current?.source_hash}<div><dt>Source hash</dt><dd><code>{current.source_hash}</code></dd></div>{/if}
					{#if current?.plan_hash}<div><dt>Build plan hash</dt><dd><code>{current.plan_hash}</code></dd></div>{/if}
				</dl>
				{#if job?.error}<pre>{job.error}</pre>{/if}
			{:else if job || complete}
				<button type="button" class="link" on:click={() => setView(true)}>View technical details</button>
			{/if}
			{#if appId && operation}
				<a class="alternate" href="/apps/{appId}/deployments?logs={operation}">View deployment logs</a>
			{/if}
		</div>

		<aside class="sheet impact" aria-live="polite">
			<div class="micro">{running ? 'In progress' : job ? verified ? 'Published' : 'Needs attention' : complete ? 'Review' : 'Suggested setup'}</div>
			<h2>{running ? 'Checking progress' : verified ? 'Deployment complete' : job ? 'Review your settings' : complete ? 'Publish ' + current?.name : selectedLabel}</h2>
			{#if editing}
				<p>Review the plan before anything goes live. Only publish code you trust.</p>
				{#if !deploying}<a class="preview-link" href="/previews">Try a private preview →</a>{/if}
				{#if automatic}
					<p>Once you approve a release and it succeeds, {policy === 'publication' ? 'Kaien checks for new publications on main about every minute.' : 'authenticated pushes to this branch can go live automatically.'}</p>
				{/if}
			{:else if !job}
				<p>{automatic ? 'Approving this release allows automatic updates after it succeeds.' : 'Only this version will go live. Future changes need approval.'}</p>
			{:else if verified}
				<p>Open your site or check the signed record for this release.</p>
			{/if}
			<dl>
				<div><dt>Website</dt><dd>{current?.domain || domain || 'Set during review'}</dd></div>
				<div><dt>Audience</dt><dd>Public route</dd></div>
				<div><dt>Services</dt><dd>{current ? serviceCount ? serviceCount + ' connections' : 'No changes' : 'Checked in review'}</dd></div>
				<div><dt>Cost</dt><dd>{current?.capacity?.monthly_eur_cents != null ? 'Estimate only. Check provider and service charges.' : 'Price unavailable'}</dd></div>
				<div><dt>Update policy</dt><dd>{policy === 'publication' ? 'On publication' : automatic ? 'On push' : 'Manual'}</dd></div>
			</dl>
			{#if editing}
				<button class="action" type="submit" form="project-form" disabled={!selected || loading || deploying || (direct && !!provider && !enabled[provider])}>{planning ? 'Checking project…' : applying ? 'Submitting…' : 'Review changes'}</button>
			{:else if complete && plan}
				<small>Plan expires at {new Date(expiresAt).toLocaleTimeString()}. Confirming also approves the listed service changes.</small>
				<button type="button" class="action" on:click={apply} disabled={deploying}>{current?.previous ? 'Publish update' : 'Publish app'}</button>
				<button type="button" class="alternate" on:click={() => { invalidate(); focusStep(); }}>Edit settings</button>
			{:else if job}
				{#if error}
					<button class="action" on:click={() => job && poll(job.job_id)}>Retry status check</button>
				{:else if verified && site}
					<a class="action" href={site} target="_blank" rel="noopener noreferrer">Open website</a>
				{:else if job.status === 'failed'}
					<button class="action" on:click={retry}>{reviewed ? 'Review settings' : 'Review a new project'}</button>
				{/if}
				{#if appId}
					{#if verified}<a class="alternate" href="/apps/{appId}/deployments#receipts-heading">View receipt</a>{/if}
					{#if verified && (current?.previous || reviewed?.previous)}<a class="alternate" href="/apps/{appId}/deployments?restore=1">Review rollback</a>{/if}
					<a class="alternate" href="/apps/{appId}/deployments">Deployment history</a>
				{:else if !running}
					<a class="alternate" href="/apps">View apps</a>
				{/if}
				{#if !running}<button class="alternate" on:click={reset}>Deploy another app</button>{/if}
			{/if}
		</aside>
	</div>
</div>

<style>
	.preview-link { display: inline-flex; align-items: center; min-height: 44px; color: var(--accent); font-weight: 600; }
	#publish-title:focus { outline: none; }
	fieldset, .stack { border: 0; padding: 0; margin: 0; min-width: 0; display: grid; gap: 16px; }
	fieldset { grid-template-columns: minmax(0,1fr); }
	label { display: grid; gap: 6px; min-width: 0; font-size: 14px; font-weight: 600; }
	.input { background: white; font-size: 15px; border-radius: 10px; min-height: 46px; width: 100%; padding: 10px 12px; font-weight: 450; border-color: #cdd1c5; }
	input[readonly] { background: #f3f5ef; }
	input[type=file] { border-style: dashed; }
	.grid { display: grid; grid-template-columns: repeat(auto-fit,minmax(min(204px,100%),1fr)); gap: 14px; align-items: end; }
	.providers { display: grid; grid-template-columns: 1fr 1fr; gap: 10px; }
	.provider { display: flex; align-items: center; gap: 10px; font-size: 17px; font-weight: 650; letter-spacing: -.025em; padding: 12px 14px; min-height: 74px; border: 1px solid #dce0d4; border-radius: 12px; background: white; }
	.provider:hover { border-color: #748533; }
	.provider[aria-pressed=true] { border-color: #789908; box-shadow: inset 0 0 0 1px #789908; background: #f5fcda; }
	.provider[aria-pressed=true]::after { content: '✓' / ''; display: grid; place-items: center; margin-left: auto; font-size: 13px; width: 21px; height: 21px; border-radius: 100%; background: #243405; color: white; }
	.minor, .link { font-size: 14px; font-weight: 600; padding: 8px; border: 1px solid var(--border); border-radius: 10px; background: white; min-height: 44px; }
	.link { border: 0; padding: 8px 0; color: var(--primary); text-decoration: underline; text-underline-offset: 3px; }
	@media(max-width: 1160px) {
		.provider { padding: 10px; font-size: 15px; gap: 6px; }
		.provider svg, .provider img { width: 24px; height: 24px; }
	}
	@media(max-width: 600px) {
		.providers { gap: 7px; }
		.provider { min-height: 58px; font-size: 14px; padding: 8px; }
		.provider[aria-pressed=true]::after { display: none; }
		.input { font-size: 16px; }
	}
</style>
