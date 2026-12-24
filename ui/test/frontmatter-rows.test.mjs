import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parse } from 'yaml';
import { collectRows, rowsFrom } from '../src/lib/frontmatter-rows.ts';
import { joinSkillMd, splitSkillMd } from '../src/lib/skillmd.ts';

test('metadata mapping and tool list round-trip through SKILL.md YAML', () => {
	const original = {
		name: 'demo',
		description: 'A useful skill.',
		license: 'MIT',
		compatibility: 'Requires a POSIX shell',
		'allowed-tools': 'read_file search',
		metadata: { author: 'Ada', version: '1' },
	};
	const rows = rowsFrom(original);
	const collected = collectRows(rows, 'demo');
	assert.ok('fields' in collected);
	if (!('fields' in collected)) return;

	const document = joinSkillMd(collected.fields, '# Instructions');
	assert.deepEqual(parse(splitSkillMd(document).frontmatter), original);
});

test('metadata entries preserve empty maps and reject duplicate or empty keys', () => {
	const rows = rowsFrom({ name: 'demo', description: 'Valid description.', metadata: {} });
	assert.deepEqual(collectRows(rows, 'demo'), {
		fields: { name: 'demo', description: 'Valid description.', metadata: {} },
	});

	const metadata = rows.find((row) => row.key === 'metadata');
	assert.ok(metadata?.metadataEntries);
	if (!metadata?.metadataEntries) return;
	metadata.metadataEntries = [
		{ key: 'author', value: 'Ada' },
		{ key: 'author', value: 'Lin' },
	];
	assert.deepEqual(collectRows(rows, 'demo'), {
		error: 'Metadata key "author" is listed more than once.',
	});
	metadata.metadataEntries = [{ key: ' ', value: 'Ada' }];
	assert.deepEqual(collectRows(rows, 'demo'), { error: 'Metadata keys cannot be empty.' });
});

test('required and length-limited fields are validated', () => {
	assert.deepEqual(collectRows(rowsFrom({ name: 'demo', description: '  ' }), 'demo'), {
		error: 'description is required.',
	});
	assert.deepEqual(collectRows(rowsFrom({ name: 'demo', description: 'd'.repeat(1025) }), 'demo'), {
		error: 'description must be 1024 characters or fewer.',
	});
	assert.deepEqual(
		collectRows(
			rowsFrom({ name: 'demo', description: 'Valid.', compatibility: 'c'.repeat(501) }),
			'demo',
		),
		{ error: 'compatibility must be 500 characters or fewer.' },
	);
});

test('invalid metadata value types are not silently converted', () => {
	const rows = rowsFrom({ name: 'demo', description: 'Valid.', metadata: { version: 2 } });
	assert.deepEqual(collectRows(rows, 'demo'), {
		error: 'metadata must be a mapping of string keys to string values.',
	});
});

test('known string fields reject values with the wrong type', () => {
	const rows = rowsFrom({
		name: 'demo',
		description: 'Valid.',
		'allowed-tools': ['read_file'],
	});
	assert.deepEqual(collectRows(rows, 'demo'), { error: '"allowed-tools" must be a string.' });
});

test('custom prototype-like keys are preserved safely', () => {
	const rows = rowsFrom({ name: 'demo', description: 'Valid.' });
	rows.push({ id: 999, key: '__proto__', value: 'custom', json: false, locked: false });
	const result = collectRows(rows, 'demo');
	assert.ok('fields' in result);
	if ('fields' in result) assert.equal(result.fields['__proto__'], 'custom');
});

test('name length is validated', () => {
	assert.deepEqual(
		collectRows(rowsFrom({ name: 'n'.repeat(65), description: 'Valid.' }), 'n'.repeat(65)),
		{ error: 'name must be 64 characters or fewer.' },
	);
});
