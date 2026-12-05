import { signInUrl } from '../auth/session';
import type { components } from './schema';

export type SkillDto = components['schemas']['SkillDto'];
export type SkillPage = components['schemas']['SkillPageDto'];
export type FileDto = components['schemas']['FileDto'];
export type FileMeta = components['schemas']['FileMetaDto'];
export type FileInput = components['schemas']['FileInput'];

/** An error reply from the API, using its `{ error: { code, message } }` envelope. */
export class ApiError extends Error {
	constructor(
		readonly status: number,
		readonly code: string,
		message: string,
	) {
		super(message);
	}
}

/** Percent-encodes a skill or file path as one segment, as the API expects. */
const seg = encodeURIComponent;

async function request(
	method: string,
	path: string,
	options: {
		query?: Record<string, string | undefined>;
		body?: BodyInit;
		headers?: Record<string, string>;
	} = {},
): Promise<Response> {
	const params = new URLSearchParams();
	for (const [key, value] of Object.entries(options.query ?? {})) {
		if (value !== undefined) params.set(key, value);
	}
	const qs = params.toString();
	const response = await fetch(`/api/v1${path}${qs ? `?${qs}` : ''}`, {
		method,
		body: options.body,
		headers: options.headers,
		credentials: 'same-origin',
	});
	if (response.ok) return response;
	if (response.status === 401 && !path.startsWith('/auth/')) {
		window.location.assign(
			signInUrl(
				window.location.pathname + window.location.search,
				sessionWasActive() ? 'expired' : undefined,
			),
		);
	}

	let code = 'internal';
	let message = response.statusText || 'request failed';
	try {
		const body: unknown = await response.json();
		const detail = errorDetail(body);
		code = detail?.code ?? code;
		message = detail?.message ?? message;
	} catch {
		// Not an envelope, for example a proxy error page. Keep the status text.
	}
	throw new ApiError(response.status, code, message);
}

/** Reads the `{ error: { code, message } }` envelope, or nothing if the body has another shape. */
function errorDetail(body: unknown): { code?: string; message?: string } | undefined {
	if (typeof body !== 'object' || body === null || !('error' in body)) return undefined;
	const error = body.error;
	if (typeof error !== 'object' || error === null) return undefined;
	return {
		code: 'code' in error && typeof error.code === 'string' ? error.code : undefined,
		message: 'message' in error && typeof error.message === 'string' ? error.message : undefined,
	};
}

async function json<T>(response: Response): Promise<T> {
	const body: unknown = await response.json();
	// The response shape is the generated OpenAPI schema; the server is the source of truth for it.
	// oxlint-disable-next-line typescript/no-unsafe-type-assertion
	return body as T;
}

/** How this server signs users in. Public. */
export async function fetchAuthConfig(): Promise<components['schemas']['AuthConfigDto']> {
	return json(await request('GET', '/auth/config'));
}

/**
 * Whether this page has seen a signed-in user, so a later 401 means the session ended. A first visit
 * that was never signed in gets no "session ended" notice.
 */
let signedInThisPage = false;

export function sessionWasActive(): boolean {
	return signedInThisPage;
}

/** The signed-in caller, or `null` when there is no session. */
export async function getMe(): Promise<components['schemas']['PrincipalDto'] | null> {
	try {
		const me: components['schemas']['PrincipalDto'] = await json(await request('GET', '/auth/me'));
		signedInThisPage = true;
		return me;
	} catch (err) {
		if (err instanceof ApiError && err.status === 401) return null;
		throw err;
	}
}

/** Starts a session from an API key. The server checks the key and keeps no copy in the browser. */
export async function signInWithKey(key: string): Promise<components['schemas']['PrincipalDto']> {
	return json(
		await request('POST', '/auth/key-session', {
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ key }),
		}),
	);
}

/** Ends the session on the server and expires its cookie. */
export async function signOut(): Promise<void> {
	signedInThisPage = false;
	await request('POST', '/auth/logout');
}

export async function listSkills(cursor?: string): Promise<SkillPage> {
	return json(await request('GET', '/skills', { query: { cursor, limit: '100' } }));
}

export async function getSkill(path: string): Promise<SkillDto> {
	return json(await request('GET', `/skills/${seg(path)}`));
}

export async function createSkill(path: string, files: FileInput[]): Promise<SkillDto> {
	return json(
		await request('POST', '/skills', {
			body: JSON.stringify({ path, files }),
			headers: { 'Content-Type': 'application/json' },
		}),
	);
}

/** Downloads a skill and its files as a zip archive. */
export async function downloadArchive(path: string): Promise<Blob> {
	return (await request('GET', `/skills/${seg(path)}/archive`)).blob();
}

export async function deleteSkill(path: string): Promise<void> {
	await request('DELETE', `/skills/${seg(path)}`);
}

export async function getFile(skill: string, file: string): Promise<FileDto> {
	return json(await request('GET', `/skills/${seg(skill)}/files/${seg(file)}`));
}

/**
 * Creates or replaces a file, from text or raw bytes. Pass the file's current digest to replace it; omit it only
 * when creating. A stale digest throws an `ApiError` with status 409.
 */
export async function writeFile(
	skill: string,
	file: string,
	content: string | Blob,
	digest?: string,
): Promise<FileMeta> {
	const headers: Record<string, string> = { 'Content-Type': 'application/octet-stream' };
	if (digest) headers['If-Match'] = digest;
	return json(
		await request('PUT', `/skills/${seg(skill)}/files/${seg(file)}`, {
			body: typeof content === 'string' ? new TextEncoder().encode(content) : content,
			headers,
		}),
	);
}

/** Deletes a file. Pass its current digest, which the server checks; a stale digest throws an `ApiError` with status 409. */
export async function deleteFile(skill: string, file: string, digest: string): Promise<void> {
	await request('DELETE', `/skills/${seg(skill)}/files/${seg(file)}`, {
		headers: { 'If-Match': digest },
	});
}
