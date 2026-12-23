<script lang="ts">
	/** The `SKILL.md` frontmatter of a skill, shown in full width so every field is readable. */
	let { fields, onEdit }: { fields: Record<string, unknown>; onEdit?: () => void } = $props();

	// Identity fields first, then the rest in the order the file wrote them.
	const entries = $derived.by(() => {
		const rank = (key: string) => (key === 'name' ? 0 : key === 'description' ? 1 : 2);
		return Object.entries(fields).sort(([a], [b]) => rank(a) - rank(b));
	});

	function scalar(value: unknown): string | null {
		if (typeof value === 'string' || typeof value === 'number' || typeof value === 'boolean') {
			return String(value);
		}
		return null;
	}

	// Long text and structured values take a whole row, so they never squeeze into a narrow column.
	function wide(value: unknown): boolean {
		const text = scalar(value);
		return text === null || text.length > 90;
	}
</script>

<section class="panel">
	<header>
		<h2>Frontmatter</h2>
		<span class="badge">SKILL.md</span>
		{#if onEdit}
			<button class="small-btn" onclick={onEdit}>Edit</button>
		{/if}
	</header>
	<div class="body">
		{#if entries.length === 0}
			<p class="muted small">No frontmatter fields.</p>
		{:else}
			<dl class="fields">
				{#each entries as [key, value] (key)}
					<div class={['field', { wide: wide(value) }]}>
						<dt class="mono">{key}</dt>
						<dd>
							{#if scalar(value) !== null}
								{scalar(value)}
							{:else}
								<pre>{JSON.stringify(value, null, 2)}</pre>
							{/if}
						</dd>
					</div>
				{/each}
			</dl>
		{/if}
	</div>
</section>

<style>
	.fields {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(18rem, 1fr));
		gap: 1.1rem 2rem;
		margin: 0;
	}
	.field {
		display: grid;
		gap: 0.25rem;
		min-width: 0;
	}
	.field.wide {
		grid-column: 1 / -1;
	}
	dt {
		font-size: 0.78rem;
		color: var(--faint);
		letter-spacing: 0.02em;
	}
	dd {
		margin: 0;
		min-width: 0;
		overflow-wrap: anywhere;
	}
	pre {
		margin: 0;
		font-family: var(--mono);
		font-size: 0.82rem;
		background: var(--surface-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		padding: 0.6rem 0.75rem;
		overflow-x: auto;
		white-space: pre-wrap;
	}
	.body {
		padding: 1.25rem 1.25rem 1.1rem;
	}
	.small-btn {
		font-size: 0.85rem;
		padding: 0.3rem 0.7rem;
	}
</style>
