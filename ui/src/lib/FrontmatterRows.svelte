<script lang="ts">
	import { newRow, type Row } from '#lib/frontmatter-rows';

	/** The field rows of a frontmatter form. The parent owns `rows` and turns them into fields. */
	let { rows = $bindable(), skillName }: { rows: Row[]; skillName: string } = $props();

	const guidance: Record<string, string> = {
		description: 'What the skill does and when an agent should use it. Up to 1024 characters.',
		license: 'License name or a reference to a bundled license file.',
		compatibility:
			'Optional environment requirements, such as products, packages, or network access. Up to 500 characters.',
		metadata: 'Optional mapping of non-empty string keys to string values.',
		'allowed-tools':
			'Space-separated pre-approved tool names. Experimental; clients may ignore this.',
	};

	const placeholders: Record<string, string> = {
		description: 'Describe the task and when to use this skill',
		license: 'MIT or LICENSE.txt',
		compatibility: 'Requires git and network access',
		'allowed-tools': 'Type a tool name, then press Enter',
	};

	/** Enough lines to show the value without scrolling, counting wrapped lines at about 70 characters. */
	function rowsFor(value: string): number {
		const lines = value
			.split('\n')
			.reduce((sum, line) => sum + Math.max(1, Math.ceil(line.length / 70)), 0);
		return Math.min(8, Math.max(1, lines));
	}

	const commonFields = [
		{ key: 'license', value: '' },
		{ key: 'compatibility', value: '' },
		{ key: 'allowed-tools', value: '' },
		{ key: 'metadata', value: '{}' },
	];

	function add(key = '') {
		const row = newRow();
		row.key = key;
		if (key === 'metadata') {
			row.value = '{}';
			row.json = true;
			row.metadataEntries = [];
		}
		rows = [...rows, row];
	}

	function addCommonField(key: string) {
		if (!rows.some((row) => row.key === key)) add(key);
	}

	function remove(id: number) {
		rows = rows.filter((row) => row.id !== id);
	}

	function toolNames(value: string): string[] {
		return [...new Set(value.split(/[\s,]+/).filter(Boolean))];
	}

	function addTools(row: Row, event: KeyboardEvent) {
		if (event.key !== 'Enter' && event.key !== ',') return;
		event.preventDefault();
		const input = event.currentTarget as HTMLInputElement;
		const additions = toolNames(input.value);
		row.value = [...new Set([...toolNames(row.value), ...additions])].join(' ');
		input.value = '';
	}

	function removeTool(row: Row, tool: string) {
		row.value = toolNames(row.value)
			.filter((name) => name !== tool)
			.join(' ');
	}

	function updateMetadata(row: Row, index: number, field: 'key' | 'value', value: string) {
		if (!row.metadataEntries) return;
		row.metadataEntries[index] = { ...row.metadataEntries[index], [field]: value };
		row.metadataEntries = [...row.metadataEntries];
	}

	function addMetadata(row: Row) {
		row.metadataEntries = [...(row.metadataEntries ?? []), { key: '', value: '' }];
	}

	function removeMetadata(row: Row, index: number) {
		row.metadataEntries = (row.metadataEntries ?? []).filter((_, i) => i !== index);
	}

	function characterCount(value: string): number {
		return value.match(/[\\s\\S]/gu)?.length ?? 0;
	}

	function fieldHint(row: Row): string {
		if (row.key === 'name' && characterCount(skillName) > 64)
			return 'Name must be 64 characters or fewer.';
		if (row.key === 'name' && !/^[a-z0-9]+(?:-[a-z0-9]+)*$/.test(skillName)) {
			return 'Name must use lowercase letters, digits, and single hyphens.';
		}
		if (row.key === 'description') {
			if (!row.value.trim()) return 'Required.';
			if (characterCount(row.value) > 1024) return `${characterCount(row.value)}/1024 characters`;
		}
		if (row.key === 'compatibility' && !row.value.trim()) return 'Cannot be empty.';
		if (row.key === 'compatibility' && characterCount(row.value) > 500) {
			return `${characterCount(row.value)}/500 characters`;
		}
		if (row.key === 'metadata' && !row.metadataEntries) {
			return 'Metadata must be a mapping of string keys to string values.';
		}
		if (row.key === 'metadata' && row.metadataEntries) {
			const keys = row.metadataEntries.map((entry) => entry.key.trim()).filter(Boolean);
			if (keys.length !== new Set(keys).size) return 'Metadata keys must be unique.';
			if (row.metadataEntries.some((entry) => !entry.key.trim()))
				return 'Metadata keys cannot be empty.';
		}
		return '';
	}
</script>

<div class="rows">
	{#each rows as row (row.id)}
		<div class={['field', { locked: row.locked }]}>
			<div class="key">
				{#if row.locked}
					<span class="mono key-text">{row.key}</span>
				{:else}
					<input
						class="mono"
						bind:value={row.key}
						placeholder="field name"
						aria-label="Field name"
					/>
				{/if}
			</div>
			<div class="value">
				{#if (row.key === 'license' || row.key === 'compatibility') && !row.locked && !row.json}
					<input
						bind:value={row.value}
						aria-label={`Value of ${row.key}`}
						placeholder={placeholders[row.key] ?? 'Value'}
					/>
					<span class="hint">{guidance[row.key]}</span>
				{:else if row.key === 'metadata' && row.metadataEntries}
					<div class="metadata-list">
						{#each row.metadataEntries as entry, index (index)}
							<div class="metadata-entry">
								<input
									value={entry.key}
									oninput={(event) => updateMetadata(row, index, 'key', event.currentTarget.value)}
									placeholder="Key"
									aria-label="Metadata key"
								/>
								<input
									value={entry.value}
									oninput={(event) =>
										updateMetadata(row, index, 'value', event.currentTarget.value)
									}
									placeholder="String value"
									aria-label="Metadata value"
								/>
								<button
									type="button"
									class="ghost"
									onclick={() => removeMetadata(row, index)}
									aria-label="Remove metadata entry"
								>
									×
								</button>
							</div>
						{/each}
					</div>
					<button type="button" class="add" onclick={() => addMetadata(row)}>
						+ Add metadata entry
					</button>
					<span class="hint">{guidance.metadata}</span>
				{:else if row.key === 'allowed-tools' && !row.locked}
					<div class="tool-list">
						{#each toolNames(row.value) as tool (tool)}
							<span class="tool-chip">
								{tool}
								<button
									type="button"
									onclick={() => removeTool(row, tool)}
									aria-label={`Remove ${tool}`}
								>
									×
								</button>
							</span>
						{/each}
					</div>
					<input
						placeholder={placeholders['allowed-tools']}
						aria-label="Add an allowed tool"
						onkeydown={(event) => addTools(row, event)}
					/>
					<span class="hint">{guidance['allowed-tools']}</span>
				{:else}
					<textarea
						value={row.locked ? skillName : row.value}
						placeholder={placeholders[row.key] ?? (row.json ? 'Enter a JSON value' : 'Value')}
						oninput={(event) => (row.value = event.currentTarget.value)}
						rows={rowsFor(row.locked ? skillName : row.value)}
						readonly={row.locked}
						class={row.json ? 'mono' : undefined}
						aria-label={`Value of ${row.key || 'new field'}`}
					></textarea>
					{#if row.locked}
						<span class="hint">From the skill's path</span>
					{:else if guidance[row.key]}
						<span class="hint">
							{guidance[row.key]}
						</span>
					{:else if row.json}
						<span class="hint">JSON value</span>
					{/if}
				{/if}
				{#if fieldHint(row)}<span class="field-hint error">{fieldHint(row)}</span>{/if}
			</div>
			{#if row.locked}
				<span class="spacer" aria-hidden="true"></span>
			{:else}
				<button
					type="button"
					class="ghost remove"
					onclick={() => remove(row.id)}
					aria-label={`Remove ${row.key || 'new field'}`}
				>
					Remove
				</button>
			{/if}
		</div>
	{/each}

	<div class="add-fields">
		<button type="button" class="add" onclick={() => add()}>+ Add custom field</button>
		{#each
			commonFields.filter(
				(field) => !rows.some((row) => row.key === field.key),
			) as field (field.key)
		}
			<button type="button" class="add" onclick={() => addCommonField(field.key)}>
				+ {field.key}
			</button>
		{/each}
	</div>
</div>

<style>
	.hint {
		color: var(--faint);
		font-size: 0.82rem;
	}
	.rows {
		display: grid;
		gap: 0.9rem;
	}
	.field {
		display: grid;
		grid-template-columns: minmax(8rem, 12rem) minmax(0, 1fr) auto;
		gap: 0.75rem;
		align-items: start;
		padding-bottom: 0.9rem;
		border-bottom: 1px solid var(--border);
	}
	.field:last-of-type {
		border-bottom: 0;
	}
	.key-text {
		display: inline-block;
		padding-top: 0.5rem;
		color: var(--muted);
	}
	.value {
		display: grid;
		gap: 0.3rem;
		min-width: 0;
	}
	.tool-list {
		display: flex;
		flex-wrap: wrap;
		gap: 0.35rem;
	}
	.tool-chip {
		display: inline-flex;
		align-items: center;
		gap: 0.25rem;
		padding: 0.2rem 0.45rem;
		border: 1px solid var(--border);
		border-radius: 999px;
		font-family: var(--mono);
		font-size: 0.85rem;
	}
	.tool-chip button {
		padding: 0;
		border: 0;
		background: transparent;
		color: var(--muted);
	}
	textarea {
		resize: vertical;
		min-height: 2.4rem;
	}
	textarea[readonly] {
		background: var(--surface-2);
		color: var(--muted);
	}
	.value-meta {
		min-height: 1rem;
	}
	.remove {
		color: var(--muted);
		font-size: 0.85rem;
		padding: 0.45rem 0.6rem;
	}
	.remove:hover:not(:disabled) {
		color: var(--danger);
	}
	.spacer {
		width: 4rem;
	}
	.add-fields {
		display: flex;
		flex-wrap: wrap;
		gap: 0.5rem;
	}
	.add {
		justify-self: start;
		border-style: dashed;
		color: var(--accent);
		background: transparent;
	}
	@media (max-width: 720px) {
		.field {
			grid-template-columns: minmax(0, 1fr) auto;
		}
		.field .key {
			grid-column: 1 / -1;
		}
		.spacer {
			display: none;
		}
	}
</style>
