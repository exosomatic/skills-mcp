<script lang="ts">
	import { ApiError, listSkills, type SkillDto, type SkillPage } from '#lib/api/client';

	let { data } = $props();

	// Pages after the first, appended by "Load more". The first page comes from `data`.
	let more = $state<SkillDto[]>([]);
	let moreCursor = $state<string | null | undefined>(undefined);
	let fetchedMore = $state(false);
	let loading = $state(false);
	let error = $state('');
	let filter = $state('');

	const skills = $derived<SkillDto[]>([...data.page.skills, ...more]);
	const cursor = $derived<string | null | undefined>(
		fetchedMore ? moreCursor : data.page.next_cursor,
	);

	async function loadMore() {
		if (!cursor) return;
		loading = true;
		error = '';
		try {
			const next: SkillPage = await listSkills(cursor);
			more = [...more, ...next.skills];
			moreCursor = next.next_cursor;
			fetchedMore = true;
		} catch (err) {
			error = err instanceof ApiError ? err.message : 'Could not load more skills.';
		} finally {
			loading = false;
		}
	}

	const shown = $derived(
		skills.filter((s) => {
			const q = filter.trim().toLowerCase();
			return !q || s.path.toLowerCase().includes(q) || s.description.toLowerCase().includes(q);
		}),
	);
</script>

<svelte:head>
	<title>Skills · skills-mcp</title>
</svelte:head>

<header class="page-head">
	<div>
		<h1>Skills</h1>
		<p class="lead">
			{skills.length} loaded{cursor ? ', more available' : ''}. Each skill is a folder with a
			<code>SKILL.md</code>.
		</p>
	</div>
	<div class="actions">
		<a class="button-link primary" href="/new">New skill</a>
	</div>
</header>

<div class="toolbar">
	<input
		class="search"
		type="search"
		placeholder="Filter by path or description"
		aria-label="Filter skills"
		bind:value={filter}
	/>
</div>

{#if error}
	<p class="error">{error}</p>
{/if}

{#if shown.length === 0}
	<section class="panel">
		<div class="empty">
			{#if skills.length === 0}
				<p>No skills yet.</p>
				<p class="small"><a href="/new">Create the first skill</a></p>
			{:else}
				<p>No skills match the filter.</p>
			{/if}
		</div>
	</section>
{:else}
	<section class="panel">
		<table class="file-table skills">
			<thead>
				<tr>
					<th>Skill</th>
					<th class="hide-small">Description</th>
					<th class="num">Files</th>
				</tr>
			</thead>
			<tbody>
				{#each shown as skill (skill.path)}
					<tr>
						<td class="path">
							<div class="cell">
								<a class="name" href="/skills/{skill.path}">{skill.name}</a>
								<span class="sub mono">{skill.path}</span>
							</div>
						</td>
						<td class="hide-small desc">
							<p title={skill.description}>{skill.description}</p>
						</td>
						<td class="num count">{skill.files.length}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</section>
{/if}

{#if cursor}
	<div class="more">
		<button onclick={loadMore} disabled={loading}>{loading ? 'Loading…' : 'Load more'}</button>
	</div>
{/if}

<style>
	.button-link {
		display: inline-flex;
		align-items: center;
		text-decoration: none;
		font-weight: 550;
		font-size: 0.95rem;
		padding: 0.5rem 0.95rem;
		border-radius: var(--radius-sm);
		border: 1px solid var(--border-strong);
		color: var(--text);
		background: var(--surface);
	}
	.button-link.primary {
		background: var(--accent);
		border-color: var(--accent);
		color: var(--accent-ink);
	}
	.toolbar {
		margin-bottom: 1rem;
	}
	.search {
		max-width: 26rem;
	}
	.skills td {
		vertical-align: top;
		padding-top: 0.8rem;
		padding-bottom: 0.8rem;
	}
	.cell {
		display: flex;
		flex-direction: column;
		gap: 0.2rem;
	}
	.skills .name {
		font-family: var(--sans);
		font-size: 0.95rem;
		font-weight: 600;
		color: var(--text);
		text-decoration: none;
	}
	.skills .name:hover {
		color: var(--accent);
		text-decoration: underline;
	}
	.skills .sub {
		color: var(--faint);
		font-size: 0.8rem;
	}
	.skills .desc {
		width: 55%;
	}
	.skills .desc p {
		color: var(--muted);
		font-size: 0.9rem;
		display: -webkit-box;
		-webkit-line-clamp: 2;
		line-clamp: 2;
		-webkit-box-orient: vertical;
		overflow: hidden;
	}
	.skills .count {
		width: 5rem;
	}
	.more {
		display: flex;
		justify-content: center;
		margin-top: 1.25rem;
	}
</style>
