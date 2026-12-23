import fs from 'node:fs';
import path from 'node:path';

/** Present coverage captured by the same invocation that ranked the files. */
export function describeIndexCoverage(coverage, matches = true, now = Date.now()) {
  const timestamp = Date.parse(coverage.indexed_at);
  return {
    ...coverage,
    state: matches ? 'available' : 'repository_mismatch',
    age_seconds: Number.isFinite(timestamp) ? Math.max(0, Math.floor((now - timestamp) / 1000)) : null,
    source_freshness: 'not_checked', excluded_files: null,
    limitations: ['Indexed languages describe observed files, not all supported languages.',
      'Excluded files and call-edge completeness are not measured by this snapshot.',
      ...(!matches ? ['This index belongs to a different repository; do not rely on its results.'] : [])],
  };
}

/** Snapshot only recorded coverage; index age never proves source freshness. */
export function indexDiagnostics(repoRoot, indexPath, now = Date.now()) {
  const artifact = indexPath || path.join(repoRoot, '.leio-code/index.json');
  try {
    const index = JSON.parse(fs.readFileSync(artifact, 'utf8'));
    if (!Array.isArray(index.files) || typeof index.root !== 'string') throw new Error('Invalid index shape');
    const canonical = value => { try { return fs.realpathSync(value); } catch { return path.resolve(value); } };
    const matches = canonical(index.root) === canonical(repoRoot);
    const languages = {};
    for (const file of index.files) languages[file.language || 'unknown'] = (languages[file.language || 'unknown'] || 0) + 1;
    return describeIndexCoverage({
      path: artifact,
      repository: index.root, schema_version: index.version,
      indexed_at: index.indexed_at ?? null,
      indexed_files: index.files.length, indexed_languages: languages,
    }, matches, now);
  } catch (error) {
    return { state: error.code === 'ENOENT' ? 'missing' : 'unreadable', path: artifact,
      source_freshness: 'unknown', excluded_files: null,
      limitations: ['Index coverage is unavailable. Run leio_code_index for the selected repository.'] };
  }
}

export function retrievalAssessment(envelope) {
  const files = envelope?.entities?.[0]?.files_to_read ?? [];
  return { state: files.length ? 'ranked_candidates' : 'no_matches',
    selected_files: files.length, calibrated_confidence: false,
    limitations: ['Ranking scores are retrieval hints, not verified relevance or architecture evidence.'],
    next_action: files.length ? 'Read the top candidate, then inspect its exact graph definitions.'
      : 'Inspect index coverage and retry with an exact path or identifier; do not infer architecture from this result.' };
}
