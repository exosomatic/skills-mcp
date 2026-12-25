<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { ApiError, createSkill, type FileInput } from '#lib/api/client';
	import FrontmatterRows from '#lib/FrontmatterRows.svelte';
	import { formatBytes } from '#lib/format';
	import { collectRows, rowsFrom, type Row } from '#lib/frontmatter-rows';
	import { joinSkillMd } from '#lib/skillmd';
	import { readSkillZip, type SkillZip } from '#lib/zip';

	// `?parent=acme/billing` starts a nested skill: its path begins with the parent's path.
	const parent = $derived((page.url.searchParams.get('parent') ?? '').replace(/^\/+|\/+$/g, ''));

	const DESCRIPTION_PLACEHOLDER = 'Explain what this skill does and when an agent should use it.';

	function cleanPath(value: string) {
		return value.trim().replace(/^\/+|\/+$/g, '');
	}

	function titleCase(name: string) {
		return name
			.split(/[-_]/)
			.filter(Boolean)
			.map((word) => word.charAt(0).toUpperCase() + word.slice(1))
			.join(' ');
	}

	function bodyTemplate(name: string) {
		return `# ${titleCase(name)}

## When to use

Describe the requests or situations where this skill applies.

## Steps

1. Describe the first step.
2. Describe the next step.
`;
	}

	let mode = $state<'write' | 'zip'>('write');
	let typedPath = $state('');
	// The frontmatter rows. `name` is locked and follows the path; the description starts as a placeholder.
	let rows = $state<Row[]>(rowsFrom({ name: 'my-skill', description: DESCRIPTION_PLACEHOLDER }));
	// Null until the user types. Until then the body template follows the path.
	let typedBody = $state<string | null>(null);
	let saving = $state(false);
	let error = $state('');
	let zip = $state<SkillZip | null>(null);
	let zipName = $state('');
	let dragging = $state(false);

	// The path the skill will be created at.
	const skillPath = $derived(
		parent ? [parent, cleanPath(typedPath)].filter(Boolean).join('/') : cleanPath(typedPath),
	);
	const lastSegment = $derived(skillPath.split('/').pop() ?? '');
	const skillName = $derived(lastSegment || 'my-skill');
	const body = $derived(typedBody ?? bodyTemplate(skillName));
	const parts = $derived(parent ? parent.split('/') : []);
	const hasSkillMd = $derived(zip?.files.some((f) => f.path === 'SKILL.md') ?? false);

	async function loadZip(file: File | undefined) {
		zip = null;
		zipName = '';
		error = '';
		if (!file) return;
		try {
			zip = readSkillZip(new Uint8Array(await file.arrayBuffer()));
			zipName = file.name;
		} catch (err) {
			error = err instanceof Error ? err.message : 'Could not read the zip.';
		}
	}

	function onZipPick(event: Event & { currentTarget: HTMLInputElement }) {
		void loadZip(event.currentTarget.files?.[0]);
	}

	function onZipDrop(event: DragEvent) {
		event.preventDefault();
		dragging = false;
		void loadZip(event.dataTransfer?.files[0]);
	}

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		error = '';
		if (!skillPath) {
			error = 'Enter a path for the skill.';
			return;
		}
		let files: FileInput[];
		if (mode === 'zip') {
			if (!zip) {
				error = 'Choose a zip first.';
				return;
			}
			files = zip.files;
		} else {
			const result = collectRows(rows, skillName);
			if ('error' in result) {
				error = result.error;
				return;
			}
			if (body.trim() === '') {
				error = 'The body needs some content.';
				return;
			}
			files = [{ path: 'SKILL.md', content: joinSkillMd(result.fields, body), encoding: 'utf8' }];
		}
		saving = true;
		try {
			await createSkill(skillPath, files);
			await goto(`/skills/${skillPath}`);
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not create the skill.';
		} finally {
			saving = false;
		}
	}

	const cancelHref = $derived(parent ? `/skills/${parent}` : '/');
</script>

<svelte:head>
	<title>{parent ? 'New nested skill' : 'New skill'} · skills-mcp</title>
</svelte:head>

<nav class="crumbs" aria-label="Breadcrumb">
	<a href="/">Skills</a>
	{#each parts as part, i (i)}
		<span class="sep">/</span>
		<a href={`/skills/${parts.slice(0, i + 1).join('/')}`}>{part}</a>
	{/each}
	<span class="sep">/</span>
	<span class="current">New</span>
</nav>

<header class="page-head">
	<div>
		<h1>{parent ? 'New nested skill' : 'New skill'}</h1>
		<p class="lead">
			{#if parent}
				Created inside <code>{parent}</code>. Its path starts with that skill's path.
			{:else}
				A skill is a folder with a <code>SKILL.md</code>. Its path, such as
				<code>team/billing/refunds</code>, sets where it sits.
			{/if}
		</p>
	</div>
</header>

<form class="stack" onsubmit={submit}>
	<section class="panel">
		<header><h2>Path</h2></header>
		<div class="body">
			<div class="path-input">
				{#if parent}
					<span class="prefix mono">{parent}/</span>
				{/if}
				<input
					class="mono"
					bind:value={typedPath}
					placeholder={parent ? 'refunds' : 'team/billing/refunds'}
					aria-label="Skill path"
					required
				/>
			</div>
			<p class="hint">
				{#if skillPath}
					Created at <code>{skillPath}</code>. The last segment is written to <code>name</code> in
					SKILL.md.
				{:else}
					Use slashes to nest skills. The last segment is written to <code>name</code> in SKILL.md.
				{/if}
			</p>
		</div>
	</section>

	<div class="mode-row">
		<span class="hint">How to start</span>
		<div class="segmented" role="tablist" aria-label="How to start">
			<button
				type="button"
				role="tab"
				aria-selected={mode === 'write'}
				class={mode === 'write' ? 'active' : undefined}
				onclick={() => (mode = 'write')}
			>
				Write SKILL.md
			</button>
			<button
				type="button"
				role="tab"
				aria-selected={mode === 'zip'}
				class={mode === 'zip' ? 'active' : undefined}
				onclick={() => (mode = 'zip')}
			>
				Upload a zip
			</button>
		</div>
	</div>

	{#if mode === 'write'}
		<section class="panel">
			<header>
				<h2>Frontmatter</h2>
				<span class="badge">SKILL.md</span>
			</header>
			<div class="body">
				<FrontmatterRows bind:rows {skillName} />
			</div>
			<footer>
				<span class="hint">Name follows the path. Description is required.</span>
			</footer>
		</section>

		<section class="panel">
			<header><h2>Body</h2></header>
			<div class="body">
				<textarea
					class="code"
					value={body}
					oninput={(event) => (typedBody = event.currentTarget.value)}
					aria-label="Markdown body"
					required
				></textarea>
				<p class="hint">
					Replace the placeholders. You can add more files after the skill is created.
				</p>
			</div>
		</section>
	{:else}
		<section class="panel">
			<header><h2>Zip</h2></header>
			<div class="body stack-sm">
				<label
					class={['dropzone', { over: dragging }]}
					ondragover={(e) => {
						e.preventDefault();
						dragging = true;
					}}
					ondragleave={() => (dragging = false)}
					ondrop={onZipDrop}
				>
					<input type="file" accept=".zip,application/zip" onchange={onZipPick} />
					<strong>{zipName ? 'Choose a different zip' : 'Choose a zip or drop it here'}</strong>
					<span class="small">The zip's root, or one folder inside it, must hold a SKILL.md.</span>
				</label>

				{#if zip}
					<div class="summary">
						<div class="summary-head">
							<span class="mono">{zipName}</span>
							<span class="badge">{zip.files.length} files · {formatBytes(zip.bytes)}</span>
							{#if hasSkillMd}<span class="ok">SKILL.md found</span>{/if}
						</div>
						<ul class="preview mono">
							{#each zip.files.slice(0, 12) as file (file.path)}
								<li>{file.path}</li>
							{/each}
							{#if zip.files.length > 12}
								<li class="muted">and {zip.files.length - 12} more</li>
							{/if}
						</ul>
					</div>
				{/if}
			</div>
		</section>
	{/if}

	<section class="panel submit">
		<footer>
			{#if error}
				<p class="error small">{error}</p>
			{:else}
				<span class="hint">
					{mode === 'zip'
						? 'The zip is checked when you create the skill.'
						: 'Frontmatter and body are checked when you create the skill.'}
				</span>
			{/if}
			<div class="actions">
				<a class="cancel" href={cancelHref}>Cancel</a>
				<button type="submit" class="primary" disabled={saving}>
					{saving ? 'Creating…' : 'Create skill'}
				</button>
			</div>
		</footer>
	</section>
</form>

<style>
	.stack {
		display: grid;
		gap: 1.25rem;
	}
	.hint {
		color: var(--muted);
		font-size: 0.86rem;
		margin-top: 0.6rem;
	}
	.mode-row {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		flex-wrap: wrap;
	}
	.mode-row .hint {
		margin: 0;
	}
	.path-input {
		display: flex;
		align-items: stretch;
		border: 1px solid var(--border-strong);
		border-radius: var(--radius-sm);
		background: var(--surface);
		overflow: hidden;
	}
	.path-input:focus-within {
		border-color: var(--accent);
		box-shadow: 0 0 0 3px var(--focus);
	}
	.path-input input {
		border: 0;
		border-radius: 0;
		box-shadow: none;
		flex: 1;
		min-width: 0;
	}
	.path-input input:focus {
		box-shadow: none;
	}
	.prefix {
		display: inline-flex;
		align-items: center;
		padding: 0 0.7rem;
		background: var(--surface-2);
		border-right: 1px solid var(--border);
		color: var(--muted);
		white-space: nowrap;
	}
	.segmented {
		display: inline-flex;
		background: var(--surface-2);
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		padding: 2px;
	}
	.segmented button {
		border: 0;
		background: transparent;
		padding: 0.3rem 0.75rem;
		font-size: 0.85rem;
		color: var(--muted);
	}
	.segmented button.active {
		background: var(--surface);
		color: var(--text);
		box-shadow: var(--shadow);
	}
	.stack-sm {
		display: grid;
		gap: 0.9rem;
	}
	.summary {
		border: 1px solid var(--border);
		border-radius: var(--radius-sm);
		overflow: hidden;
	}
	.summary-head {
		display: flex;
		align-items: center;
		gap: 0.6rem;
		flex-wrap: wrap;
		padding: 0.6rem 0.85rem;
		background: var(--surface-2);
		border-bottom: 1px solid var(--border);
	}
	.ok {
		color: #22a06b;
		font-size: 0.85rem;
		font-weight: 550;
	}
	.preview {
		list-style: none;
		margin: 0;
		padding: 0.5rem 0.85rem;
		font-size: 0.85rem;
		display: grid;
		gap: 0.2rem;
	}
	.actions {
		display: flex;
		align-items: center;
		gap: 0.75rem;
	}
	.cancel {
		color: var(--muted);
		text-decoration: none;
		padding: 0 0.3rem;
	}
	.cancel:hover {
		color: var(--text);
	}
	.dropzone input[type='file'] {
		cursor: pointer;
	}
	.panel > footer {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 1rem;
		flex-wrap: wrap;
	}
	.panel > footer .hint,
	.panel > footer .error {
		margin: 0;
	}
	textarea.code {
		min-height: 22rem;
	}
</style>
