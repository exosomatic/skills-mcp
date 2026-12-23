<script lang="ts">
	import '../app.css';
	import { page } from '$app/state';
	import { signOut } from '#lib/api/client';

	let { children, data } = $props();

	const onNew = $derived(page.url.pathname.startsWith('/new'));
	const onSkills = $derived(!onNew);

	async function endSession() {
		try {
			await signOut();
		} finally {
			window.location.assign('/sign-in');
		}
	}
</script>

<header class="top">
	<div class="inner">
		<a class="brand" href="/" aria-label="skills-mcp home">
			<span class="mark" aria-hidden="true">
				<svg viewBox="0 0 16 16" width="15" height="15">
					<path d="M3 3.5h10v2H3zm0 3.5h10v2H3zm0 3.5h6.5v2H3z" fill="currentColor" />
				</svg>
			</span>
			<span>skills-mcp</span>
		</a>
		<nav>
			<a href="/" class={onSkills ? 'active' : undefined}>Skills</a>
			<a href="/new" class={onNew ? 'active' : undefined}>New skill</a>
			<a href="/docs" data-sveltekit-reload>API docs</a>
		</nav>
		<div class="spacer"></div>
		{#if data.me}
			<span class="who">{data.me.name}</span>
			<button class="ghost" type="button" onclick={endSession}>Sign out</button>
		{/if}
	</div>
</header>

<main>
	{@render children()}
</main>

<style>
	.top {
		position: sticky;
		top: 0;
		z-index: 10;
		background: color-mix(in srgb, var(--surface) 86%, transparent);
		backdrop-filter: saturate(1.4) blur(12px);
		-webkit-backdrop-filter: saturate(1.4) blur(12px);
		border-bottom: 1px solid var(--border);
	}
	.inner {
		max-width: 1280px;
		margin: 0 auto;
		padding: 0.65rem 1.25rem;
		display: flex;
		align-items: center;
		gap: 1.5rem;
	}
	.brand {
		display: inline-flex;
		align-items: center;
		gap: 0.55rem;
		font-weight: 650;
		color: var(--text);
		text-decoration: none;
		letter-spacing: -0.01em;
	}
	.mark {
		display: grid;
		place-items: center;
		width: 1.6rem;
		height: 1.6rem;
		border-radius: 7px;
		background: var(--accent);
		color: var(--accent-ink);
	}
	nav {
		display: flex;
		gap: 0.2rem;
	}
	nav a {
		padding: 0.35rem 0.7rem;
		border-radius: var(--radius-sm);
		color: var(--muted);
		text-decoration: none;
		font-weight: 550;
		font-size: 0.92rem;
	}
	nav a:hover {
		color: var(--text);
		background: var(--surface-2);
	}
	nav a.active {
		color: var(--text);
		background: var(--surface-2);
	}
	.who {
		color: var(--muted);
		font-size: 0.88rem;
	}
	.spacer {
		flex: 1;
	}
	main {
		max-width: 1280px;
		margin: 0 auto;
		padding: 2rem 1.25rem 4rem;
	}
	@media (max-width: 600px) {
		.inner {
			gap: 0.9rem;
		}
		main {
			padding: 1.25rem 16px 3rem;
		}
	}
</style>
