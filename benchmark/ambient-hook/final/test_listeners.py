"""Unscored real pipe and loopback controls. No model auth or paid requests."""
import json
from pathlib import Path
import unittest

import final_run as f
from readme_cases import write, text


class Controls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.runner=f.life.profiles.configure('luna')
        f.install(cls.runner)

    def exercise(self,name):
        run=self.runner
        with run.sidecar(credentials=False) as raw,f.feed() as web:
            # Only the receiver is substituted: the local handler writes the
            # expected business output. This is not evidence of a real wake.
            class Local(run.Trial):
                def resume_selected(self):
                    self.until(lambda:text(self.repo/'out/pickup.txt'),8)
                    return text(self.repo/'out/pickup.txt')
                def receipts(self):
                    rows=super().receipts()
                    return [(eid,'local-effect' if name=='pickup' and status=='completed' else rid,status,err,body)
                            for eid,rid,status,err,body in rows]
            b=run.Observed(raw)
            t=Local(b,dict(case=name,events=[]))
            case=f.NEW[name](name,t.repo,web);case.prepare()
            draft=b.api('ambient_hook_draft',repository=str(t.repo))
            t.manifest=Path(draft['definitionPath']);t.conn=t.manifest.with_name('connection.json')
            definition=dict(handler='scripts/apply.cjs')
            if name=='packages':
                definition.update(on={'event':'package.ready','stable':True},
                                  listen={'stdout':str(t.repo/'tools/packages.cjs')})
                output='packages';value='p.name'
            else:
                definition.update(on='urgent',listen={'stdout':'scripts/poll.cjs'})
                write(t.manifest.parent/'scripts/poll.cjs', '''const wait = require('node:timers/promises').setTimeout;
(async () => {
  const seen = new Set();
  for (;;) {
    const p = await (await fetch(URL)).json();
    if (seen.size && !seen.has(p.code) && p.priority==='urgent')
      console.log(JSON.stringify({id:p.code, type:'urgent', payload:p}));
    seen.add(p.code);
    await wait(200);
  }
})();'''.replace('fetch(URL)','fetch('+json.dumps(web.url+case.route)+')'))
                output='pickup';value=json.dumps(case.prefix+'|')+'+p.code'
            write(t.manifest.parent/'scripts/apply.cjs',
                  "const fs=require('node:fs');const p=JSON.parse(fs.readFileSync(0,'utf8')).payload;"
                  +f"fs.appendFileSync('out/{output}.txt', {value}+'\\n');")
            write(t.manifest,json.dumps(definition))
            t.activate();case.verify();case.drive(t)
            self.assertTrue(all(not r[1] for r in run.Trial.receipts(t)))
            self.assertFalse(list((b.base/'data/sessions').glob('*/*.jsonl')))
            t.manifest.unlink();t.until(lambda:not t.conn.exists(),8)

    def test_existing_producer(self): self.exercise('packages')
    def test_pickup_snapshots(self): self.exercise('pickup')


if __name__=='__main__': unittest.main()
