/**
 * Helpers for the sign-in redirect. The UI holds no credential: the server keeps the session in an
 * HttpOnly cookie that page scripts cannot read.
 */

/**
 * Keeps only a path on this site, so `next` cannot send the user to another origin. Anything else
 * becomes `/`.
 */
export function safeNext(next: string | null | undefined): string {
	if (!next || !next.startsWith('/') || next.startsWith('//') || next.startsWith('/\\')) return '/';
	return next;
}

/** Where to send a signed-out user. `next` is the path to return to after signing in. */
export function signInUrl(next?: string, reason?: 'expired' | 'declined' | 'failed'): string {
	const params = new URLSearchParams();
	const target = safeNext(next);
	if (target !== '/') params.set('next', target);
	if (reason === 'expired') params.set('reason', 'expired');
	else if (reason) params.set('error', reason);
	const qs = params.toString();
	return `/sign-in${qs ? `?${qs}` : ''}`;
}
