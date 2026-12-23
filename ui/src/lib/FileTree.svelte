<script lang="ts">
	import { formatBytes } from '#lib/format';

	type Node = {
		name: string;
		path: string;
		dir: boolean;
		size: number;
		count: number;
		isSkill: boolean;
		children: Node[];
	};

	let {
		files,
		linkFor,
	}: { files: { path: string; size: number }[]; linkFor: (path: string) => string } = $props();

	/** Builds the folder tree from flat file paths, with folder totals and nested-skill markers. */
	function buildTree(entries: { path: string; size: number }[]): Node[] {
		const root: Node = {
			name: '',
			path: '',
			dir: true,
			size: 0,
			count: 0,
			isSkill: false,
			children: [],
		};
		const folders = new Map<string, Node>([['', root]]);
		for (const entry of entries) {
			const parts = entry.path.split('/');
			const name = parts[parts.length - 1] ?? entry.path;
			let parent = root;
			let acc = '';
			for (const part of parts.slice(0, -1)) {
				acc = acc ? `${acc}/${part}` : part;
				let folder = folders.get(acc);
				if (!folder) {
					folder = {
						name: part,
						path: acc,
						dir: true,
						size: 0,
						count: 0,
						isSkill: false,
						children: [],
					};
					folders.set(acc, folder);
					parent.children.push(folder);
				}
				parent = folder;
			}
			parent.children.push({
				name,
				path: entry.path,
				dir: false,
				size: entry.size,
				count: 1,
				isSkill: false,
				children: [],
			});
		}
		const settle = (node: Node) => {
			if (!node.dir) return;
			for (const child of node.children) {
				settle(child);
				node.size += child.size;
				node.count += child.count;
			}
			// A folder with its own SKILL.md is a nested skill, not part of this one's files.
			node.isSkill = node.path !== '' && node.children.some((c) => !c.dir && c.name === 'SKILL.md');
			node.children.sort((a, b) =>
				a.dir === b.dir ? a.name.localeCompare(b.name) : a.dir ? -1 : 1,
			);
		};
		settle(root);
		return root.children;
	}

	const roots = $derived(buildTree(files));

	function allFolders(nodes: Node[]): string[] {
		return nodes.flatMap((n) => (n.dir ? [n.path, ...allFolders(n.children)] : []));
	}

	// Folders start collapsed. Only the folders the user opens are tracked here.
	let open = $state<Set<string>>(new Set());

	function toggle(path: string) {
		const next = new Set(open);
		if (next.has(path)) next.delete(path);
		else next.add(path);
		open = next;
	}

	const everyFolder = $derived(allFolders(roots));
	const allOpen = $derived(everyFolder.length > 0 && everyFolder.every((p) => open.has(p)));
</script>

<div class="tree-tools">
	<span class="muted small">{files.length} {files.length === 1 ? 'file' : 'files'}</span>
	{#if everyFolder.length > 0}
		<button class="link" onclick={() => (open = allOpen ? new Set() : new Set(everyFolder))}>
			{allOpen ? 'Collapse all' : 'Expand all'}
		</button>
	{/if}
</div>

{#snippet branch(node: Node, depth: number)}
	<li>
		{#if node.dir}
			<button
				class="row folder"
				style="--depth: {depth}"
				aria-expanded={open.has(node.path)}
				onclick={() => toggle(node.path)}
			>
				<svg
					class={['chevron', { expanded: open.has(node.path) }]}
					viewBox="0 0 16 16"
					aria-hidden="true"
				>
					<path
						d="M6 4l4 4-4 4"
						fill="none"
						stroke="currentColor"
						stroke-width="1.6"
						stroke-linecap="round"
						stroke-linejoin="round"
					/>
				</svg>
				<span class="icon folder-icon" aria-hidden="true"></span>
				<span class="name">{node.name}</span>
				{#if node.isSkill}<span class="tag">skill</span>{/if}
				<span class="meta">{node.count} · {formatBytes(node.size)}</span>
			</button>
			{#if open.has(node.path)}
				<ul>
					{#each node.children as child (child.path)}
						{@render branch(child, depth + 1)}
					{/each}
				</ul>
			{/if}
		{:else}
			<a class="row file" style="--depth: {depth}" href={linkFor(node.path)}>
				<span class="chevron-spacer" aria-hidden="true"></span>
				<span class="icon file-icon" aria-hidden="true"></span>
				<span class="name mono">{node.name}</span>
				<span class="meta">{formatBytes(node.size)}</span>
			</a>
		{/if}
	</li>
{/snippet}

<ul class="tree">
	{#each roots as node (node.path)}
		{@render branch(node, 0)}
	{/each}
</ul>

<style>
	.tree-tools {
		display: flex;
		align-items: center;
		justify-content: space-between;
		padding: 0.5rem 0.9rem;
		border-bottom: 1px solid var(--border);
		background: var(--surface-2);
	}
	.link {
		border: 0;
		background: none;
		padding: 0.2rem 0.4rem;
		color: var(--accent);
		font-size: 0.85rem;
		font-weight: 550;
	}
	.link:hover:not(:disabled) {
		background: var(--accent-soft);
	}
	ul {
		list-style: none;
		margin: 0;
		padding: 0;
	}
	.tree {
		padding: 0.35rem 0;
	}
	.row {
		display: flex;
		align-items: center;
		gap: 0.55rem;
		width: 100%;
		padding: 0.42rem 1rem 0.42rem calc(0.9rem + var(--depth) * 1.15rem);
		border: 0;
		border-radius: 0;
		background: none;
		text-align: left;
		color: var(--text);
		text-decoration: none;
		font-size: 0.92rem;
		box-shadow: none;
	}
	.row:hover {
		background: var(--surface-2);
	}
	.row:focus-visible {
		outline: none;
		box-shadow: inset 0 0 0 2px var(--focus);
	}
	.folder {
		cursor: pointer;
		font-weight: 550;
	}
	.chevron {
		width: 14px;
		height: 14px;
		flex: none;
		color: var(--faint);
		transition: transform 0.15s ease;
	}
	.chevron.expanded {
		transform: rotate(90deg);
	}
	.chevron-spacer {
		width: 14px;
		flex: none;
	}
	.icon {
		width: 15px;
		height: 13px;
		flex: none;
		border-radius: 3px;
	}
	.folder-icon {
		background: color-mix(in srgb, var(--accent) 55%, transparent);
		border-radius: 3px 3px 3px 1px;
	}
	.file-icon {
		width: 11px;
		height: 14px;
		margin: 0 2px;
		border: 1.5px solid var(--faint);
		border-radius: 2px;
	}
	.name {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.file .name {
		font-size: 0.88rem;
	}
	.meta {
		margin-left: auto;
		padding-left: 0.75rem;
		color: var(--faint);
		font-size: 0.8rem;
		white-space: nowrap;
		font-variant-numeric: tabular-nums;
	}
	.tag {
		font-size: 0.7rem;
		font-weight: 600;
		text-transform: uppercase;
		letter-spacing: 0.04em;
		color: var(--accent);
		background: var(--accent-soft);
		border-radius: 999px;
		padding: 0.05rem 0.45rem;
	}
	.file:hover .name {
		color: var(--accent);
	}
</style>
