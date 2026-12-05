<script lang="ts">
	import { page } from '$app/state';
</script>

<svelte:head>
	<title>{page.status} · skills-mcp</title>
</svelte:head>

<section class="panel error-panel">
	<div class="body">
		<p class="status">Error {page.status}</p>
		<h1>Something didn't work</h1>
		<p class="message">{page.error?.message ?? 'Something went wrong.'}</p>
		<p class="back"><a href="/">Back to skills</a></p>
	</div>
</section>

<style>
	.error-panel {
		max-width: 36rem;
		margin: 2rem auto;
	}
	.body {
		padding: 1.75rem;
	}
	.status {
		font-size: 0.8rem;
		font-weight: 600;
		letter-spacing: 0.06em;
		text-transform: uppercase;
		color: var(--danger);
		margin-bottom: 0.4rem;
	}
	h1 {
		font-size: 1.3rem;
		margin-bottom: 0.6rem;
	}
	.message {
		color: var(--muted);
		overflow-wrap: anywhere;
	}
	.back {
		margin-top: 1.25rem;
	}
</style>
