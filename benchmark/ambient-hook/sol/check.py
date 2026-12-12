"""Unscored local controls. Use the real receiver with no account or waking conversation."""
import json
import os
from pathlib import Path
import shutil
import unittest

import api_profile
import lab
import readme
import readme_cases as tasks


class Controls(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.run_module = api_profile.configure()
        readme.install(cls.run_module)
        if 'AMBIENT_BENCH_BINARY' in os.environ:
            assert lab.sha(Path(os.environ['AMBIENT_BENCH_BINARY']))==lab.BINARY

    def exercise(self, name):
        run=self.run_module
        with run.sidecar(credentials=False) as raw, tasks.feed() as server:
            # Adapt only the expected destination: successful effects are made
            # by the known-good program, never by a simulated assistant.
            class Local(run.Trial):
                def post(self,body,expect):
                    before=tasks.text(selected)
                    super().post(body,'local' if expect!='skip' else 'skip')
                    if expect=='skip': tasks.require(tasks.text(selected)==before,'false-positive')
                    return tasks.text(selected)

                def listener_wake(self):
                    run.until(lambda:tasks.text(selected),12)

            row=dict(case=name,events=[])
            b=run.Observed(raw); t=Local(b,row)
            s=tasks.Scenario(name,t.repo,server)
            form=s.prepare()
            d=b.api('ambient_hook_draft',repository=str(t.repo))
            prompts=readme.render(d,form)
            self.assertTrue(prompts['dialog'].startswith('Ambient Hook · '+form['trigger']))
            self.assertTrue(prompts['slash'].endswith('目标对话：'+form['target']))
            t.manifest=Path(d['definitionPath']); t.local=Path(d['localData'])
            t.conn=t.manifest.with_name('connection.json')
            selected=t.local/'selected.jsonl'
            tasks.write(t.local/'prefix',s.prefix)
            script='scripts/control.cjs'
            shutil.copyfile(lab.HERE/'control.cjs',t.manifest.parent/script)
            definition={'on':{'mail':'mail.received','issue':'issue.opened'}.get(name,name),'handler':script}
            if name in ('review','deprecated'):
                definition['listen']={'stdout':{'program':'node','args':[script,name,server.url+s.route]}}
            tasks.write(t.manifest,json.dumps(definition))
            t.activate();s.drive(t)
            self.assertEqual(len(tasks.text(selected).splitlines()),1)
            self.assertTrue(all(not r[1] and r[2]=='completed' for r in t.receipts()))
            self.assertFalse(list((b.base/'data/sessions').glob('*/*.jsonl')))
            t.manifest.unlink();run.until(lambda:not t.conn.exists(),8)
            # A wrong answer must not be accepted just because a file exists.
            tasks.write(s.repo/s.output,'{}' if name!='issue' else "require('../src/options.cjs')({limit:0});")
            with self.assertRaises(AssertionError): s.verify()

    def test_review(self): self.exercise('review')
    def test_issue(self): self.exercise('issue')
    def test_mail(self): self.exercise('mail')
    def test_deprecated(self): self.exercise('deprecated')


if __name__=='__main__': unittest.main(verbosity=2)
