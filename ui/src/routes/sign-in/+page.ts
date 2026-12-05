import { fetchAuthConfig } from '#lib/api/client';
import { safeNext } from '#lib/auth/session';
import type { PageLoad } from './$types';

export const load: PageLoad = async ({ url }) => {
	const next = safeNext(url.searchParams.get('next'));
	const expired = url.searchParams.get('reason') === 'expired';
	const error = url.searchParams.get('error');
	try {
		const config = await fetchAuthConfig();
		return {
			next,
			expired,
			error,
			sessions: config.sessions,
			oidcIssuer: config.oidc_issuer ?? null,
			configError: '',
		};
	} catch {
		// The server is unreachable, so there is nothing to offer. Nothing can be signed into either.
		return {
			next,
			expired,
			error,
			sessions: false,
			oidcIssuer: null,
			configError: 'Could not reach the skills server to find out how to sign in.',
		};
	}
};
