import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { vitePreprocess } from '@sveltejs/vite-plugin-svelte';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		sveltekit({
			preprocess: vitePreprocess(),
			adapter: adapter({
				fallback: 'index.html' // SPA mode — all unknown routes serve index.html
			})
		})
	],
	server: {
		proxy: {
			'/api': {
				target: 'http://localhost:3900',
				changeOrigin: true,
			},
		},
	},
});
