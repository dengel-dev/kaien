export type GitSource = { repository: string; branch: string; subdirectory: string; auto_deploy: boolean; pinned?: boolean; deployment_windows?: Array<{days: number[]; start: string; end: string}> };
export type GitRevision = GitSource & { commit: string; tree: string; selected_tree?: string };
export type Publication = {
	state: 'awaiting_approval' | 'watching' | 'waiting_for_push' | 'unchanged' | 'deploying' | 'deferred' | 'review_required' | 'unavailable';
	job_id?: string;
	commit?: string;
	serving_commit?: string;
	receipt_id?: string;
	next_window_at?: string;
	pending_count?: number;
};
export type Source = { name: string; has_score: boolean; has_inputs: boolean; git?: GitSource; publication?: Publication };
export type Builder = 'auto' | 'dockerfile' | 'railpack';
export type Input = { key: string; value: string; required: boolean };
type Service = { name: string; kind: string; variable: string };
export type Choice = Service & { action: '' | 'bind' | 'provision'; version: string };

export type Provider = 'dengel' | 'github';
export const providers: Record<Provider, string> = { dengel: 'Dengel Git', github: 'GitHub' };
export const providerKey = 'kaien.deploy.provider';

// Allow only public project pages or clone URLs. Avoid URL normalization of
// credentials, dot segments, credentials in query strings and arbitrary hosts.
export function projectAddress(input: string) {
	const match = /^(?:https:\/\/)?(git\.dengel\.dev|dengel\.dev|github\.com)\/([A-Za-z0-9_-]+)\/([A-Za-z0-9_.-]+)\/?$/i.exec(input.trim());
	if (!match) return;
	const provider: Provider = match[1].toLowerCase() === 'github.com' ? 'github' : 'dengel';
	const repo = match[3].replace(/\.git$/, '');
	if (!repo || repo === '.' || repo === '..' || repo.startsWith('-') || match[2].startsWith('-')) return;
	if (provider === 'dengel' && ![match[2], repo].every(part => /^(?!-)[a-z0-9-]{1,63}(?<!-)$/.test(part))) return;
	const slug = match[2] + '/' + repo;
	const host = provider === 'dengel' ? 'dengel.dev' : 'github.com';
	return { provider, slug, page: 'https://' + host + '/' + slug,
		clone: 'https://' + (provider === 'dengel' ? 'git.' : '') + host + '/' + slug + '.git' };
}

export function updatePolicy(git?: GitSource) {
	if (!git?.auto_deploy) return 'manual';
	return projectAddress(git.repository)?.provider === 'dengel' ? 'publication' : 'push';
}

export function sameAutomaticSource(expected: GitSource, reported?: GitSource) {
	return expected.auto_deploy && !!reported?.auto_deploy && expected.repository === reported.repository &&
		expected.branch === reported.branch && expected.subdirectory === reported.subdirectory;
}

const publicationStates = {
	awaiting_approval: 'Waiting for approval',
	watching: 'Watching published main',
	waiting_for_push: 'Waiting for an authenticated Git push',
	unchanged: 'No deployment needed',
	deploying: 'Deploying an automatic Git update',
	deferred: 'Waiting for deployment window',
	review_required: 'Review required',
	unavailable: 'Status unavailable'
};

export function publicationStatus(info?: Publication) {
	const state = info && Object.hasOwn(publicationStates, info.state) ? info.state : 'unavailable';
	const revision = (value?: string) => typeof value === 'string' && /^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value) ? value : undefined;
	const identifier = (value?: string) => typeof value === 'string' && /^[a-zA-Z0-9_-]{1,128}$/.test(value) ? value : undefined;
	return {
		state,
		label: publicationStates[state],
		commit: revision(info?.commit),
		serving: revision(info?.serving_commit),
		receipt: identifier(info?.receipt_id),
		job: identifier(info?.job_id),
		pendingCount: Number.isSafeInteger(info?.pending_count) && (info?.pending_count ?? 0) > 0 ? info?.pending_count : undefined,
		nextWindow: typeof info?.next_window_at === 'string' && Number.isFinite(Date.parse(info.next_window_at)) ? new Date(info.next_window_at).toISOString() : undefined
	};
}

type Trigger = string | {
	type?: string;
	user?: string;
	provider?: string;
	commit?: string;
	rollback?: boolean;
	from_deploy_id?: string;
};

export function deploymentTrigger(trigger?: Trigger) {
	if (typeof trigger === 'string') return trigger;
	const revision = trigger?.commit?.slice(0, 12);
	const suffix = revision ? ' · ' + revision : '';
	switch (trigger?.type) {
		case 'Manual': return 'Manual (' + (trigger.user || 'Unknown') + ')';
		case 'DengelPublication': return 'Dengel Git publication' + suffix;
		case 'Dengel': return (trigger.rollback ? 'Dengel node rollback' : 'Dengel node') + suffix;
		case 'Webhook': return (trigger.provider ? trigger.provider + ' webhook' : 'Webhook') + suffix;
		case 'Agent': return 'MCP agent';
		case 'Api': return 'API';
		case 'Rollback': return trigger.from_deploy_id ? 'Rollback (from ' + trigger.from_deploy_id.slice(0, 8) + ')' : 'Rollback';
		default: return 'Unknown';
	}
}

export function directProject(input: string, provider?: Provider) {
	const exact = projectAddress(input);
	if (exact) {
		if (provider && provider !== exact.provider) throw new Error('Choose the provider that matches this address.');
		return exact;
	}
	if (!provider) throw new Error('Choose Dengel Git or GitHub to tell Kaien where this project lives.');
	const parsed = projectAddress((provider === 'dengel' ? 'dengel.dev/' : 'github.com/') + input.trim());
	if (!parsed) throw new Error(provider === 'dengel'
		? 'Use a public Dengel Git project. Owner and project names use lowercase letters, numbers and internal hyphens, up to 63 characters each.'
		: 'Use owner/repo or a public project URL without credentials.');
	return parsed;
}

export type Plan = {
	static_site?: { files: number; bytes: number; server: string };
	compose_import?: {
		service: string;
		manifest_hash: string;
		public_environment?: string[];
		peers?: Record<string, { image: string; port: number; environment: string[] }>;
	};
	source?: string;
	railpack_version?: string;
	frontend?: string;
	analysis?: { summary: string; apps: {root: string; runtime: string[]; variables: string[]; services: string[]; ports: number[]}[] };
    capacity?: { summary: string; monthly_eur_cents: number | null };
    plan_id: string | null;
	git?: GitRevision;
	expires_in: number;
	name: string;
	domain: string;
	port: number;
	health_path: string | null;
	previous: string | null;
	image?: string;
	builder: Builder | 'image';
	source_hash?: string;
	plan_hash?: string;
	variable_keys: string[];
	required_env: string[];
	services: Service[];
	approvals: Record<string, string | null>;
	missing_env: string[];
	missing_services: string[];
};

export type Job = {
	job_id: string;
	status: 'queued' | 'running' | 'success' | 'failed';
	error?: string;
	private_readiness?: {service:string; port:number};
	app_id?: string;
	deployment_id?: string;
	result?: Partial<Plan> & {
		app_id: string;
		git?: GitRevision;
		deployment_id: string;
		image_digest: string;
		verified: boolean;
		url: string;
	};
};

type Draft = {
	staticFiles?: File[];
	compose?: { yaml: string; publicService: string };
	dockerImage?: string;
	source?: Source;
	repository?: string;
	provider?: Provider;
	branch?: string;
	subdirectory?: string;
	file?: File;
	builder: Builder;
	name: string;
	domain: string;
	port?: number;
	health: string;
	inputs: Input[];
	services: Choice[];
};

// Match the executable image subset in kaien-config::score, excluding the
// local-build sentinel. An image must have an explicit tag or sha256 digest.
function validDockerImage(image: string) {
	if (image.startsWith('sha256:')) return false;
	let repository: string;
	if (image.includes('@')) {
		const match = /^(.+)@sha256:([a-f0-9]{64})$/.exec(image);
		if (!match) return false;
		repository = match[1];
	} else {
		const colon = image.lastIndexOf(':');
		if (colon < 0 || !/^[A-Za-z0-9_][A-Za-z0-9_.-]{0,127}$/.test(image.slice(colon + 1))) return false;
		repository = image.slice(0, colon);
	}
	if (!repository || repository.length > 255) return false;
	const label = (s: string) => /^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$/.test(s);
	const slash = repository.indexOf('/');
	if (slash >= 0) {
		const registry = repository.slice(0, slash);
		if (registry.includes('.') || registry.includes(':') || registry === 'localhost') {
			const match = /^([^:]+)(?::([0-9]+))?$/.exec(registry);
			if (!match || !match[1].split('.').every(s => s.length <= 63 && label(s)) ||
				(match[2] !== undefined && (+match[2] < 1 || +match[2] > 65535))) return false;
			repository = repository.slice(slash + 1);
		}
	}
	return repository.split('/').every(part => part.split(/[._]/).every(label));
}

// Validate the controller response before displaying or approving a Compose plan.
// Environment entries are names only. Reject values even if a controller sends them.
export function validComposeImport(value: unknown): value is NonNullable<Plan['compose_import']> {
	if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
	const item = value as Record<string, unknown>;
	const dns = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
	const names = (keys: unknown): keys is string[] => Array.isArray(keys) &&
		keys.every(key => typeof key === 'string' && /^[A-Za-z_][A-Za-z0-9_]*$/.test(key)) &&
		new Set(keys).size === keys.length;
	if (typeof item.service !== 'string' || !dns.test(item.service) ||
		typeof item.manifest_hash !== 'string' || !/^sha256:[0-9a-f]{64}$/.test(item.manifest_hash) ||
		(item.public_environment !== undefined && !names(item.public_environment))) return false;
	if (item.peers === undefined) return true;
	if (!item.peers || typeof item.peers !== 'object' || Array.isArray(item.peers)) return false;
	const peers = Object.entries(item.peers);
	return peers.length <= 7 && peers.every(([name, peer]) => {
		if (!dns.test(name) || name === item.service || !peer || typeof peer !== 'object' || Array.isArray(peer)) return false;
		const { image, port, environment } = peer as Record<string, unknown>;
		if (typeof image !== 'string' || !(validDockerImage(image) ||
			(!image.split('/').at(-1)?.includes(':') && validDockerImage(image + ':latest')))) return false;
		return typeof port === 'number' && Number.isInteger(port) && port > 0 && port <= 65535 && names(environment);
	});
}

function imageScore(image: string, name: string, port: number | undefined, health: string, inputs: Input[]) {
	if (!validDockerImage(image)) throw new Error('Use an image reference with an explicit tag or sha256 digest.');
	if (!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])$/.test(name)) {
		throw new Error('Set a 2-63 character lowercase application name for the image.');
	}
	if (port === undefined) throw new Error('Set the image application port.');
	if (health && (!/^\/[A-Za-z0-9/_~.-]*$/.test(health) || health.length > 512 ||
		health.includes('//') || health.split('/').some(s => s === '.' || s === '..'))) {
		throw new Error('Set a valid local health path.');
	}
	if (inputs.length > 256 || inputs.some(({ key }) => !/^[A-Za-z_][A-Za-z0-9_]{0,127}$/.test(key))) {
		throw new Error('Use valid environment variable names.');
	}
	// JSON string literals are valid YAML double-quoted scalars. Values stay
	// exclusively in the controller's inputs field.
	const quote = JSON.stringify;
	const yaml = [
		'apiVersion: score.dev/v1b1',
		'metadata:',
		'  name: ' + quote(name),
		'containers:',
		'  app:',
		'    image: ' + quote(image),
		...(inputs.length ? ['    variables:', ...inputs.map(({ key }) =>
			'      ' + quote(key) + ': ' + quote('${resources.env.' + key + '}'))] : []),
		...(health ? ['    readinessProbe:', '      httpGet:', '        path: ' + quote(health), '        port: ' + port] : []),
		'service:',
		'  ports:',
		'    http:',
		'      port: ' + port,
		...(inputs.length ? ['resources:', '  env:', '    type: environment'] : []),
		''
	].join('\n');
	if (yaml.length > 65536) throw new Error('The generated Score exceeds 64 KiB.');
	return yaml;
}

// Directory inputs expose paths including the selected directory's name.
// Require that prefix on every file so a loose file cannot change the layout.
async function staticPayload(files: File[]) {
	if (!files.length || files.length > 256) throw new Error('Choose a folder with 1-256 files.');
	let root: string | undefined;
	let bytes = 0;
	const paths = new Set<string>();
	const spellings = new Map<string, string>();
	const entries = files.map(file => {
		const parts = (file.webkitRelativePath || '').split('/');
		if (parts.length < 2 || parts.some(part => !part || part.startsWith('.') || /[\\\x00-\x1f\x7f]/.test(part))) {
			throw new Error('Choose a folder with safe relative file paths.');
		}
		const [directory, ...segments] = parts;
		root ??= directory;
		if (directory !== root) throw new Error('Choose files from one folder.');
		const path = segments.join('/');
		const basename = segments[segments.length - 1].toLowerCase();
		const reserved = /^(?:api|server|servers|ssr|src|functions|node_modules|dockerfile|docker|compose|docker-compose|kubernetes|k8s|nginx|credentials|secrets|secret|package|tsconfig|vite|next|nuxt|svelte|vercel|netlify|procfile|makefile|requirements|gemfile|middleware|backend)$/;
		if (path.length > 240 || segments.length > 32 || segments.some(part => !/^[A-Za-z0-9_-][A-Za-z0-9_.-]*$/.test(part) ||
			part.endsWith('.') || reserved.test(part.toLowerCase().split('.')[0]) ||
			/^(?:target|__pycache__)$/i.test(part) || /^(?:kaien\.db|id_rsa|id_ed25519|id_ecdsa|id_dsa)/i.test(part) ||
			/^(?:kaien\.(?:toml|ya?ml)|score\.ya?ml|dengel\.toml)$/i.test(part)) ||
			!/\.(?:html?|css|js|mjs|json|txt|xml|svg|png|jpe?g|gif|webp|avif|ico|woff2?|ttf|otf|eot|mp[34]|webm|ogg|wav|pdf|wasm)$/i.test(basename)) {
			throw new Error('Choose only prebuilt static assets, without server files or archives.');
		}
		const folded = path.toLowerCase();
		if (paths.has(folded)) throw new Error('Duplicate static file path.');
		paths.add(folded);
		for (let i = 1; i <= segments.length; i++) {
			const prefix = segments.slice(0, i).join('/');
			const key = prefix.toLowerCase();
			if (spellings.has(key) && spellings.get(key) !== prefix) throw new Error('Conflicting static path case.');
			spellings.set(key, prefix);
		}
		if (path === 'index.html' && !file.size) throw new Error('index.html must be nonempty.');
		bytes += file.size;
		return { file, path };
	});
	if (bytes > 1024 * 1024) throw new Error('The static folder must be at most 1 MiB.');
	if (!entries.some(entry => entry.path === 'index.html')) throw new Error('The static folder must contain index.html at its root.');
	for (const { path } of entries) {
		const parts = path.toLowerCase().split('/');
		for (let i = 1; i < parts.length; i++) {
			if (paths.has(parts.slice(0, i).join('/'))) throw new Error('A static file cannot also be a directory.');
		}
	}
	return Promise.all(entries.map(async ({ file, path }) => {
		const data = new Uint8Array(await file.arrayBuffer());
		let binary = '';
		for (let i = 0; i < data.length; i += 8192) {
			binary += String.fromCharCode(...data.subarray(i, i + 8192));
		}
		return { path, base64: btoa(binary) };
	}));
}

export async function planRequest(draft: Draft) {
	const { source, file, builder, name, domain, port, health, inputs, services } = draft;
	const repository = draft.repository?.trim();
	const branch = draft.branch?.trim();
	const subdirectory = draft.subdirectory?.trim();
	const image = draft.dockerImage?.trim();
	if (draft.compose) {
		if (source || repository || draft.provider || draft.dockerImage !== undefined ||
			draft.staticFiles !== undefined || file || branch || subdirectory || builder !== 'auto' ||
			port !== undefined || services.length || inputs.some(item => !item.required)) {
			throw new Error('Review one Compose service without source, build or port overrides.');
		}
		if (!draft.compose.yaml.trim() || new TextEncoder().encode(draft.compose.yaml).length > 32768) {
			throw new Error('Paste a Compose document of up to 32 KiB.');
		}
		if (!draft.compose.publicService.trim() || !name.trim()) throw new Error('Name the app and public service.');
	}
	if (draft.staticFiles !== undefined) {
		if (!/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])$/.test(name.trim())) {
			throw new Error('Set a 2-63 character lowercase application name for the static site.');
		}
		if (source || repository || draft.provider || draft.dockerImage !== undefined || file ||
			branch || subdirectory || builder !== 'auto' || port !== undefined || health.trim() ||
			inputs.length || services.length) {
			throw new Error('Static folders cannot use other sources or deployment overrides.');
		}
	}
	if (draft.dockerImage !== undefined && (source || repository || file || branch || subdirectory)) {
		throw new Error('Choose one source.');
	}
	if (repository && source) throw new Error('Choose one source.');
	if (port !== undefined && (!Number.isInteger(port) || port < 1 || port > 65535)) {
		throw new Error('Set a port between 1 and 65535 in Developer or use automatic detection.');
	}
	const project = repository ? directProject(repository, draft.provider) : undefined;
	if (project?.provider === 'dengel' && branch && branch !== 'main') {
		throw new Error('Public Dengel Git projects use the published main branch.');
	}
	if (!source && !repository && !file && draft.dockerImage === undefined && draft.staticFiles === undefined && !draft.compose) throw new Error('Choose a project source.');
	if ((branch || subdirectory) && !repository && !source?.git) throw new Error('Choose a Git repository first.');
	if (source?.git?.auto_deploy && name.trim()) throw new Error('Auto-deploy uses the configured app name.');
	if (source?.git?.pinned && (branch || subdirectory || file)) {
		throw new Error('The controller pins the Git branch, directory and Score file.');
	}
	if ((source?.has_inputs || source?.git?.auto_deploy) && (file || inputs.length || branch || subdirectory)) {
		throw new Error('This checkout uses controller settings. Remove the overrides.');
	}
	let yaml;
	if (draft.dockerImage !== undefined) {
		if (builder !== 'auto' || services.some(s => s.action)) throw new Error('Image deployments cannot select a builder or service approvals.');
		yaml = imageScore(image ?? '', name.trim(), port, health.trim(), inputs);
	}
	if (file) {
		if (!file.size || file.size > 65536) throw new Error('Choose a nonempty Score file of at most 64 KiB.');
		yaml = new TextDecoder('utf-8', { fatal: true }).decode(await file.arrayBuffer());
		if (!yaml.trim()) throw new Error('Choose a nonempty Score file.');
	}
	const values = Object.fromEntries(inputs.map(({ key, value }) => [key, value]));
	if (Object.keys(values).length !== inputs.length) throw new Error('Each variable name must be unique.');
	const bind = services.filter(s => s.action === 'bind').map(s => s.name);
	const provision = services.filter(s => s.action === 'provision').map(s => s.name + '=' + s.version.trim());
	return {
		...(draft.compose && { compose_yaml: draft.compose.yaml, public_service: draft.compose.publicService.trim() }),
		...(draft.staticFiles && { static_files: await staticPayload(draft.staticFiles) }),
		...(source && { source: source.name, builder }),
		...(project && { provider: project.provider, repository: project.slug, builder }),
		...(branch && { branch }),
		...(subdirectory && { subdirectory }),
		...(yaml && { score_yaml: yaml }),
		...(name.trim() && { name: name.trim() }),
		...(domain.trim() && { domain: domain.trim() }),
		...(port !== undefined && { port }),
		...(health.trim() && { health_path: health.trim() }),
		...(inputs.length && { inputs: values }),
		...(bind.length && { bind }),
		...(provision.length && { provision })
	};
}

export function canApply(plan: Plan, expiresAt: number) {
	return !!plan.plan_id && Date.now() < expiresAt && !plan.missing_env.length && !plan.missing_services.length;
}

export function approvedUrl(url: string) {
	try {
		const parsed = new URL(url);
		return ['https:', 'http:'].includes(parsed.protocol) && !parsed.username && !parsed.password ? parsed.href : null;
	} catch {
		return null;
	}
}

export function repositoryUrl(repository: string) {
	try {
		const url = new URL(repository);
		return url.protocol === 'https:' && !url.username && !url.password && !url.search && !url.hash ? url.href : null;
	} catch {
		return null;
	}
}

export function validRevision(git?: GitRevision) {
	const oid = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
	return !!git && (git.repository === 'local' || !!repositoryUrl(git.repository)) && !!git.branch && !!git.subdirectory &&
		oid.test(git.commit) && oid.test(git.tree) && typeof git.auto_deploy === 'boolean';
}

export type Deployment = { id: string; image: string; status: string | { type: string }; started_at: string; is_current?: boolean };

export function rollbackPair(rows: Deployment[]) {
	const status = (row: Deployment) => typeof row.status === 'string' ? row.status : row.status.type;
	const successful = rows.filter(row => status(row) === 'Success');
	const current = successful.find(row => row.is_current) ?? successful[0];
	const target = successful.find(row => row.id !== current?.id);
	if (!current || !target || !target.image || target.image === 'compose' || rows.some(row => status(row) === 'Running')) return;
	return { current, target };
}

export function priorSource(receipt: { source?: string } | undefined) {
	if (!receipt?.source?.startsWith('project:git:')) return;
	try {
		const data = JSON.parse(receipt.source.slice('project:git:'.length));
		if (!validRevision(data.git)) return;
		return { alias: typeof data.source === 'string' ? data.source : '', git: data.git as GitRevision };
	} catch {
		return;
	}
}
