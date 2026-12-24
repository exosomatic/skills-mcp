<script lang="ts">
	import { newRow, type Row } from '#lib/frontmatter-rows';

	/** The field rows of a frontmatter form. The parent owns `rows` and turns them into fields. */
	let { rows = $bindable(), skillName }: { rows: Row[]; skillName: string } = $props();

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
				{#if (row.key === 'license' || row.key === 'compatibility') && !row.locked}
					<input
						bind:value={row.value}
						aria-label={`Value of ${row.key}`}
						placeholder={row.key === 'license' ? 'e.g. MIT' : 'e.g. Requires a POSIX shell'}
					/>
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
						placeholder="Type a tool name, then press Enter"
						aria-label="Add an allowed tool"
						onkeydown={(event) => addTools(row, event)}
					/>
					<span class="hint">Space-delimited in frontmatter. Tool names are free-form.</span>
				{:else}
					<textarea
						value={row.locked ? skillName : row.value}
						oninput={(event) => (row.value = event.currentTarget.value)}
						rows={rowsFor(row.locked ? skillName : row.value)}
						readonly={row.locked}
						class={row.json ? 'mono' : undefined}
						aria-label={`Value of ${row.key || 'new field'}`}></textarea>
					{#if row.locked}<span class="hint">From the skill's path</span>{:else if row.json}<span
							class="hint"
						>
							JSON value
						</span>{/if}
				{/if}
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
		{#each commonFields.filter((field) => !rows.some((row) => row.key === field.key)) as field (field.key)}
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
