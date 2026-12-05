import { unzipSync } from 'fflate';
import type { FileInput } from '#lib/api/client';

// The same limits the server enforces for one skill.
const MAX_FILES = 512;
const MAX_BYTES = 16 * 1024 * 1024;

export type SkillZip = {
	/** Files as they will be stored, relative to the skill root. */
	files: FileInput[];
	/** Their total size in bytes, before encoding. */
	bytes: number;
};

/**
 * Reads a zip of a skill. Its SKILL.md must sit at the root of the archive, or inside one top-level
 * folder, which is then treated as the skill root. macOS metadata is ignored.
 */
export function readSkillZip(data: Uint8Array): SkillZip {
	const entries = unzipSync(data);
	const names = Object.keys(entries).filter(
		(name) =>
			!name.endsWith('/') &&
			!name.startsWith('__MACOSX/') &&
			!name.split('/').some((part) => part === '.DS_Store'),
	);

	let prefix = '';
	if (!names.includes('SKILL.md')) {
		const nested = names.filter(
			(name) => name.split('/').length === 2 && name.endsWith('/SKILL.md'),
		);
		if (nested.length !== 1) {
			throw new Error('The zip needs a SKILL.md at its root, or inside one folder.');
		}
		prefix = (nested[0] ?? '').slice(0, -'SKILL.md'.length);
	}

	const selected = names.filter((name) => name.startsWith(prefix));
	if (selected.length > MAX_FILES) {
		throw new Error(`The zip has ${selected.length} files; a skill can have at most ${MAX_FILES}.`);
	}

	let bytes = 0;
	const files: FileInput[] = [];
	for (const name of selected) {
		const rel = name.slice(prefix.length);
		const content = entries[name];
		if (!rel || content === undefined) continue;
		if (rel.split('/').some((part) => part === '..' || part === '')) {
			throw new Error(`"${name}" is not a valid path inside the skill.`);
		}
		bytes += content.byteLength;
		if (bytes > MAX_BYTES) {
			throw new Error('The skill is larger than 16 MiB.');
		}
		files.push(toFileInput(rel, content));
	}
	return { files, bytes };
}

/** Text files are sent as text, anything else as base64, matching how the API returns them. */
function toFileInput(path: string, data: Uint8Array): FileInput {
	try {
		const content = new TextDecoder('utf-8', { fatal: true }).decode(data);
		return { path, content, encoding: 'utf8' };
	} catch {
		return { path, content: base64(data), encoding: 'base64' };
	}
}

function base64(data: Uint8Array): string {
	let binary = '';
	const chunk = 0x8000;
	for (let i = 0; i < data.length; i += chunk) {
		binary += String.fromCharCode(...data.subarray(i, i + chunk));
	}
	return btoa(binary);
}
