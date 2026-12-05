import { error, redirect } from '@sveltejs/kit';
import { ApiError, sessionWasActive } from '#lib/api/client';
import { signInUrl } from '#lib/auth/session';

/**
 * Runs an API call inside a load function. An API failure becomes a SvelteKit error with the
 * server's status and message, so the error page shows the real reason instead of "Internal Error".
 * A refused session sends the user to sign in again.
 */
export async function apiLoad<T>(run: () => Promise<T>): Promise<T> {
	try {
		return await run();
	} catch (err) {
		if (err instanceof ApiError && err.status === 401) {
			const reason = sessionWasActive() ? 'expired' : undefined;
			redirect(307, signInUrl(window.location.pathname + window.location.search, reason));
		}
		if (err instanceof ApiError) throw error(err.status, err.message);
		throw error(503, 'Could not reach the skills server. Check that it is running, then reload.');
	}
}
