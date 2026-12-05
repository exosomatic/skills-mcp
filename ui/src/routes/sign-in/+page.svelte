<script lang="ts">
	import { goto } from '$app/navigation';
	import { ApiError, signInWithKey } from '#lib/api/client';

	let { data } = $props();

	let apiKey = $state('');
	let error = $state('');
	let busy = $state(false);

	const providerHost = $derived(data.oidcIssuer ? new URL(data.oidcIssuer).host : '');
	const reason = $derived(
		data.error === 'declined'
			? 'The provider declined the sign-in.'
			: data.error === 'failed'
				? 'The sign-in did not finish. Try again.'
				: '',
	);

	/** The server runs the sign-in and sets the session cookie, so this only sends the browser on. */
	function signIn() {
		window.location.assign(`/api/v1/auth/login?next=${encodeURIComponent(data.next)}`);
	}

	async function useApiKey(event: SubmitEvent) {
		event.preventDefault();
		// The field is cleared whatever happens: the key is sent once and not kept on the page.
		const key = apiKey.trim();
		apiKey = '';
		if (!key) {
			error = 'Enter an API key.';
			return;
		}
		busy = true;
		error = '';
		try {
			await signInWithKey(key);
			await goto(data.next, { replaceState: true, invalidateAll: true });
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not sign in with that key.';
		} finally {
			busy = false;
		}
	}
</script>

<svelte:head>
	<title>Sign in · skills-mcp</title>
</svelte:head>

<section class="panel sign-in">
	<header>
		<h2>Sign in</h2>
	</header>
	<div class="body">
		{#if data.expired}
			<p class="notice">Your session ended. Sign in again to continue.</p>
		{/if}
		{#if reason}
			<p class="error">{reason}</p>
		{/if}
		{#if data.configError}
			<p class="error">{data.configError}</p>
		{/if}

		{#if !data.sessions}
			<p class="small">
				Browser sign-in is not set up on this server. An administrator sets <code
					>AUTH_PUBLIC_URL</code
				>
				to enable it.
			</p>
		{:else}
			{#if data.oidcIssuer}
				<button class="primary wide" type="button" onclick={signIn}>
					Sign in with {providerHost}
				</button>
				<p class="small">You will leave this page to sign in, then return here.</p>
				<hr />
			{/if}

			<form onsubmit={useApiKey}>
				<label for="api-key">{data.oidcIssuer ? 'Or use an API key' : 'API key'}</label>
				<input
					id="api-key"
					type="password"
					autocomplete="off"
					spellcheck="false"
					placeholder="sk_…"
					bind:value={apiKey}
					disabled={busy}
				/>
				<button type="submit" class="wide" disabled={busy}>
					{busy ? 'Signing in…' : 'Use this key'}
				</button>
			</form>
			{#if error}
				<p class="error">{error}</p>
			{/if}
			<p class="small">
				The server keeps your session in a cookie that page scripts cannot read. Closing the browser
				may sign you out.
			</p>
		{/if}
	</div>
</section>

<style>
	.sign-in {
		max-width: 28rem;
		margin: 3rem auto;
	}
	.body {
		display: grid;
		gap: 0.75rem;
	}
	.wide {
		width: 100%;
	}
	.notice {
		margin: 0;
		padding: 0.6rem 0.8rem;
		border-radius: var(--radius-sm);
		background: color-mix(in srgb, var(--accent) 12%, transparent);
	}
	form {
		display: grid;
		gap: 0.5rem;
	}
	label {
		font-weight: 550;
	}
	input {
		padding: 0.55rem 0.7rem;
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		font: inherit;
	}
	hr {
		width: 100%;
		border: 0;
		border-top: 1px solid var(--border);
		margin: 0.25rem 0;
	}
</style>
