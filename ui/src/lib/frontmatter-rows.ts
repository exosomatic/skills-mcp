/** One editable field in a frontmatter form. Text is edited as text; anything else as JSON. */
export type Row = {
	id: number;
	key: string;
	value: string;
	json: boolean;
	locked: boolean;
	metadataEntries?: { key: string; value: string }[];
};

export type Collected = { fields: Record<string, unknown> } | { error: string };

let nextId = 0;

const rank = (key: string) => (key === 'name' ? 0 : key === 'description' ? 1 : 2);
const characterCount = (value: string) => value.match(/[\s\S]/gu)?.length ?? 0;

/** Rows for existing fields. `name` is locked: it always follows the skill's path. */
export function rowsFrom(fields: Record<string, unknown>): Row[] {
	return Object.entries(fields)
		.sort(([a], [b]) => rank(a) - rank(b))
		.map(([key, value]) => {
			const json = typeof value !== 'string';
			const metadataEntries =
				key === 'metadata' &&
				value !== null &&
				typeof value === 'object' &&
				!Array.isArray(value) &&
				Object.values(value).every((entryValue) => typeof entryValue === 'string')
					? Object.entries(value).map(([entryKey, entryValue]) => ({
							key: entryKey,
							value: String(entryValue),
						}))
					: undefined;
			return {
				id: nextId++,
				key,
				value: typeof value === 'string' ? value : JSON.stringify(value, null, 2),
				json,
				locked: key === 'name',
				metadataEntries,
			};
		});
}

export function newRow(): Row {
	return { id: nextId++, key: '', value: '', json: false, locked: false };
}

/** Turns the rows into frontmatter, checking what the form can check before saving. */
export function collectRows(rows: Row[], skillName: string): Collected {
	const out: Record<string, unknown> = {};
	const setField = (key: string, value: unknown) => {
		Object.defineProperty(out, key, {
			value,
			enumerable: true,
			configurable: true,
			writable: true,
		});
	};
	for (const row of rows) {
		const key = row.key.trim();
		if (!key) return { error: 'Every field needs a name.' };
		if (Object.hasOwn(out, key)) return { error: `"${key}" is listed more than once.` };
		if (row.locked) {
			setField(key, skillName);
		} else if (key === 'metadata' && row.metadataEntries) {
			const metadata: Record<string, string> = {};
			for (const entry of row.metadataEntries) {
				const entryKey = entry.key.trim();
				if (!entryKey) return { error: 'Metadata keys cannot be empty.' };
				if (Object.hasOwn(metadata, entryKey)) {
					return { error: `Metadata key "${entryKey}" is listed more than once.` };
				}
				metadata[entryKey] = entry.value;
			}
			setField(key, metadata);
		} else if (key === 'metadata' && !row.json) {
			return { error: 'metadata must be a mapping of string keys to string values.' };
		} else if (row.json) {
			let value: unknown;
			try {
				value = JSON.parse(row.value);
			} catch {
				return { error: `"${key}" must be valid JSON.` };
			}
			if (
				key === 'metadata' &&
				(value === null ||
					typeof value !== 'object' ||
					Array.isArray(value) ||
					Object.keys(value).some((item) => !item) ||
					Object.values(value).some((item) => typeof item !== 'string'))
			) {
				return { error: 'metadata must be a mapping of string keys to string values.' };
			}
			setField(key, value);
		} else {
			setField(key, row.value);
		}
	}
	for (const key of ['name', 'description', 'license', 'compatibility', 'allowed-tools']) {
		if (out[key] !== undefined && typeof out[key] !== 'string') {
			return { error: `"${key}" must be a string.` };
		}
	}
	if (typeof out.name !== 'string' || out.name.trim() === '') {
		return { error: 'name is required.' };
	}
	if (characterCount(out.name) > 64) return { error: 'name must be 64 characters or fewer.' };
	if (!/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(out.name)) {
		return { error: 'name must use lowercase letters, digits, and single hyphens.' };
	}
	if (typeof out.description !== 'string' || out.description.trim() === '') {
		return { error: 'description is required.' };
	}
	if (typeof out.description === 'string' && characterCount(out.description) > 1024) {
		return { error: 'description must be 1024 characters or fewer.' };
	}
	if (typeof out.compatibility === 'string' && !out.compatibility.trim()) {
		return { error: 'compatibility cannot be empty.' };
	}
	if (typeof out.compatibility === 'string' && characterCount(out.compatibility) > 500) {
		return { error: 'compatibility must be 500 characters or fewer.' };
	}
	return { fields: out };
}
