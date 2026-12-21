export type FleetHost = {
	id: string; name: string; hostname: string | null; agent_url: string | null; local: boolean; maintenance: boolean;
	status: { state: 'Online' | 'Offline' | 'Unknown'; latency_ms?: number; since?: string };
	identity: 'local' | 'verified' | 'unpinned' | 'legacy' | 'mismatch' | 'unavailable';
	version: string | null; key_id: string | null; last_contact_at: string | null; last_attempt_at: string | null;
	sample: { observed_at: string; key_id: string | null; metrics: {
		cpu_percent: number | null; memory_used_mb: number | null; memory_total_mb: number | null;
		disk_used_gb: number | null; disk_total_gb: number | null; container_count: number | null;
	} } | null;
	sample_age_seconds: number | null; sample_stale: boolean;
	app_counts: { registered: number; running: number; sleeping: number; transitioning: number;
		building: number; deploying: number; idle: number; failed: number; stopped: number;
		configured_memory_mb: number; unbounded_apps: number };
	job_counts: { active_jobs: number; active_workers: number; enabled_workers: number; enabled_schedules: number } | null;
};

export function measurement(value: number | null | undefined, unit: string, digits = 0): string {
	return value == null || !Number.isFinite(value) ? 'Unknown' : `${value.toFixed(digits)} ${unit}`;
}

export function age(seconds: number | null): string {
	if (seconds == null || !Number.isFinite(seconds) || seconds < 0) return 'Unknown';
	if (seconds < 60) return `${Math.floor(seconds)}s`;
	if (seconds < 3600) return `${Math.floor(seconds / 60)}m`;
	return `${Math.floor(seconds / 3600)}h`;
}
