/** One editable field in a frontmatter form. Text is edited as text; anything else as JSON. */
export type Row = {
	id: number;
	key: string;
	value: string;
	json: boolean;
	locked: boolean;
};

export type Collected = { fields: Record<string, unknown> } | { error: string };

let nextId = 0;

const rank = (key: string) => (key === 'name' ? 0 : key === 'description' ? 1 : 2);

/** Rows for existing fields. `name` is locked: it always follows the skill's path. */
export function rowsFrom(fields: Record<string, unknown>): Row[] {
	return Object.entries(fields)
		.sort(([a], [b]) => rank(a) - rank(b))
		.map(([key, value]) => {
			const json = typeof value !== 'string';
			return {
				id: nextId++,
				key,
				value: typeof value === 'string' ? value : JSON.stringify(value, null, 2),
				json,
				locked: key === 'name',
			};
		});
}

export function newRow(): Row {
	return { id: nextId++, key: '', value: '', json: false, locked: false };
}

/** Turns the rows into frontmatter, checking what the form can check before saving. */
export function collectRows(rows: Row[], skillName: string): Collected {
	const out: Record<string, unknown> = {};
	for (const row of rows) {
		const key = row.key.trim();
		if (!key) return { error: 'Every field needs a name.' };
		if (key in out) return { error: `"${key}" is listed more than once.` };
		if (row.locked) {
			out[key] = skillName;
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
					Object.values(value).some((item) => typeof item !== 'string'))
			) {
				return { error: 'metadata must be a mapping of string keys to string values.' };
			}
			out[key] = value;
		} else {
			out[key] = row.value;
		}
	}
	if (typeof out.description !== 'string' || out.description.trim() === '') {
		return { error: 'description is required.' };
	}
	return { fields: out };
}
