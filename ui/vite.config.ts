import { sveltekit } from '@sveltejs/kit/vite';
import adapter from '@sveltejs/adapter-static';
import { defineConfig } from 'vite';

export default defineConfig({
	plugins: [
		sveltekit({
			// Single-page app: the server returns index.html for any path it does not serve, and the
			// client router takes over. The Rust binary embeds the output of `build`.
			adapter: adapter({ fallback: 'index.html' }),
			// Content-Security-Policy with a hash per inline script SvelteKit emits. Injected script
			// tags then do not run, which limits what an XSS bug can do.
			csp: {
				mode: 'hash',
				directives: {
					'default-src': ['self'],
					'script-src': ['self'],
					'style-src': ['self', 'unsafe-inline'],
					'img-src': ['self', 'data:'],
					'connect-src': ['self'],
					'base-uri': ['self'],
					'form-action': ['self'],
					'object-src': ['none'],
				},
			},
		}),
	],
	server: {
		// `vite dev` forwards the API to a locally running `skills-mcp api --no-ui`.
		proxy: { '/api': 'http://127.0.0.1:8080' },
	},
});
