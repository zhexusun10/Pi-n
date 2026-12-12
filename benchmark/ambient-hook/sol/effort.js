// Passive Pi extension installed only in the isolated benchmark agent directory.
// No request/response text, headers, credentials or raw IDs leave the process.
import { appendFileSync } from 'node:fs';
import { createHash } from 'node:crypto';
export default function (pi) {
  let requested = false;
  pi.on('before_provider_request', ({payload}) => {
    const update = Array.isArray(payload.input) && payload.input.findLast(x => x.type === 'configuration_update');
    const effort = update ? update.reasoning?.effort : payload.reasoning?.effort;
    requested = payload.model === 'gpt-6.2-sol' && effort === 'high';
  });
  pi.on('provider_stream_event', ({provider, model, data}) => {
    if (data.type !== 'response.completed' && data.type !== 'response.incomplete') return;
    const response = data.response;
    const key = createHash('sha256').update(response.id).digest('hex');
    const correct = provider === 'openai' && model === 'gpt-6.2-sol' && requested;
    const echo = response.reasoning?.effort;
    appendFileSync(__RESULT_FILE__, JSON.stringify({key, correct, echoed: echo == null ? null : echo === 'high'}) + '\n');
  });
}
