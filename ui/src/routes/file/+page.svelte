<script lang="ts">
	import FileEditor from '#lib/FileEditor.svelte';

	let { data } = $props();
</script>

<svelte:head>
	<title>{data.file} · skills-mcp</title>
</svelte:head>

<!-- Keyed on the loaded version, so edits reset whenever a different file or version loads. -->
{#key `${data.skill}/${data.file}/${data.data.digest}`}
	<FileEditor
		skill={data.skill}
		file={data.file}
		loaded={data.data}
		frontmatter={data.frontmatter}
		managed={data.managed}
	/>
{/key}
