import { redirect } from '@sveltejs/kit';
import { getMe, sessionWasActive } from '#lib/api/client';
import { signInUrl } from '#lib/auth/session';
import type { LayoutLoad } from './$types';

// Client-rendered only. The server serves index.html for every UI path.
export const ssr = false;
export const prerender = false;

// Every page needs a signed-in user, except the sign-in page itself. The server decides who that is,
// from the session cookie; the UI never sees a token.
export const load: LayoutLoad = async ({ url }) => {
	const me = await getMe();
	if (me === null && !url.pathname.startsWith('/sign-in')) {
		const reason = sessionWasActive() ? 'expired' : undefined;
		redirect(307, signInUrl(url.pathname + url.search, reason));
	}
	return { me };
};
