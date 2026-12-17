<script lang="ts">
	import { goto, invalidateAll } from '$app/navigation';
	import { ApiError, deleteSkill, downloadArchive, getFile, writeFile } from '#lib/api/client';
	import FileTree from '#lib/FileTree.svelte';
	import Frontmatter from '#lib/Frontmatter.svelte';
	import FrontmatterEditor from '#lib/FrontmatterEditor.svelte';
	import { joinSkillMd, splitSkillMd } from '#lib/skillmd';
	import { formatBytes } from '#lib/format';

	let { data } = $props();
	const skill = $derived(data.skill);

	let editingFrontmatter = $state(false);
	let newFile = $state('');
	let folder = $state('');
	let busy = $state(false);
	let dragging = $state(false);
	let error = $state('');
	let fileInput = $state<HTMLInputElement>();

	// The API limit for one file. The server enforces it too; this gives a clearer message first.
	const MAX_UPLOAD_BYTES = 16 * 1024 * 1024;

	function cleanPath(value: string) {
		return value.trim().replace(/^\/+|\/+$/g, '');
	}

	/**
	 * Uploads each file as raw bytes, so binary files work too. A file that already exists is
	 * replaced, using its current digest for the write.
	 */
	async function upload(picked: File[]) {
		if (picked.length === 0) return;
		busy = true;
		error = '';
		const failures: string[] = [];
		for (const entry of picked) {
			const rel = [cleanPath(folder), entry.name].filter(Boolean).join('/');
			if (entry.size > MAX_UPLOAD_BYTES) {
				failures.push(`${rel}: larger than 16 MiB`);
				continue;
			}
			const existing = skill.files.find((f) => f.path === rel);
			try {
				await writeFile(skill.path, rel, entry, existing?.digest);
			} catch (err) {
				failures.push(`${rel}: ${err instanceof ApiError ? err.message : 'upload failed'}`);
			}
		}
		busy = false;
		if (failures.length > 0) error = failures.join(' · ');
		await invalidateAll();
	}

	/**
	 * Saves the frontmatter into SKILL.md. The body is read fresh and kept as it is, and the write
	 * is checked against the digest of the version just read.
	 */
	async function saveFrontmatter(fields: Record<string, unknown>) {
		const current = await getFile(skill.path, 'SKILL.md');
		if (current.encoding !== 'utf8') {
			throw new ApiError(422, 'invalid', 'SKILL.md is not text, so it cannot be edited.');
		}
		const { body } = splitSkillMd(current.content);
		await writeFile(skill.path, 'SKILL.md', joinSkillMd(fields, body), current.digest);
		editingFrontmatter = false;
		await invalidateAll();
	}

	function onPick() {
		const picked = Array.from(fileInput?.files ?? []);
		if (fileInput) fileInput.value = '';
		void upload(picked);
	}

	function onDrop(event: DragEvent) {
		event.preventDefault();
		dragging = false;
		void upload(Array.from(event.dataTransfer?.files ?? []));
	}

	function fileLink(file: string) {
		return `/file?skill=${encodeURIComponent(skill.path)}&file=${encodeURIComponent(file)}`;
	}

	async function addFile(event: SubmitEvent) {
		event.preventDefault();
		const file = cleanPath(newFile);
		busy = true;
		error = '';
		try {
			// No digest: this creates the file. Existing files are edited on their own page.
			await writeFile(skill.path, file, '');
			await goto(fileLink(file));
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not add the file.';
		} finally {
			busy = false;
		}
	}

	/** Saves the skill as a zip. */
	async function download() {
		busy = true;
		error = '';
		try {
			const blob = await downloadArchive(skill.path);
			const url = URL.createObjectURL(blob);
			const link = document.createElement('a');
			link.href = url;
			link.download = `${skill.name}.zip`;
			link.click();
			URL.revokeObjectURL(url);
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not download the skill.';
		} finally {
			busy = false;
		}
	}

	async function remove() {
		const warning = ' Any nested skills below it are removed too.';
		if (!confirm(`Delete the skill "${skill.path}" and all its files?${warning}`)) return;
		busy = true;
		error = '';
		try {
			await deleteSkill(skill.path);
			await goto('/');
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not delete the skill.';
			busy = false;
		}
	}

	const crumbs = $derived(skill.path.split('/'));
</script>

<svelte:head>
	<title>{skill.name} · skills-mcp</title>
</svelte:head>

<nav class="crumbs" aria-label="Breadcrumb">
	<a href="/">Skills</a>
	{#each crumbs.slice(0, -1) as part, i (i)}
		<span class="sep">/</span>
		<span>{part}</span>
	{/each}
	<span class="sep">/</span>
	<span class="current">{skill.name}</span>
</nav>

<header class="page-head">
	<div>
		<h1>{skill.name}</h1>
		<p class="lead mono small">{skill.path}</p>
		{#if skill.managed}<span class="badge">Managed by source</span>{/if}
	</div>
	<div class="actions">
		<button
			onclick={() => goto(`/new?parent=${encodeURIComponent(skill.path)}`)}
			disabled={busy || skill.managed}>New nested skill</button
		>
		<button onclick={download} disabled={busy}>Download .zip</button>
		<button class="danger" onclick={remove} disabled={busy || skill.managed}>Delete skill</button>
	</div>
</header>

{#if error}
	<p class="error banner-error">{error}</p>
{/if}

<div class="stack">
	{#if editingFrontmatter}
		<FrontmatterEditor
			fields={skill.frontmatter}
			skillName={skill.name}
			onSave={saveFrontmatter}
			onCancel={() => (editingFrontmatter = false)}
		/>
	{:else}
		<Frontmatter
			fields={skill.frontmatter}
			onEdit={skill.managed ? undefined : () => (editingFrontmatter = true)}
		/>
	{/if}

	<div class="split">
		<section class="panel">
			<header>
				<h2>Files</h2>
				<span class="badge">{skill.files.length} {skill.files.length === 1 ? 'file' : 'files'}</span
				>
			</header>
			{#if skill.files.length === 0}
				<p class="empty">This skill has no files yet.</p>
			{:else}
				<FileTree files={skill.files} linkFor={fileLink} />
			{/if}
			{#if !skill.managed}
				<footer>
					<form class="row" onsubmit={addFile}>
						<input
							class="grow"
							bind:value={newFile}
							placeholder="New empty file, e.g. references/checklist.md"
							required
						/>
						<button type="submit" disabled={busy}>Create file</button>
					</form>
				</footer>
			{/if}
		</section>

		{#if !skill.managed}
			<section class="panel">
				<header>
					<h2>Upload</h2>
				</header>
				<div class="body stack-sm">
					<input
						bind:value={folder}
						placeholder="Folder (optional), e.g. scripts"
						disabled={busy}
					/>
					<label
						class="dropzone"
						class:over={dragging}
						ondragover={(e) => {
							e.preventDefault();
							dragging = true;
						}}
						ondragleave={() => (dragging = false)}
						ondrop={onDrop}
					>
						<input type="file" multiple bind:this={fileInput} onchange={onPick} disabled={busy} />
						<strong>{busy ? 'Uploading…' : 'Choose files or drop them here'}</strong>
						<span class="small">Any type, up to 16 MiB each. Same path replaces the file.</span>
					</label>
				</div>
			</section>
		{/if}
	</div>
	{#if skill.managed}<p class="muted small">
			This skill is managed by a declarative source. Update its source to change these files.
		</p>{/if}
</div>

<style>
	.crumbs .current {
		color: var(--text);
	}
	.banner-error {
		background: var(--danger-soft);
		border: 1px solid color-mix(in srgb, var(--danger) 30%, transparent);
		border-radius: var(--radius-sm);
		padding: 0.6rem 0.85rem;
		margin-bottom: 1rem;
	}
	.panel > footer {
		padding: 0.85rem 1.1rem;
		border-top: 1px solid var(--border);
		background: var(--surface-2);
	}
	.stack-sm {
		display: grid;
		gap: 0.75rem;
	}
	.split {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(18rem, 22rem);
		gap: 1.25rem;
		align-items: start;
	}
	@media (max-width: 960px) {
		.split {
			grid-template-columns: minmax(0, 1fr);
		}
	}
	.dropzone {
		cursor: pointer;
	}
</style>
