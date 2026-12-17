import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';
import { getFile, getSkill } from '#lib/api/client';
import { apiLoad } from '#lib/load';

export const load: PageLoad = async ({ url }) => {
	const skill = url.searchParams.get('skill');
	const file = url.searchParams.get('file');
	if (!skill || !file) {
		error(400, 'Open a file from its skill page.');
	}
	// The skill's frontmatter is shown beside every file, so it loads with the file.
	const [data, summary] = await apiLoad(() => Promise.all([getFile(skill, file), getSkill(skill)]));
	return { skill, file, data, frontmatter: summary.frontmatter, managed: summary.managed };
};
