const BASE = '';  // Same origin — kaien serves UI and API on the same port

async function request(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<any> {
	const headers: Record<string, string> = { 'Content-Type': 'application/json' };

	const res = await fetch(`${BASE}${path}`, {
		method,
		headers,
		credentials: 'include',
		signal,
		body: body !== undefined ? JSON.stringify(body) : undefined,
	});

	if (res.status === 401) {
		// Try to clear the cookie by navigating to login or an endpoint, but since it's HttpOnly, we can't clear it from JS.
		// Just redirect.
		window.location.href = '/login';
		throw new Error('Sign in to Kaien');
	}

	if (!res.ok) {
		const ct = res.headers.get('content-type') ?? '';
		if (ct.includes('text/html')) {
			throw new Error(`API returned HTTP ${res.status} (Backend might be down)`);
		}
		const text = await res.text();
		throw new Error(text || `HTTP ${res.status}`);
	}

	if (res.status === 204) return null;

	const ct = res.headers.get('content-type') ?? '';
	if (ct.includes('application/json')) return res.json();
	return res.text();
}

export const api = {
	get:    (path: string, signal?: AbortSignal) => request('GET', path, undefined, signal),
	post:   (path: string, body: unknown) => request('POST', path, body),
	patch:  (path: string, body: unknown) => request('PATCH', path, body),
	delete: (path: string) => request('DELETE', path),
};

export async function waitForDeployment(appId: string, deploymentId: string, signal: AbortSignal) {
	for (let attempt = 0; attempt < 120; attempt++) {
		signal.throwIfAborted();
		const deployments = await api.get(`/api/apps/${appId}/deployments`, signal);
		const deployment = deployments.find((row: { id: string }) => row.id === deploymentId);
		if (deployment?.status === 'Success' || deployment?.status === 'Failed') {
			return deployment.status as 'Success' | 'Failed';
		}
		await new Promise((resolve) => setTimeout(resolve, 1000));
	}
	return null;
}

export async function login(password: string): Promise<boolean> {
	try {
		const res = await fetch('/api/auth/login', {
			method: 'POST',
			headers: { 'Content-Type': 'application/json' },
			credentials: 'include',
			body: JSON.stringify({ password }),
		});
		if (!res.ok) return false;
		// Backend will set the HttpOnly Secure SameSite=Strict cookie
		return true;
	} catch {
		return false;
	}
}
