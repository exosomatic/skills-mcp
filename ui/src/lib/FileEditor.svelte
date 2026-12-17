<script lang="ts">
	import { untrack } from 'svelte';
	import { goto, invalidateAll } from '$app/navigation';
	import { ApiError, deleteFile, writeFile, type FileDto } from '#lib/api/client';
	import Frontmatter from '#lib/Frontmatter.svelte';
	import { formatBytes } from '#lib/format';
	import { joinSkillMd, splitSkillMd } from '#lib/skillmd';

	let {
		skill,
		file,
		loaded,
		frontmatter,
		managed,
	}: {
		skill: string;
		file: string;
		loaded: FileDto;
		frontmatter: Record<string, unknown>;
		managed: boolean;
	} = $props();

	const isText = $derived(loaded.encoding === 'utf8');
	const isSkillMd = $derived(file === 'SKILL.md');

	// Starts from the loaded version. The parent keys this component on that version, so a
	// reload or another file starts again from scratch.
	let digest = $state(untrack(() => loaded.digest));
	// SKILL.md is edited as its body only. Its frontmatter is edited on the skill page, and is kept here
	// exactly as it is in the file.
	let frontmatterRaw = $state(untrack(() => splitSkillMd(loaded.content).frontmatter));
	let saved = $state(
		untrack(() => {
			if (loaded.encoding !== 'utf8') return '';
			return file === 'SKILL.md' ? splitSkillMd(loaded.content).body : loaded.content;
		}),
	);
	let typed = $state<string | null>(null);
	const content = $derived(typed ?? saved);
	const dirty = $derived(content !== saved);

	let busy = $state(false);
	let message = $state('');
	let conflict = $state(false);
	let error = $state('');

	async function save(event: SubmitEvent) {
		event.preventDefault();
		busy = true;
		error = '';
		message = '';
		try {
			const payload = isSkillMd ? joinSkillMd(frontmatterRaw, content) : content;
			const meta = await writeFile(skill, file, payload, digest);
			digest = meta.digest;
			saved = content;
			typed = null;
			conflict = false;
			message = 'Saved.';
		} catch (err) {
			if (err instanceof ApiError && err.status === 409) {
				conflict = true;
			} else {
				error = err instanceof ApiError ? err.message : 'Could not save the file.';
			}
		} finally {
			busy = false;
		}
	}

	async function reload() {
		if (dirty && !confirm('Discard your unsaved changes and load the current file?')) return;
		await invalidateAll();
	}

	async function remove() {
		if (!confirm(`Delete ${file} from ${skill}?`)) return;
		busy = true;
		error = '';
		try {
			await deleteFile(skill, file, digest);
			await goto(`/skills/${skill}`);
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not delete the file.';
			busy = false;
		}
	}
</script>

<nav class="crumbs" aria-label="Breadcrumb">
	<a href="/">Skills</a>
	<span class="sep">/</span>
	<a href="/skills/{skill}">{skill}</a>
	<span class="sep">/</span>
	<span class="current">{file}</span>
</nav>

<header class="page-head">
	<div>
		<h1 class="mono file-name">{file}</h1>
		<div class="meta">
			<span class="badge">{loaded.mime_type}</span>
			<span class="badge">{formatBytes(loaded.size)}</span>
			{#if !isText}<span class="badge">binary</span>{/if}
		</div>
	</div>
</header>

<div class="meta-block">
	<Frontmatter fields={frontmatter} />
</div>

{#if managed}
	<p class="scope muted small">
		This skill is managed by a declarative source. Update its source to change these files.
	</p>
{/if}

{#if conflict}
	<div class="banner" role="alert">
		<strong>This file changed since you opened it.</strong>
		<p class="small">
			Reloading loads the current version and discards your unsaved text, so copy it first if you
			need it.
		</p>
		<div class="row">
			<button onclick={reload}>Reload current version</button>
		</div>
	</div>
{/if}

{#if isText}
	{#if isSkillMd}
		<p class="scope muted small">
			The frontmatter is edited on the <a href="/skills/{skill}">skill page</a>. This editor covers
			the Markdown body.
		</p>
	{/if}
	<form class="panel editor" onsubmit={save}>
		<textarea
			class="code"
			value={content}
			oninput={(event) => (typed = event.currentTarget.value)}
			disabled={busy}
			readonly={managed}
			spellcheck="false"></textarea>
		<footer>
			<div class="status small">
				{#if dirty}
					<span class="dot"></span><span>Unsaved changes</span>
				{:else if message}
					<span class="ok">{message}</span>
				{:else}
					<span class="muted">All changes saved</span>
				{/if}
			</div>
			{#if !managed}<button type="submit" class="primary" disabled={busy || !dirty}>Save</button
				>{/if}
		</footer>
	</form>
{:else}
	<section class="panel binary">
		<div class="empty">
			<p>This is a binary file, so it can't be edited here.</p>
			<p class="small">
				{managed
					? 'This source-managed file is read-only.'
					: 'Replace it by uploading a new version from the skill page.'}
			</p>
		</div>
	</section>
{/if}

{#if error}
	<p class="error">{error}</p>
{/if}

<section class="danger-zone">
	<div>
		<h2>Delete file</h2>
		{#if isSkillMd}
			<p class="small muted">
				SKILL.md defines the skill, so it can't be deleted on its own. Delete the whole skill
				instead.
			</p>
		{:else if managed}
			<p class="small muted">This source-managed file is read-only.</p>
		{:else}
			<p class="small muted">Removes this file from the skill. This can't be undone.</p>
		{/if}
	</div>
	{#if !isSkillMd && !managed}
		<button class="danger" onclick={remove} disabled={busy}>Delete file</button>
	{/if}
</section>

<style>
	.scope {
		margin-bottom: 0.6rem;
	}
	.meta-block {
		margin-bottom: 1.25rem;
	}
	.crumbs .current {
		color: var(--text);
	}
	.file-name {
		font-size: 1.35rem;
		word-break: break-all;
	}
	.meta {
		display: flex;
		gap: 0.4rem;
		flex-wrap: wrap;
		margin-top: 0.55rem;
	}
	.editor textarea {
		border: 0;
		border-radius: 0;
		box-shadow: none;
		background: var(--surface);
		min-height: 28rem;
		padding: 1rem 1.1rem;
	}
	.editor textarea:focus {
		box-shadow: none;
	}
	.editor footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		padding: 0.7rem 1rem;
		border-top: 1px solid var(--border);
		background: var(--surface-2);
	}
	.status {
		display: inline-flex;
		align-items: center;
		gap: 0.45rem;
	}
	.dot {
		width: 7px;
		height: 7px;
		border-radius: 50%;
		background: #d4a017;
	}
	.ok {
		color: #22a06b;
	}
	.binary .empty {
		padding: 2.5rem 1rem;
	}
	.banner {
		background: var(--warn-bg);
		border: 1px solid color-mix(in srgb, #d4a017 35%, transparent);
		border-radius: var(--radius);
		padding: 0.9rem 1.05rem;
		margin-bottom: 1.1rem;
	}
	.banner strong {
		display: block;
		margin-bottom: 0.25rem;
	}
	.banner p {
		margin-bottom: 0.6rem;
	}
	.danger-zone {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		flex-wrap: wrap;
		margin-top: 1.5rem;
		padding: 1rem 1.1rem;
		border: 1px solid color-mix(in srgb, var(--danger) 25%, var(--border));
		border-radius: var(--radius);
	}
	.danger-zone h2 {
		font-size: 0.92rem;
		margin-bottom: 0.2rem;
	}
	.danger-zone p {
		margin: 0;
	}
</style>
