// Installed only in a disposable Pi directory. Never log messages, IDs or headers.
import { appendFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
export default function (pi) {
  const { model, level, path } = __SETTINGS__;
  let requested = false;
  pi.on('before_provider_request', ({ payload }) => {
    const update = Array.isArray(payload.input) && payload.input.findLast(x => x.type === 'configuration_update');
    requested = payload.model === model && (update || payload).reasoning?.effort === level;
    appendFileSync(path + '.requests', requested ? '1' : '0');
  });
  pi.on('provider_stream_event', event => {
    const { data } = event;
    if (!['response.completed', 'response.incomplete'].includes(data.type)) return;
    const key = createHash('sha256').update(data.response.id).digest('hex');
    const correct = event.provider === 'openai' && event.model === model && requested;
    const echoed = data.response.reasoning?.effort === level;
    appendFileSync(path, JSON.stringify({ key, correct, echoed }) + '\n');
  });
}
