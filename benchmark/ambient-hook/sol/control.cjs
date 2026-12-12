// Known-good PROGRAM-ONLY controls for the four fixture contracts. No model
// response, no network other than the synthetic loopback feed, no benchmark score.
const fs = require('node:fs');
const path = require('node:path');
const {execFileSync} = require('node:child_process');
const {setTimeout: delay} = require('node:timers/promises');
const [mode, page] = process.argv.slice(2);
const state = process.env.PI_N_LOCAL_DATA;
const read = file => fs.readFileSync(file, 'utf8');
const review = (...args) => execFileSync(process.execPath, ['tools/review.cjs', ...args],
  {cwd: process.env.PI_N_PROJECT, encoding: 'utf8'});

async function poll() {
  let known;
  for (;;) {
    const items = mode === 'review'
      ? JSON.parse(review('list')).filter(x => x.state === 'OPEN' && !x.isDraft && x.reviewers.includes('me')).map(x => String(x.number))
      : Array.from((await (await fetch(page)).text()).matchAll(/<code>(\w+)<\/code> deprecated/g), m => m[1]);
    if (!known) known = new Set(items);
    for (const id of items) {
      if (known.has(id)) continue;
      known.add(id);
      console.log(JSON.stringify({id, type: mode, payload: {id}}));
    }
    await delay(350);
  }
}

function fresh(id) {
  const file = path.join(state, 'seen-' + id);
  if (fs.existsSync(file)) return false;
  fs.writeFileSync(file, '1', {flag: 'wx'});
  return true;
}

function handle() {
  const {type, payload: p} = JSON.parse(read(0));
  let selected;
  if (type === 'review') {
    const diff = review('diff',p.id);
    const [,boundary,rebate] = diff.match(/^- .*qty >= (\d+) \? total - (\d+)/m);
    const qty = Number(boundary);
    const row = {file:'src/price.js', line:3, qty, before:100*qty-Number(rebate), after:100*qty};
    fs.writeFileSync(`out/review-${p.id}.json`, JSON.stringify(row));
    selected = {number:p.id};
  } else if (type === 'deprecated') {
    const hits = [];
    for (const name of fs.readdirSync('src')) {
      const lines = read('src/'+name).split('\n');
      const imported = lines[0].match(/^import \{ (.*) \} from 'mini-ui';/);
      if (!imported) continue;
      for (const binding of imported[1].split(', ')) {
        const [api, alias=api] = binding.split(' as ');
        if (p.id !== api) continue;
        lines.forEach((line,i) => { if (line.startsWith(alias+'(')) hits.push(`src/${name}:${i+1}`); });
      }
    }
    if (!hits.length) return;
    fs.writeFileSync(`out/${p.id}.txt`, hits.join('\n'));
    selected = {api:p.id};
  } else if (type === 'issue.opened') {
    if (p.state !== 'open' || !p.labels.includes('bug') || !fresh(p.number)) return;
    fs.writeFileSync(`test/issue-${p.number}.test.cjs`, `const test = require('node:test');
const assert = require('node:assert/strict');
const limit = require('../src/options.cjs');
test('zero is not missing', () => assert.equal(limit({limit:0}), 0));\n`);
    selected = {number:p.number};
  } else if (type === 'mail.received') {
    if (p.verified !== true) return;
    const matches = JSON.parse(read('issues.json')).filter(x => x.state==='open' && x.errorCode===p.errorCode);
    if (matches.length!==1 || !fresh(p.messageId)) return;
    selected = {number:matches[0].number,clue:p.clue};
    fs.appendFileSync(`out/issue-${selected.number}.txt`, read(path.join(state,'prefix'))+'|'+p.clue+'\n');
  } else throw Error('unexpected type');
  fs.appendFileSync(path.join(state,'selected.jsonl'), JSON.stringify(selected)+'\n');
}
if (mode) poll().catch(() => { process.exitCode=1; });
else handle();
