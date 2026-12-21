import type { FleetHost } from '../../servers/fleet.ts';

export type RecoveryPlan = {
	id: string; app_id: string; source_id: string; source_key: string;
	target_id: string; target_key: string; receipt_id: string; image_digest: string;
	domain: string; created_at: string; applied_at: string | null; fence_evidence: string | null; source_fence_verified?: boolean | null;
};

export function recoveryTargets(hosts: FleetHost[], sourceId: string): FleetHost[] {
	const source = hosts.find(host => host.id === sourceId);
	if (!source || source.local || !source.maintenance) return [];
	return hosts.filter(host => host.id !== sourceId && !host.local && !host.maintenance &&
		host.identity === 'verified' && host.status.state === 'Online' &&
		!!host.sample && !host.sample_stale);
}
