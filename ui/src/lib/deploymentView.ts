import { writable } from 'svelte/store';

const key = 'kaien.deploy.view';

export function preference(key: string) {
	try {
		return localStorage.getItem(key);
	} catch {
		return null;
	}
}

export function remember(key: string, value: string) {
	try {
		localStorage.setItem(key, value);
	} catch {
		// The current page still works in a profile with storage disabled.
	}
}

export const developer = writable(preference(key) === 'developer');

export function setView(detailed: boolean) {
	developer.set(detailed);
	remember(key, detailed ? 'developer' : 'guided');
}

export function controllerDefault(guided?: boolean) {
	if (typeof guided === 'boolean' && !preference(key)) developer.set(!guided);
}
