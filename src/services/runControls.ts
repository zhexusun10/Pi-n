import type { ControlAction, ControlRequest } from './apiContract.generated';
import type { Snapshot } from '../types';

// The wire also accepts legacy unscoped stops. UI mutations and messages must
// identify their owner; a merger continuation needs an exact attempt.
export type GraphAction = Extract<ControlAction, 'approve' | 'pause' | 'resume' | 'resume_node' | 'reject' | 'retry_publication' | 'resolve'>;
type Fields = Omit<ControlRequest, 'action'>;
type With<K extends keyof Fields> = Fields & Required<Pick<Fields, K>>;
type RequiredFields<A extends ControlAction> =
  A extends 'stop' | 'stop_planner' | 'cancel' ? never :
  A extends 'stop_merger' ? 'runId' | 'node' | 'executionId' :
  A extends 'steer' | 'interrupt_steer' | 'continue_merger' ? 'runId' | 'node' | 'executionId' | 'instruction' :
  A extends 'steer_planner' | 'interrupt_steer_planner' ? 'runId' | 'instruction' :
  A extends 'intervene' | 'message_node' ? 'runId' | 'node' | 'instruction' :
  A extends 'resume_node' | 'resolve' ? 'runId' | 'node' : 'runId';

export function createRunControl(send: (command: ControlRequest) => Promise<Snapshot>) {
  return <A extends ControlAction>(action: A, fields: With<RequiredFields<NoInfer<A>>>) =>
    send({ ...fields, action });
}
