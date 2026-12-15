'use strict';

// Writes installer/THIRD-PARTY.txt: installer/notice.txt, then the license of everything
// GigaplaySetup.exe carries and every Rust crate linked into the program.
//   node scripts/notices.js           write it
//   node scripts/notices.js --check   fail if the committed file is out of date

const fs = require('fs');
const path = require('path');
const { execFileSync } = require('child_process');

const ROOT = path.join(__dirname, '..');
const PC = path.join(ROOT, 'pc');
const INSTALLER = path.join(ROOT, 'installer');
const OUT = path.join(INSTALLER, 'THIRD-PARTY.txt');
const TARGET = 'x86_64-pc-windows-gnu';

const text = (file) => fs.readFileSync(file, 'utf8').replace(/\r\n/g, '\n').trimEnd() + '\n';
const section = (title, body) => `\n${title}\n${'='.repeat(title.length)}\n\n${body}`;

function linkedCrates() {
  const meta = JSON.parse(
    execFileSync('cargo', ['metadata', '--format-version', '1', '--locked', '--filter-platform', TARGET], { cwd: PC, encoding: 'utf8', maxBuffer: 1 << 28 })
  );
  const packages = new Map(meta.packages.map((p) => [p.id, p]));
  const nodes = new Map(meta.resolve.nodes.map((n) => [n.id, n]));
  const linked = new Set();
  const visit = (id) => {
    const pkg = packages.get(id);
    if (linked.has(id) || pkg.targets.every((t) => t.kind.includes('proc-macro'))) return;
    linked.add(id);
    for (const dep of nodes.get(id).deps) if (dep.dep_kinds.some((k) => k.kind === null)) visit(dep.pkg);
  };
  visit(meta.resolve.root);
  linked.delete(meta.resolve.root);
  return [...linked].map((id) => packages.get(id)).sort((a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version));
}

function licenseFiles(pkg) {
  const dir = path.dirname(pkg.manifest_path);
  const named = fs.readdirSync(dir).filter((f) => /^(licen[cs]e|copying|copyright|notice)/i.test(f) && fs.statSync(path.join(dir, f)).isFile());
  const files = named.map((f) => path.join(dir, f));
  if (pkg.license_file) files.push(path.resolve(dir, pkg.license_file));
  if (files.length) return [...new Set(files)].sort();
  if (pkg.repository === 'https://github.com/wravery/webview2-rs') return [path.join(INSTALLER, 'licenses', 'webview2-rs.txt')];
  // A crate published without its license file: the standard text of a license it offers.
  const standard = ['Apache-2.0', 'BSL-1.0'].find((id) => (pkg.license || '').split(/[\s/()]+/).includes(id));
  if (!standard) throw new Error(`${pkg.name} ${pkg.version} has no license file`);
  return [path.join(INSTALLER, 'licenses', standard + '.txt')];
}

function crates() {
  const list = linkedCrates();
  const texts = new Map();
  for (const pkg of list) {
    for (const file of licenseFiles(pkg)) {
      const body = text(file);
      if (!texts.has(body)) texts.set(body, []);
      texts.get(body).push(`${pkg.name} ${pkg.version}`);
    }
  }
  const width = Math.max(...list.map((p) => `${p.name} ${p.version}`.length));
  const rows = list.map((p) => `${p.name} ${p.version}`.padEnd(width + 2) + (p.license || 'see its license file')).join('\n') + '\n';
  const bodies = [...texts].map(([body, users]) => `\n-- ${users.join(', ')}\n\n${body}`).join('');
  return rows + bodies;
}

function notice() {
  const payload = JSON.parse(fs.readFileSync(path.join(INSTALLER, 'payload.json'), 'utf8'));
  const head = text(path.join(INSTALLER, 'notice.txt')).replaceAll('{sunshine}', payload.sunshine.version).replaceAll('{vigem}', payload.vigem.version);
  const licenses = (name) => text(path.join(INSTALLER, 'licenses', name));
  const font = (name) => text(path.join(PC, 'ui', 'fonts', name));
  const marks = path.join(PC, 'ui', 'marks');
  const logos = fs
    .readdirSync(marks)
    .sort()
    .map((f) => /<!--\s*([\s\S]*?)\s*-->/.exec(fs.readFileSync(path.join(marks, f), 'utf8'))[1] + '\n')
    .join('\n');
  return (
    head +
    section(`Sunshine ${payload.sunshine.version}`, licenses('Sunshine.txt')) +
    section(`ViGEmBus ${payload.vigem.version}`, licenses('ViGEmBus.txt')) +
    section('Inter', font('Inter-OFL.txt')) +
    section('JetBrains Mono', font('JetBrainsMono-OFL.txt')) +
    section('Service logos', logos) +
    section('The Rust standard library', licenses('rust.txt')) +
    section('The MinGW-w64 runtime', licenses('mingw-w64-runtime.txt') + '\n' + licenses('winpthreads.txt')) +
    section('Rust crates', crates())
  );
}

const made = notice();
if (process.argv.includes('--check')) {
  if (!fs.existsSync(OUT) || text(OUT) !== made) {
    console.error('installer/THIRD-PARTY.txt is out of date: run node scripts/notices.js');
    process.exit(1);
  }
} else {
  fs.writeFileSync(OUT, made);
}
