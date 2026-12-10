"""Use the registered grader for recoverable ZICC transport errors after a model response.

The original audit rejects any error event, including a failed network retry. Keep
all raw JSONL and count these errors separately. No model response, scored diff,
timeout or probe is changed. An error before the first response still fails closed.
"""
from collections import Counter
from pathlib import Path
import sys

import grade
from run import save

raw_events = grade.events


def main():
    output = Path(sys.argv[1]).resolve()
    transport = Counter()

    def verified_events(path):
        seen_response = False
        for ev in raw_events(path):
            if path.name == 'events.jsonl' and ev.get('type') == 'message_end' and ev['message']['role'] == 'assistant':
                msg = ev['message']
                if msg.get('stopReason') == 'error':
                    if (seen_response and (msg.get('provider'), msg.get('model'), msg.get('thinkingLevel')) == ('zicc', 'gpt-6-luna', 'high')
                        and any(code in msg.get('errorMessage', '') for code in ['ECONNRESET', 'UND_ERR_CONNECT_TIMEOUT'])):
                        assert not any(c['type'] == 'toolCall' for c in msg.get('content', []))
                        transport[path.parent.name] += 1
                        continue
                else:
                    seen_response = True
            yield ev
    grade.events = verified_events
    try:
        if '--ready' in sys.argv[2:]:
            completed = sorted(p.parent for p in (output/'workers').glob('*/candidate.patch'))
            for job in completed:
                if not (job/'judge.json').exists():
                    grade.grade(job)
        else:
            grade.main()
    finally:
        save(output/'transport-retries.json', dict(transport))


if __name__ == '__main__':
    main()
