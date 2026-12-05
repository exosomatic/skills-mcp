import type { PageLoad } from './$types';
import { getSkill } from '#lib/api/client';
import { apiLoad } from '#lib/load';

export const load: PageLoad = async ({ params }) => {
	return { skill: await apiLoad(() => getSkill(params.path)) };
};
