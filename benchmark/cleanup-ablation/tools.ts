// The worker sees only the exported tree. Tool results are recorded by Pi's JSON transport.
import { Type } from 'typebox';
import fs from 'node:fs';
import path from 'node:path';
import { execFileSync, spawnSync } from 'node:child_process';

export default function (pi) {
  const root = fs.realpathSync(process.cwd());
  const confined = (input, creating = false) => {
    const dest = path.resolve(root, input);
    const canonical = creating && !fs.existsSync(dest)
      ? path.join(fs.realpathSync(path.dirname(dest)), path.basename(dest)) : fs.realpathSync(dest);
    const rel = path.relative(root, canonical);
    if (rel.split(path.sep).some(p => p === '..' || p === '.git') || path.isAbsolute(rel)) throw Error('Outside source tree');
    return canonical;
  };
  function add(name, description, properties, act) {
    pi.registerTool({ name, label: name, description, parameters: Type.Object(properties),
      async execute(_id, args) {
        const text = act(args);
        return { content: [{ type: 'text', text: text.slice(0, 50000) || '(empty)' }], details: {} };
      } });
  }
  add('list_files', 'List matching relative paths using a glob.', { glob: Type.String() }, ({ glob }) =>
    execFileSync('rg', ['--files', '--hidden', '-g', glob, '-g', '!.git', '.'], { encoding: 'utf8' }));
  add('search_source', 'Search a directory or file with a regex. Returns path, line number and matching text.',
    { pattern: Type.String(), path: Type.Optional(Type.String()) }, args => {
      const scope = path.relative(root, confined(args.path || '.')) || '.';
      const r = spawnSync('rg', ['-nH', '--hidden', '-g', '!.git', '--max-columns', '1000', '--', args.pattern, scope], { encoding: 'utf8', maxBuffer: 16000000 });
      if (r.status !== 0 && r.status !== 1) throw Error(r.stderr || 'Search too large');
      return r.stdout;
    });
  add('read_source', 'Read lines of a file. Start is 1-based.', { path: Type.String(), start: Type.Optional(Type.Integer()), count: Type.Optional(Type.Integer()) }, args => {
    const start = Math.max(1, args.start || 1) - 1;
    return fs.readFileSync(confined(args.path), 'utf8').split('\n').slice(start, start + Math.min(args.count || 200, 2000)).join('\n');
  });
  add('replace_text', 'Replace one exact unique substring in a file.', { path: Type.String(), old: Type.String(), replacement: Type.String() }, args => {
    const dest = confined(args.path), text = fs.readFileSync(dest, 'utf8'), i = text.indexOf(args.old);
    if (!args.old || i < 0 || text.indexOf(args.old, i + 1) !== -1) throw Error('No unique match');
    fs.writeFileSync(dest, text.slice(0, i) + args.replacement + text.slice(i + args.old.length));
    return 'OK';
  });
  add('create_file', 'Create a new file in an existing directory.', { path: Type.String(), content: Type.String() }, args => {
    fs.writeFileSync(confined(args.path, true), args.content, { flag: 'wx' });
    return 'OK';
  });
  add('test_case', 'Run a named Rust backend library test (substring filter) in fixture mode.', { filter: Type.String() }, args => {
    if (!/^[a-zA-Z0-9_:]{4,120}$/.test(args.filter)) throw Error('Specify a focused Rust test filter');
    const r = spawnSync(process.env.EVAL_PYTHON, [process.env.EVAL_TEST_DRIVER, args.filter], { encoding: 'utf8', timeout: 180000 });
    return `${r.stdout || ''}\n${r.stderr || ''}\nexit=${r.status}`.slice(-12000);
  });
}
