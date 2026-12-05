import { listSkills } from '#lib/api/client';
import { apiLoad } from '#lib/load';

export async function load() {
	return { page: await apiLoad(() => listSkills()) };
}
