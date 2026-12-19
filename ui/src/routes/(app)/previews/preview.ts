export const stages = {
	building: 'Building image',
	staged: 'Awaiting checks',
	ready: 'Checks passed',
	blocked: 'Blocked',
	requested: 'Awaiting approval',
	approved: 'Approved',
	live: 'In staging',
	superseded: 'Superseded',
	rolled_back: 'Rolled back',
	expired: 'Expired',
	destroyed: 'Discarded'
};

export const checks = { route: 'Serving route', worker: 'Worker round-trip', runtime: 'Runtime identity' };
export type Check = keyof typeof checks;
export type Status = keyof typeof stages;
export type Source = { web?: boolean; vercel?: boolean; name: string; repository: string; branch: string; preview_first: boolean };
type Event = { action: string; actor: string; at: string };
type Receipt = {
	payload: Event & {
		type?: string;
		repository?: string;
		expires_at?: string;
		verified_job?: string | null;
		checks?: Partial<Record<Check, string>>;
		id: string;
		source: string;
		commit: string;
		image_digest: string;
		config_hash: string;
		previous_live_id: string | null;
		approval_id: string | null;
		environment: string;
		migration: string;
	};
	signing_key_id: string;
	signature: string;
};
export type Preview = {
	web?: boolean;
	id: string;
	source: string;
	environment: string;
	repository: string;
	commit: string;
	image_digest: string;
	config_hash: string;
	migration: string;
	expires_at: string;
	status: Status;
	checks: Partial<Record<Check, 'passed' | 'failed' | 'inconclusive'>>;
	verified_job?: string | null;
	approval_id: string | null;
	live_id: string | null;
	live_commit: string | null;
	url: string;
	live_url: string;
	rollback_id: string | null;
	rollback_reason: string | null;
	log_ref: string;
	receipt: Receipt | null;
	events: Event[];
	response?: { revision?: string };
	recovery?: Pick<Preview, 'id' | 'commit' | 'image_digest' | 'checks' | 'receipt'>;
};
export type Inventory = { sources: Source[]; previews: Preview[] };
export type Operation = 'inspect' | 'open' | 'verify' | 'request' | 'approve' | 'promote' | 'rollback' | 'destroy';

const digest = /^sha256:[a-f0-9]{64}$/;
export const uuid = /^[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}$/i;

export function short(value?: string | null) {
	return value ? value.replace(/^sha256:/, '').slice(0, 12) : 'None';
}

export function formatted(time: string) {
	return Number.isFinite(Date.parse(time)) ? new Date(time).toLocaleString() : 'Unavailable';
}

export function isPreview(value: Preview) {
	return !!value && uuid.test(value.id) && value.environment === 'staging' &&
		Object.hasOwn(stages, value.status) && !!value.source && typeof value.repository === 'string' &&
		/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(value.commit) &&
		(digest.test(value.image_digest) || (value.status === 'building' && value.image_digest === ''));
}

export function approvedRoute(item: Preview, live = false) {
	if (!uuid.test(item.id)) return;
	if (!live) {
		const path = '/api/previews/' + item.id + '/open';
		return item.url === path ? path : undefined;
	}
	if (!item.live_id || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]*$/.test(item.source)) return;
	const path = '/api/previews/live/' + item.source;
	return item.live_url === path ? path : undefined;
}

export function outcomes(item: Pick<Preview, 'checks' | 'web'>) {
	return (Object.keys(checks) as Check[]).filter(key => !item.web || key !== 'worker').map(key => {
		const verdict = item.checks?.[key];
		return { key, label: checks[key], verdict: verdict === 'passed' || verdict === 'failed' || verdict === 'inconclusive' ? verdict : 'Not run' };
	});
}

export function availability(item: Preview, now: number) {
	const live = item.id === item.live_id;
	const retained = live || item.id === item.rollback_id;
	const candidate = ['staged', 'blocked', 'ready', 'requested', 'approved'].includes(item.status);
	const expired = !retained && (item.status === 'expired' || !(Date.parse(item.expires_at) > now));
	const active = candidate && !retained && !expired;
	const passed = outcomes(item).every(c => c.verdict === 'passed');
	const safe = !item.web && (item.migration === 'none' || item.migration === 'compatible');
	const reviewed = active && passed && safe && digest.test(item.config_hash);
	const proof = item.receipt?.payload;
	// Avoid offering a stale action. The controller checks the signed payload
	// and authenticated actor atomically when it receives the command.
	const bound = reviewed && !!item.approval_id && digest.test(item.approval_id) && !!proof &&
		proof.action === (item.status === 'requested' ? 'request' : 'approve') &&
		proof.id === item.id && proof.source === item.source && proof.commit === item.commit &&
		proof.config_hash === item.config_hash && proof.image_digest === item.image_digest &&
		proof.approval_id === item.approval_id && proof.previous_live_id === item.live_id &&
		proof.environment === item.environment && proof.migration === item.migration &&
		!!item.receipt?.signature && !!item.receipt?.signing_key_id;
	return {
		expired, retained, live, passed, safe,
		inspect: true,
		open: !expired && (!item.web || item.status === 'ready') && !['destroyed', 'building', 'expired'].includes(item.status),
		verify: active && !item.web,
		request: reviewed && item.status === 'ready',
		approve: bound && item.status === 'requested',
		promote: bound && item.status === 'approved',
		rollback: live && safe && item.status === 'live' && item.id !== item.rollback_id && !!item.rollback_id && uuid.test(item.rollback_id) && !item.rollback_reason,
		destroy: !expired && !retained && !['destroyed', 'building', 'live'].includes(item.status)
	};
}

export const reviewedCommit = /^[0-9a-f]{40}$/;

export function preparation(source: Source, commit: string) {
	if (!/^[a-zA-Z0-9-]{1,63}$/.test(source.name) || !reviewedCommit.test(commit)) {
		throw new Error('Choose a preview source and enter the full reviewed Git commit.');
	}
	return { action: 'prepare', source: source.name, expected_commit: commit } as const;
}

// Only the controller authenticates the receipt. This consistency check keeps
// a stale response or a different candidate out of the review path.
export function matchesPreparation(item: Preview, source: Source, commit: string, now = Date.now()) {
	if (!isPreview(item) || !reviewedCommit.test(commit) || item.source !== source.name ||
		item.repository !== source.repository || item.commit !== commit || !item.checks ||
		typeof item.checks !== 'object' || Array.isArray(item.checks)) return false;
	const allowed = availability(item, now);
	if (item.status === 'blocked') return item.approval_id === null && !item.receipt && !allowed.retained;
	const proof = item.receipt?.payload;
	return (allowed.approve || allowed.promote) && proof?.type === 'kaien-preview-v1' &&
		proof.repository === source.repository && proof.expires_at === item.expires_at &&
		!!item.verified_job && proof.verified_job === item.verified_job &&
		outcomes(item).every(({ key, verdict }) => proof.checks?.[key] === verdict);
}

export function command(item: Preview, action: Operation, confirmed = false, now = Date.now()) {
	if (!isPreview(item) || !availability(item, now)[action]) throw new Error('Refresh the preview and review its current status.');
	const gated = ['approve', 'promote', 'rollback', 'destroy'].includes(action);
	if (gated && !confirmed) throw new Error('Review and confirm this action first.');
	return {
		action,
		id: item.id,
		...(gated && { confirm: true }),
		...((action === 'approve' || action === 'promote') && { approval_id: item.approval_id }),
		...(action === 'rollback' && { expected_live: item.live_id })
	};
}

export function failure(cause: unknown) {
	if (cause instanceof Error) {
		try {
			const message = JSON.parse(cause.message)?.error;
			if (typeof message === 'string' && message.length <= 400) return message;
		} catch { /* Use generic copy for network and proxy failures. */ }
	}
	return 'The controller could not confirm this action. Refresh before trying again.';
}


export type MigrationPlan = {
	status: string;
	source: string;
	commit: string;
	plan_hash: string;
	framework?: string;
	build?: string;
	variables?: string[];
	missing_inputs?: string[];
	translation?: unknown;
    findings?: { status:string; file:string; detail:string }[];
    builder?:string;
    project_root?:string;
};

export function migrationPlanRequest(source: Source, commit: string) {
	if (!source.web || !source.vercel) throw new Error('Choose a Vercel migration source.');
	preparation(source, commit);
	return { action: 'migration_plan', source: source.name, expected_commit: commit } as const;
}

export function migrationCreateRequest(source: Source, commit: string, plan: MigrationPlan, confirmed: boolean) {
	migrationPlanRequest(source, commit);
	if (!confirmed || plan.status !== 'ready' || plan.source !== source.name ||
		plan.commit !== commit || !/^sha256:[a-f0-9]{64}$/.test(plan.plan_hash)) {
		throw new Error('Review a ready plan for this exact commit before confirming.');
	}
	return { action: 'migration_create', source: source.name, expected_commit: commit, plan_hash: plan.plan_hash, confirm: true } as const;
}
