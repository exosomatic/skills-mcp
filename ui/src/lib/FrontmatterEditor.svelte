<script lang="ts">
	import { stringify } from 'yaml';
	import { untrack } from 'svelte';
	import { ApiError } from '#lib/api/client';
	import FrontmatterRows from '#lib/FrontmatterRows.svelte';
	import { collectRows, rowsFrom, type Row } from '#lib/frontmatter-rows';

	let {
		fields,
		skillName,
		onSave,
		onCancel,
	}: {
		fields: Record<string, unknown>;
		skillName: string;
		onSave: (fields: Record<string, unknown>) => Promise<void>;
		onCancel: () => void;
	} = $props();

	let rows = $state<Row[]>(untrack(() => rowsFrom(fields)));
	let saving = $state(false);
	let error = $state('');
	const preview = $derived(collectRows(rows, skillName));

	async function save(event: SubmitEvent) {
		event.preventDefault();
		error = '';
		const result = collectRows(rows, skillName);
		if ('error' in result) {
			error = result.error;
			return;
		}
		saving = true;
		try {
			await onSave(result.fields);
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not save the frontmatter.';
		} finally {
			saving = false;
		}
	}
</script>

<form class="editor panel" onsubmit={save}>
	<header>
		<h2>Edit frontmatter</h2>
		<span class="hint">Saved into SKILL.md. The body below the frontmatter is kept as it is.</span>
	</header>

	<div class="body">
		<FrontmatterRows bind:rows {skillName} />
		<details class="preview">
			<summary>Preview generated YAML</summary>
			{#if 'fields' in preview}
				<pre class="code">{stringify(preview.fields, { lineWidth: 0 }).trimEnd()}</pre>
			{:else}
				<p class="hint">Complete the fields to preview valid YAML: {preview.error}</p>
			{/if}
		</details>
	</div>

	<footer>
		{#if error}
			<p class="error small">{error}</p>
		{:else}
			<span class="hint">Changes apply when you save.</span>
		{/if}
		<div class="actions">
			<button type="button" class="ghost" onclick={onCancel} disabled={saving}>Cancel</button>
			<button type="submit" class="primary" disabled={saving}>
				{saving ? 'Saving…' : 'Save frontmatter'}
			</button>
		</div>
	</footer>
</form>

<style>
	.hint {
		color: var(--faint);
		font-size: 0.82rem;
	}
	.body {
		padding: 1rem 1.25rem 1.25rem;
	}
	.preview {
		margin-top: 1.25rem;
		border-top: 1px solid var(--border);
		padding-top: 0.85rem;
	}
	.preview summary {
		cursor: pointer;
		font-size: 0.9rem;
		font-weight: 600;
	}
	.preview pre {
		margin-top: 0.75rem;
		padding: 0.85rem;
		overflow-x: auto;
		white-space: pre-wrap;
	}
	footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		flex-wrap: wrap;
		padding: 0.85rem 1.25rem;
		border-top: 1px solid var(--border);
		background: var(--surface-2);
	}
	footer .error {
		margin: 0;
	}
	.actions {
		display: flex;
		gap: 0.5rem;
	}
</style>
