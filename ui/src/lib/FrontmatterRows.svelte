<script lang="ts">
	import { newRow, type Row } from '#lib/frontmatter-rows';

	/** The field rows of a frontmatter form. The parent owns `rows` and turns them into fields. */
	let { rows = $bindable(), skillName }: { rows: Row[]; skillName: string } = $props();

	const guidance: Record<string, string> = {
		description: 'What the skill does and when an agent should use it. Up to 1024 characters.',
		license: 'License name or a reference to a bundled license file.',
		compatibility:
			'Optional environment requirements, such as products, packages, or network access. Up to 500 characters.',
		metadata: 'Optional JSON object whose values must all be strings.',
		'allowed-tools':
			'Space-separated pre-approved tool names. Experimental; clients may ignore this.',
	};

	const placeholder: Record<string, string> = {
		description: 'Describe the task and when to use this skill',
		license: 'MIT or LICENSE.txt',
		compatibility: 'Requires git and network access',
		metadata: '{\n  "author": "example-org",\n  "version": "1.0"\n}',
		'allowed-tools': 'Bash(git:*) Read',
	};

	/** Enough lines to show the value without scrolling, counting wrapped lines at about 70 characters. */
	function rowsFor(value: string): number {
		const lines = value
			.split('\n')
			.reduce((sum, line) => sum + Math.max(1, Math.ceil(line.length / 70)), 0);
		return Math.min(8, Math.max(1, lines));
	}

	function add() {
		rows = [...rows, newRow()];
	}

	function remove(id: number) {
		rows = rows.filter((row) => row.id !== id);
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
				<textarea
					value={row.locked ? skillName : row.value}
					placeholder={placeholder[row.key] ?? (row.json ? 'Enter a JSON value' : 'Value')}
					oninput={(event) => (row.value = event.currentTarget.value)}
					rows={rowsFor(row.locked ? skillName : row.value)}
					readonly={row.locked}
					class={row.json ? 'mono' : undefined}
					aria-label={`Value of ${row.key || 'new field'}`}></textarea>
				<div class="value-meta">
					{#if row.locked}
						<span class="hint">From the skill's path</span>
					{:else if guidance[row.key]}
						<span class="hint">{guidance[row.key]}</span>
					{:else if row.json}
						<span class="hint">JSON value</span>
					{/if}
				</div>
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

	<button type="button" class="add" onclick={add}>+ Add field</button>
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
