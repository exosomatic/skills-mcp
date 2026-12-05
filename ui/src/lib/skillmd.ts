import { stringify } from 'yaml';

/**
 * Splits a SKILL.md into its raw frontmatter (the YAML between the `---` lines) and the Markdown body
 * after it. The body is returned exactly as written, so joining the two gives back the same file.
 */
export function splitSkillMd(text: string): { frontmatter: string; body: string } {
	const match = /^---\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)/.exec(text);
	if (!match) return { frontmatter: '', body: text };
	return { frontmatter: match[1] ?? '', body: text.slice(match[0].length) };
}

/**
 * Builds a SKILL.md from frontmatter and body. Frontmatter can be raw YAML, which is kept as written,
 * or an object, which is serialised to YAML.
 */
export function joinSkillMd(frontmatter: string | Record<string, unknown>, body: string): string {
	const yaml =
		typeof frontmatter === 'string'
			? frontmatter
			: stringify(frontmatter, { lineWidth: 0 }).trimEnd();
	return `---\n${yaml}\n---\n${body}`;
}
