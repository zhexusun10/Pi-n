"""Compare the seven-field reference and code-first body on one runtime.
Keep the prior scorers, timeouts, profile checks and frozen measurements intact.
"""
import sys

import observe
import run


class Localized(observe.Observed):
    def api(self, name, **body):
        if name == 'ambient_hook_draft':
            body['language'] = 'zh-CN'
        return super().api(name, **body)

    def audit(self):
        trace = super().audit()
        if self.started:
            definition = observe.read_json(self.manifest)
            trace['pipes'] = sum(isinstance(spec, dict) and 'stdout' in spec
                                 for spec in observe.listify(definition.get('listen')))
        return trace


tag = observe.tool_tag


def reference_tag(part, manifest):
    args = part.get('arguments')
    if isinstance(args, dict) and part.get('name') in ('read', 'bash'):
        source = ' '.join(str(args.get(key, '')) for key in ('path', 'command'))
        for page in ('events.md', 'inputs.md', 'targets.md'):
            if page in source:
                return part['name'] + ':' + page
    return tag(part, manifest)


if __name__ == '__main__':
    observe.tool_tag = reference_tag
    run.Observed = Localized
    if '--explicit' in sys.argv:
        sys.argv.remove('--explicit')
        run.CANDIDATES = {'S2': 'explicit.zh.txt'}
    elif '--shipping' in sys.argv:
        sys.argv.remove('--shipping')
        run.CANDIDATES = {'S': 'shipping.zh.txt'}
    elif '--practical' in sys.argv:
        sys.argv.remove('--practical')
        run.CANDIDATES = {'P2': 'practical.zh.txt'}
    else:
        run.CANDIDATES = {'A2': 'checked.zh.txt', 'P': 'program.zh.txt'}
    run.main()
