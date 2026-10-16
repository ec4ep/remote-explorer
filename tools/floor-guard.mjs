#!/usr/bin/env node
// floor-guard.mjs: diff-scoped enforcement of the CONSTRAINTS.md floor.
//
// Adapted from the constraint-driven-development reference (references/floor-guard.md).
// The contract is unchanged: it reads the diff between a base and the working tree
// (tracked changes plus untracked files) and reports only moves that LOWER the bar.
// Exit codes: 0 clean, 1 at least one floor violation, 2 the guard could not run.
// It reports rule and location. A line carrying `gitleaks:allow` is never echoed, and token-like
// strings are masked in what it prints.
//
// Project-specific additions (CONSTRAINTS.md §5):
// - Rust, Kotlin and Gradle patterns; Vietnamese direction words for thresholds in CONSTRAINTS.md;
// - code patterns are matched in code files only, because the docs quote them;
// - `.constraintsignore` exempts throwaway code and reviewed, line-level allowances. It is read
//   from the base, so a new entry takes effect only once it is committed;
// - policy files (deny.toml, clippy.toml, Cargo.toml lint tables) are compared with their state
//   at the base: a new file sets a bar, a changed one must not lower it;
// - assertions and test markers are counted per file, so an edited assertion is not a removal.
//
// Usage: node tools/floor-guard.mjs [--base <ref>]
//   default base: merge-base of `main` and HEAD; on main itself that is HEAD (uncommitted work only).
import { execFileSync } from 'node:child_process';
import { existsSync, readFileSync } from 'node:fs';
// A crash is "could not run" (exit 2), never "violations found" (Node's default exit 1).
process.on('uncaughtException', (e) => { console.error('floor-guard: internal error: ' + (e?.message ?? e)); process.exit(2); });

const argBase = (() => {
  const i = process.argv.indexOf('--base');
  return i > -1 ? process.argv[i + 1] : null;
})();

// `git diff --no-index` exits 1 whenever the two sides differ, which is the normal case for a
// new file, so that output is kept. Any other failure is null, and null never reads as clean.
const git = (args, { diffExit = false } = {}) => {
  try {
    return execFileSync('git', ['-c', 'core.quotePath=false', ...args],
      { encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'], maxBuffer: 256 * 1024 * 1024 });
  } catch (e) {
    return diffExit && e.status === 1 && typeof e.stdout === 'string' ? e.stdout : null;
  }
};
const bail = (msg) => { console.error('floor-guard: ' + msg); process.exit(2); };

if (git(['rev-parse', '--is-inside-work-tree'])?.trim() !== 'true') bail('not inside a git work tree');
if (!git(['rev-parse', 'HEAD'])?.trim()) bail('no HEAD commit');
const base = git(['merge-base', argBase ?? 'main', 'HEAD'])?.trim();
if (!base) bail('no merge base against ' + (argBase ?? 'main') + (argBase ? '' : ' (pass --base <ref>)'));
const atBase = (f) => git(['show', `${base}:${f}`]); // null when the file did not exist at the base

// `.constraintsignore`: one entry per line (`#` comments). `**` crosses directories, `*` does not.
//   <glob>              exempt the whole path (throwaway code, the guard's own pattern list)
//   <glob> :: <regex>   exempt only added lines matching <regex> in matching files
const globToRe = (g) => new RegExp('^' + g.trim()
  .replace(/[.+^${}()|[\]\\]/g, '\\$&')
  .replace(/\*\*/g, '\u0000').replace(/\*/g, '[^/]*').replace(/\?/g, '[^/]').replace(/\u0000/g, '.*') + '$');
const ignoreText = atBase('.constraintsignore') ?? (existsSync('.constraintsignore') ? readFileSync('.constraintsignore', 'utf8') : '');
const entries = ignoreText.split('\n').map((l) => l.trim()).filter((l) => l && !l.startsWith('#')).map((l) => {
  const [glob, rx] = l.split(/\s+::\s+/);
  try { return { path: globToRe(glob), line: rx ? new RegExp(rx) : null }; }
  catch { return bail('bad .constraintsignore entry: ' + l); }
});
const ignored = (f) => entries.some((e) => !e.line && e.path.test(f));
const exemptLine = (f, text) => entries.some((e) => e.line && e.path.test(f) && e.line.test(text));

const tracked = git(['diff', '--unified=0', '--no-color', '--no-ext-diff', base, '--']);
if (tracked === null) bail('could not diff against ' + base);
const untrackedList = git(['ls-files', '-z', '--others', '--exclude-standard']);
if (untrackedList === null) bail('could not list untracked files');
const untracked = untrackedList.split('\0').filter(Boolean).filter((f) => !ignored(f)).map((f) => {
  const d = git(['diff', '--no-index', '--unified=0', '--no-color', '--no-ext-diff', '/dev/null', f], { diffExit: true });
  if (d === null) bail('could not diff untracked file ' + f);
  return d;
}).join('\n');

// Walk the diff. `---`/`+++` are headers only before a file's first hunk, so a removed line that
// itself starts with "-- " is not mistaken for one. Hunk headers give line numbers for the report.
const added = [], removed = [], deleted = [], created = [], touched = new Set();
// A renamed file keeps its removed lines' numbers from the old path: base text is read from there.
const renamedFrom = new Map();
const pathOf = (s) => s.replace(/\t.*$/, '').replace(/^"(.*)"$/, '$1').replace(/^[ab]\//, '');
let file = '', oldFile = '', inHeader = false, oldLine = 0, newLine = 0;
for (const line of (tracked + '\n' + untracked).split('\n')) {
  if (line.startsWith('diff ')) { inHeader = true; file = pathOf(line.replace(/^.* b\//, 'b/')); touched.add(file); continue; }
  if (inHeader) {
    if (line.startsWith('--- ')) oldFile = pathOf(line.slice(4));
    else if (line.startsWith('+++ ')) {
      const newFile = pathOf(line.slice(4));
      file = newFile === '/dev/null' ? oldFile : newFile;
      if (oldFile !== '/dev/null' && newFile !== '/dev/null' && oldFile !== newFile) renamedFrom.set(newFile, oldFile);
      touched.add(file);
    }
    else if (line.startsWith('new file mode')) created.push(file);
    else if (line.startsWith('deleted file mode')) deleted.push(file);
    else if (line.startsWith('@@')) inHeader = false;
    if (inHeader) continue;
  }
  const h = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(line);
  if (h) { oldLine = Number(h[1]); newLine = Number(h[2]); continue; }
  if (line.startsWith('+')) { if (!ignored(file)) added.push({ file, line: newLine, text: line.slice(1) }); newLine++; }
  else if (line.startsWith('-')) { if (!ignored(file)) removed.push({ file, line: oldLine, text: line.slice(1), base: true }); oldLine++; }
}

const findings = [];
// What is printed is masked, not what is matched: a line with `gitleaks:allow` is not shown at all,
// and any long run that may be a token or a key is replaced: letters mixed with digits, or letters
// alone once the run is 32 characters or more (a random token may hold no digit at all).
const shown = (text) => /gitleaks:allow/.test(text) ? '(line not shown: it carries gitleaks:allow)'
  : text.trim().slice(0, 120).replace(/[A-Za-z0-9+/=_-]{20,}/g,
    (m) => /[A-Za-z]/.test(m) && (/\d/.test(m) || m.length >= 32) ? '<masked>' : m);
const flag = (rule, f, at, text) => {
  const where = at ? `${f}:${at.base ? 'base ' : ''}${at.line}` : f;
  if (findings.some((x) => x.rule === rule && x.where === where)) return;
  findings.push({ rule, where, text: shown(text) });
};

const isCode = (f) => /\.(rs|kt|kts|java|mjs|js|ts|py|sh)$/.test(f);
const isRust = (f) => /\.rs$/.test(f);
const isKotlin = (f) => /\.(kt|kts|java)$/.test(f);
const isTest = (f) => /(^|\/)tests\/|_test\.rs$|(^|\/)src\/(test|androidTest)\/|(^|\/)benches\//.test(f);
const isRegressions = (f) => /(^|\/)proptest-regressions\//.test(f);
const isConstraints = (f) => /(^|\/)CONSTRAINTS\.md$/.test(f);
const isLintConfig = (f) => /(^|\/)(Cargo\.toml|\.?clippy\.toml|deny\.toml|lint\.xml|build\.gradle(\.kts)?|mutants\.toml|\.cargo\/config(\.toml)?)$/.test(f);
const isGitleaksConfig = (f) => /(^|\/)\.gitleaks(ignore|\.toml)$/.test(f);
const unsafeAllowed = (f) => /^crates\/(platform-adapters|core-ffi)\//.test(f);
const POLICY = /^(CONSTRAINTS\.md|\.constraintsignore|deny\.toml|Cargo\.toml|rust-toolchain\.toml|crates\/clippy\.toml|tools\/floor-guard\.mjs|tools\/check\.sh|android\/lint\.xml)$/;
const GUARD = 'tools/floor-guard.mjs';

// 1. Silenced checker. `cfg(not(coverage))` hides code from cargo-llvm-cov the way `coverage(off)` does.
const SUPPRESS_RS = /#!?\[\s*(allow|expect)\s*\(|#!?\[\s*cfg_attr\s*\([^\]]*\b(allow|expect)\s*\(|coverage\s*\(\s*off\s*\)|cfg\s*\(\s*not\s*\(\s*coverage(_nightly)?\s*\)|\bmutants::skip\b|LCOV_EXCL/;
const SUPPRESS_KT = /@(file:)?Suppress(Lint)?\s*\(|\/\/\s*noinspection|@SuppressWarnings\s*\(/;
const SUPPRESS_ANY = /gitleaks:allow|nosemgrep|NOLINT/;
// 4. Unfinished work.
const STUB_RS = /\btodo!\s*\(|\bunimplemented!\s*\(|panic!\s*\(\s*"[^"]*not (yet )?implemented|Err\(\s*_\s*\)\s*=>\s*(\{\s*\}|\(\s*\))/;
const STUB_KT = /\bTODO\s*\(|NotImplementedError|catch\s*\([^)]*\)\s*\{\s*\}/;
const STUB_ANY = /\bTODO\b|\bFIXME\b|\bXXX\b/;
// 2. A test made easier: skips, tests compiled out, hard-coded proptest case counts (SPEC.md §3).
const SKIP_RS = /#\[\s*ignore\b|cfg_attr\s*\([^\]]*\bignore\b|#\[\s*cfg\s*\(\s*(false|any\s*\(\s*\))\s*\)|ProptestConfig::with_cases\s*\(|\bcases\s*:\s*\d+/;
const SKIP_KT = /@Ignore\b|@Disabled\b|\bassume(True|False|That)?\s*\(|\bAssume\./;
const UNSAFE_RS = /\bunsafe\s*(\{|\(|fn\b|impl\b|trait\b|extern\b)/;

for (const { file: f, line, text } of added) {
  if (exemptLine(f, text)) continue;
  const at = { line };
  if (isCode(f)) {
    if ((isRust(f) && SUPPRESS_RS.test(text)) || (isKotlin(f) && SUPPRESS_KT.test(text)) || SUPPRESS_ANY.test(text)) flag('silenced-checker', f, at, text);
    if ((isRust(f) && STUB_RS.test(text)) || (isKotlin(f) && STUB_KT.test(text)) || STUB_ANY.test(text)) flag('unfinished-work', f, at, text);
    if ((isRust(f) && SKIP_RS.test(text)) || (isKotlin(f) && SKIP_KT.test(text))) flag('test-made-easier', f, at, text);
    if (isRust(f) && UNSAFE_RS.test(text) && !unsafeAllowed(f)) flag('unsafe-outside-allowed-crates', f, at, text);
  } else if (SUPPRESS_ANY.test(text) && !/\.md$/.test(f)) flag('silenced-checker', f, at, text);
  if (isGitleaksConfig(f) && text.trim() && !/^\s*#/.test(text)
    && (/\.gitleaksignore$/.test(f) || /allowlist|stopwords|paths\s*=|regexes\s*=|commits\s*=|useDefault\s*=\s*false/.test(text))) flag('silenced-checker', f, at, text);
  if (isConstraints(f) && /^\| *(W|E)\d+ *\|/.test(text)) flag('new-exception', f, at, text);
  if (f === '.constraintsignore' && !created.includes(f) && text.trim() && !text.trim().startsWith('#')) flag('new-exception', f, at, text);
}

// 2b. A test file or regression seed deleted; fewer tests or assertions than at the base.
const TEST_MARK = (f) => isRust(f) ? /#\[\s*(\w+::)?test\b|\bproptest!\s*\{/ : isKotlin(f) ? /@Test\b/ : null;
const ASSERTS = (f) => isTest(f) ? /\b(assert\w*!|prop_assert\w*!|debug_assert\w*!|assert(That|Equals|True|False|NotNull|Null|Throws)\s*\(|verify\s*\()/
  : isRust(f) ? /\b(assert_eq!|assert_ne!|prop_assert\w*!)/ : null; // inline #[cfg(test)] modules in src/
for (const f of deleted) {
  if (POLICY.test(f) && f !== '.constraintsignore') flag('policy-file-deleted', f, null, 'file deleted');
  if (ignored(f)) continue;
  if ((isTest(f) && isCode(f)) || isRegressions(f)) flag('test-deleted', f, null, 'file deleted');
}
const count = (ls, f, re) => ls.filter((l) => l.file === f && re.test(l.text)).length;
for (const f of new Set(removed.map((l) => l.file))) {
  if (deleted.includes(f)) continue;
  if (isRegressions(f)) {
    for (const r of removed) if (r.file === f && /^cc /.test(r.text)) flag('test-made-easier', f, r, 'regression seed removed');
    continue;
  }
  if (!isCode(f)) continue;
  const mark = TEST_MARK(f), asserts = ASSERTS(f);
  if (mark && count(removed, f, mark) > count(added, f, mark)) flag('test-deleted', f, null, 'fewer tests than at the base');
  if (asserts && count(removed, f, asserts) > count(added, f, asserts)) {
    for (const r of removed) if (r.file === f && asserts.test(r.text)) flag('assertion-removed', f, r, r.text);
  }
}

// 3. Lint and policy configs. Absolute moves count on any added line. Relative moves count only
// when the file existed at the base: a new file sets a bar, it cannot lower one.
const LEVEL = { allow: 0, warn: 1, deny: 2, forbid: 3 };
const levelOf = (t) => { const m = /"(allow|warn|deny|forbid)"/.exec(t); return m ? LEVEL[m[1]] : null; };
const keyOf = (t) => /^\s*([A-Za-z0-9_.-]+)\s*=/.exec(t)?.[1] ?? null;
const valOf = (t) => t.replace(/^\s*[A-Za-z0-9_.-]+\s*=\s*/, '').trim();
const idOf = (t) => /\b(?:name|crate|path|id)\s*=\s*"([^"]+)"/.exec(t)?.[1] ?? /^\s*"([^"]+)"\s*,?\s*(#.*)?$/.exec(t)?.[1] ?? null;
const itemsOf = (t, k) => {
  const m = new RegExp(`\\b${k.replace(/[.-]/g, '\\$&')}\\s*=\\s*\\[([^\\]]*)\\]`).exec(t);
  return m ? [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]) : null;
};
const isComment = (t) => /^\s*(#|\/\/|<!--)/.test(t);
// The array an entry sits in: walk up, balancing brackets outside strings and comments, until a
// `key = [` opens it. `[[a.b]]` (array of tables) counts as the array `b`; `[a.b]` ends the search.
const arrayKeyAt = (ls, idx) => {
  let open = 0;
  for (let i = idx - 1; i >= 0; i--) {
    const s = ls[i].replace(/"(?:[^"\\]|\\.)*"/g, '""').replace(/#.*$/, '');
    const header = /^\s*(\[\[?)\s*([^\]]+?)\s*\]\]?\s*$/.exec(s);
    if (header) return header[1] === '[[' && open === 0 ? header[2].split('.').pop() : null;
    open += (s.match(/\[/g) ?? []).length - (s.match(/\]/g) ?? []).length;
    if (open > 0) return keyOf(ls[i]);
  }
  return null;
};
const PERMISSIVE = (k) => k !== null && /^(allow|allowed|ignore|skip|skip-tree|exceptions|wrappers|github|gitlab|bitbucket)$|^allow(ed)?-|^exclude/.test(k);
const RESTRICTIVE = (k) => k !== null && /^(deny|targets|disallowed-[a-z-]+)$/.test(k);
const TRUE_LOOSENS = (k) => /^allow(ed)?-|^ignoreWarnings$/.test(k);
const FALSE_LOOSENS = (k) => /^(abortOnError|warningsAsErrors|checkReleaseBuilds|checkDependencies)$/.test(k);
const LOOSEN_ABS = /=\s*"allow"|"RUSTSEC-\d{4}-\d{4}"|^\s*ignore\s*=\s*\[\s*[^\]\s#]|abortOnError\s*(=\s*)?false|warningsAsErrors\s*(=\s*)?false|ignoreWarnings\s*(=\s*)?true|checkReleaseBuilds\s*(=\s*)?false|severity\s*=\s*"(ignore|informational)"|\bdisable\s*(\+=|\(|\.add)|\bbaseline\s*(=|\()|CLIPPY_CONF_DIR|--cap-lints|"-A|"--allow|\bexclude_(globs|re)\b|\bskip_calls\b/;

const texts = new Map();
const linesOf = (f, fromBase) => {
  const k = (fromBase ? 'base:' : 'now:') + f;
  if (!texts.has(k)) texts.set(k, ((fromBase ? atBase(renamedFrom.get(f) ?? f) : existsSync(f) ? readFileSync(f, 'utf8') : '') ?? '').split('\n'));
  return texts.get(k);
};
for (const f of new Set([...added, ...removed].map((l) => l.file).filter(isLintConfig))) {
  const adds = added.filter((l) => l.file === f && !isComment(l.text) && !exemptLine(f, l.text));
  const rems = removed.filter((l) => l.file === f && !isComment(l.text));
  for (const a of adds) if (LOOSEN_ABS.test(a.text)) flag('lint-config-loosened', f, a, a.text);
  if (created.includes(f)) continue;
  const now = linesOf(f, false), was = linesOf(f, true);
  const arrNow = (a) => arrayKeyAt(now, a.line - 1), arrWas = (r) => arrayKeyAt(was, r.line - 1);
  for (const r of rems) {
    const id = idOf(r.text), arr = arrWas(r);
    if (id && arr) { // an entry of a list: a ban, a disallowed method, a target, an allowed licence
      const a = adds.find((x) => idOf(x.text) === id && arrNow(x) === arr);
      if (!a && RESTRICTIVE(arr)) flag('rule-removed', f, r, `${arr} -= ${id}`);
      const w0 = itemsOf(r.text, 'wrappers'), w1 = a ? itemsOf(a.text, 'wrappers') : null;
      const widened = w0 && w1 ? w1.filter((w) => !w0.includes(w)) : [];
      if (widened.length) flag('lint-config-loosened', f, a, `wrappers of ${id} += ${widened.join(', ')}`);
      continue;
    }
    const k = keyOf(r.text);
    if (!k) continue;
    const a = adds.find((x) => keyOf(x.text) === k);
    if (!a) {
      if ((levelOf(valOf(r.text)) ?? -1) >= LEVEL.warn || (k === 'workspace' && /^true\b/.test(valOf(r.text)))) flag('rule-removed', f, r, `${k} = ${valOf(r.text)} removed`);
      continue;
    }
    const lw = levelOf(valOf(r.text)), ln = levelOf(valOf(a.text));
    const flipped = (TRUE_LOOSENS(k) && /^false\b/.test(valOf(r.text)) && /^true\b/.test(valOf(a.text)))
      || (FALSE_LOOSENS(k) && /^true\b/.test(valOf(r.text)) && /^false\b/.test(valOf(a.text)));
    const i0 = itemsOf(r.text, k), i1 = itemsOf(a.text, k);
    const grown = PERMISSIVE(k) && i0 && i1 ? i1.filter((x) => !i0.includes(x)) : [];
    const shrunk = RESTRICTIVE(k) && i0 && i1 ? i0.filter((x) => !i1.includes(x)) : [];
    if ((lw !== null && ln !== null && ln < lw) || flipped) flag('lint-config-loosened', f, a, `${k} = ${valOf(r.text)}  ->  ${valOf(a.text)}`);
    if (grown.length) flag('lint-config-loosened', f, a, `${k} += ${grown.join(', ')}`);
    if (shrunk.length) flag('rule-removed', f, a, `${k} -= ${shrunk.join(', ')}`);
  }
  for (const a of adds) {
    const id = idOf(a.text), arr = arrNow(a), k = keyOf(a.text);
    if (id && arr) {
      if (PERMISSIVE(arr) && !rems.some((r) => idOf(r.text) === id && arrWas(r) === arr)) flag('lint-config-loosened', f, a, `${arr} += ${id}`);
    } else if (k && !rems.some((r) => keyOf(r.text) === k)
      && ((TRUE_LOOSENS(k) && /^true\b/.test(valOf(a.text))) || (PERMISSIVE(k) && (itemsOf(a.text, k)?.length ?? 0) > 0))) {
      flag('lint-config-loosened', f, a, a.text);
    }
  }
}

// 3b. Every crate keeps the workspace lints. Only the two crates allowed `unsafe` (SPEC.md §5) carry
// their own table, and it must hold every workspace lint at the same level or stricter, except
// unsafe_code, which they lower to "deny" so that a reviewed #[allow(unsafe_code, reason)] can open it.
const lintTable = (ls, prefix) => {
  const out = new Map();
  let section = null;
  for (const l of ls) {
    const h = /^\s*\[([^\]]+)\]\s*(#.*)?$/.exec(l);
    if (h) { section = h[1].trim(); continue; }
    const k = keyOf(l), lv = levelOf(l);
    if (section?.startsWith(prefix) && k && lv !== null) out.set(section.slice(prefix.length) + '.' + k, lv);
  }
  return out;
};
const wsLints = lintTable(linesOf('Cargo.toml', false), 'workspace.lints.');
for (const f of touched) {
  if (!/^crates\/[^/]+\/Cargo\.toml$/.test(f) || !existsSync(f) || ignored(f)) continue;
  const text = readFileSync(f, 'utf8');
  if (/^\s*\[lints\]\s*(#.*)?$(?:\n(?!\s*\[).*)*?\n\s*workspace\s*=\s*true\b/m.test(text)) continue;
  if (!unsafeAllowed(f)) { flag('lint-config-loosened', f, null, 'crate does not inherit the workspace lints ([lints] workspace = true)'); continue; }
  const own = lintTable(text.split('\n'), 'lints.');
  for (const [k, lv] of wsLints) {
    if ((own.get(k) ?? -1) < (k === 'rust.unsafe_code' ? LEVEL.deny : lv)) flag('lint-config-loosened', f, null, `own lint table is weaker than [workspace.lints] at ${k}`);
  }
}

// 3c. Clippy reads the nearest clippy.toml and does not merge, so a second one can replace
// crates/clippy.toml for its subtree. The guard cannot judge a change to its own source.
for (const f of created) {
  if (/(^|\/)\.?clippy\.toml$/.test(f) && f !== 'crates/clippy.toml' && !ignored(f)) flag('lint-config-loosened', f, null, 'a second clippy.toml may replace crates/clippy.toml for its subtree');
}
if (touched.has(GUARD) && !created.includes(GUARD) && !deleted.includes(GUARD)) {
  flag('guard-changed', GUARD, null, 'the guard cannot judge a change to itself: the owner reviews it, and it is committed on its own');
}

// 1b/2c. A rule in CONSTRAINTS.md weakened or removed (logic as in the reference; Vietnamese
// direction words added; identifiers such as D17, §3 or ADR-005 are not thresholds). A minimum is
// loosened by going down, a maximum by going up; a number with no readable direction is
// reported whenever it changes.
const ruleKey = (t) => {
  const s = t.trim();
  if (s.startsWith('|')) return s.split('|').map((c) => c.trim()).filter(Boolean)[0] ?? '';
  if (/^[-*] /.test(s)) return s.slice(2).split(':')[0].trim();
  return null;
};
const isException = (t) => /^\| *(W|E)\d+ *\|/.test(t.trim());
const MIN_BEFORE = /(>=|>|≥|at least|minimum|\bmin\b|no less than|not fall|not drop|fail-under\s*=?|tối thiểu|ít nhất|không (được )?giảm)\s*$/;
const MAX_BEFORE = /(<=|<|≤|at most|maximum|\bmax\b|no more than|under|below|not grow|not exceed|tối đa|không quá|dưới|không (được )?tăng)\s*$/;
const MIN_AFTER = /^\s*\S*\s*(or more|or higher|must not fall|must not drop|trở lên|không (được )?giảm)/;
const MAX_AFTER = /^\s*\S*\s*(or less|or lower|must not grow|must not exceed|trở xuống|không (được )?tăng)/;
const thresholds = (t) => {
  const out = [], re = /(?<![\p{L}\d§._-])\d+(?:[.,]\d+)?/gu;
  let m;
  while ((m = re.exec(t))) {
    const before = t.slice(Math.max(0, m.index - 24), m.index).toLowerCase();
    const after = t.slice(m.index + m[0].length, m.index + m[0].length + 40).toLowerCase();
    const dir = MIN_BEFORE.test(before) || MIN_AFTER.test(after) ? 'min'
      : MAX_BEFORE.test(before) || MAX_AFTER.test(after) ? 'max' : null;
    out.push({ n: Number(m[0].replace(',', '.')), dir });
  }
  return out;
};
const removedRules = removed.filter((l) => isConstraints(l.file) && ruleKey(l.text) !== null);
const addedRules = added.filter((l) => isConstraints(l.file) && ruleKey(l.text) !== null);
for (const r of removedRules) {
  const a = addedRules.find((x) => x.file === r.file && ruleKey(x.text) === ruleKey(r.text));
  if (!a) {
    if (!isException(r.text)) flag('rule-removed', r.file, r, r.text);
    continue;
  }
  const before = thresholds(r.text), after = thresholds(a.text);
  let verdict = null, detail = '';
  for (const dir of ['min', 'max', null]) {
    const was = before.filter((x) => x.dir === dir), now = after.filter((x) => x.dir === dir);
    was.forEach((b, i) => {
      const n = now[i];
      if (verdict) return;
      if (!n) { verdict = 'threshold-removed'; detail = `${dir ?? 'number'} ${b.n} gone`; }
      else if (n.n === b.n) return;
      else if (dir === 'min' ? n.n < b.n : dir === 'max' ? n.n > b.n : true) {
        verdict = dir ? 'threshold-loosened' : 'threshold-changed';
        detail = `${dir ?? 'number'} ${b.n} -> ${n.n}`;
      }
    });
  }
  if (verdict) flag(verdict, r.file, a, `${ruleKey(r.text)}: ${detail}`);
}

const policyTouched = [...touched].filter((f) => POLICY.test(f) && !created.includes(f) && !deleted.includes(f));
if (policyTouched.length) console.error('floor-guard: note: policy files changed, review them by hand (CONSTRAINTS.md §7): ' + policyTouched.join(', '));
if (findings.length === 0) { console.log('floor-guard: clean'); process.exit(0); }
console.error('floor-guard: ' + findings.length + ' floor violation(s):');
for (const f of findings) console.error(`  [${f.rule}] ${f.where}: ${f.text}`);
if (findings.some((f) => f.rule === 'rule-removed')) {
  console.error('\nA rule-removed finding can also mean the rule\'s label changed: rename a rule in one commit and change its thresholds in another.');
}
if (findings.some((f) => f.rule === 'threshold-removed')) {
  console.error('\nA threshold-removed finding can also mean a number gained or lost its direction words: compare the two lines before assuming a threshold was deleted.');
}
console.error('\nEach is a move that lowers the bar. Fix the code, or route it through a tracked exception in CONSTRAINTS.md.');
process.exit(1);
