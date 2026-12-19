import { t } from '../i18n';
import { createUuid } from '../lib/uuid';
import { DesktopBackendError, fetchApi, getApiTransportGeneration, isCurrentApiResponse, isTauriDesktop } from './apiBase';
import { COMMAND_POLICIES, type ApiCommand, type ApiErrorInfo, type OperationOutcome, type OperationStatus, type RequestPolicy } from './apiContract.generated';
import { enableRuntimeEvents } from './runtimeEvents';
import { RequestTimeoutError, withRequestTimeout } from './requestTimeout';

// Distinguish transport failures from invalid envelopes and cursor mismatches.
export class ReadTransportError extends Error {}

/** A successful write stays confirmed even if its result cannot be reloaded. */
export class CompletedWithoutResultError extends Error {
  constructor(cause?: unknown) { super(t('操作已完成，但无法恢复返回内容。请刷新查看结果，不要重复提交。'), { cause }); }
}

export class ApiRequestError extends Error {
  readonly code: ApiErrorInfo['code'];
  readonly retryable: boolean;
  readonly requestId: string;
  readonly info: ApiErrorInfo;
  readonly status: number;
  readonly operationId?: string;
  constructor(info: ApiErrorInfo, status: number, operationId?: string, displayMessage = info.message) {
    super(displayMessage);
    this.name = 'ApiRequestError';
    this.info = info; this.status = status; this.operationId = operationId;
    this.code = info.code;
    this.retryable = info.retryable;
    this.requestId = info.requestId;
  }
  override toString(): string {
    return this.message ? `Error: ${this.message}` : 'Error';
  }
}

export function isTransientReadError(error: unknown) {
  if (error instanceof ApiRequestError) {
    return error.code !== "RUN_NOT_FOUND" && error.code !== "NOT_FOUND" &&
      (error.retryable || error.status === 408 || error.status === 429 || error.status >= 500);
  }
  if (error instanceof DesktopBackendError) {
    return ["not_ready", "readiness_timeout", "disconnected"].includes(error.kind);
  }
  return error instanceof RequestTimeoutError || error instanceof ReadTransportError;
}

// The empty key is the command default. Only literal string operations can
// override it, matching serde_json::Value::as_str (never coerce arrays).
const policies = new Map(Object.entries(COMMAND_POLICIES).map(([command, entries]) =>
  [command, new Map<string, RequestPolicy>(Object.entries(entries))] as const));
const unknownPolicy: RequestPolicy = { read: false, bounded: false, mutatesSnapshot: false };

export function requestPolicy(command: string, body: Record<string, unknown> = {}): RequestPolicy {
  const entries = policies.get(command);
  const operation = typeof body.operation === 'string' ? body.operation : '';
  return entries?.get(operation) ?? entries?.get('') ?? unknownPolicy;
}

export function isReadRequest(command: string, body: Record<string, unknown> = {}): boolean {
  return requestPolicy(command, body).read;
}

let backendInstance: { value: string; generation: number } | null = null;
const operationKeys = new Map<string, string>();
export interface ApiRequestOptions<T> {
  signal?: AbortSignal;
  /** null explicitly permits an interactive or long-running operation. */
  timeoutMs?: number | null;
  timeoutMessage?: string;
  operationId?: string;
  /** Stable business request identity, such as an existing Steer requestId. */
  operationKey?: string;
  validate?: (value: unknown) => T;
  revalidateReplay?: (result: T, signal?: AbortSignal) => Promise<T>;
  recoverProjection?: (outcome: OperationOutcome, signal?: AbortSignal) => Promise<T>;
}

export function observeApiResponse(response: Response): void {
  if (!isCurrentApiResponse(response)) return;
  const instance = response.headers.get('x-pi-n-instance');
  if (instance && /^[0-9a-f-]{36}$/i.test(instance)) {
    const generation = getApiTransportGeneration();
    // Keep issued tokens across URL invalidation; their backend epoch remains authoritative.
    backendInstance = { value: instance, generation };
  }
  if (response.headers.get('x-pi-n-events') === '1') enableRuntimeEvents();
}

export function requestHeaders(command: ApiCommand, body: Record<string, unknown>, options: Pick<ApiRequestOptions<unknown>, 'operationId' | 'operationKey'> = {}) {
  const requestId = createUuid();
  const headers: Record<string, string> = { 'Content-Type': 'application/json', 'X-Pi-N-Request-Id': requestId };
  let operationId = options.operationId ?? (options.operationKey ? operationKeys.get(options.operationKey) : undefined);
  if (!isReadRequest(command, body)) {
    const instance = backendInstance?.generation === getApiTransportGeneration() ? backendInstance.value : null;
    if (!operationId && instance) {
      operationId = options.operationKey ? operationKeys.get(options.operationKey) : undefined;
      operationId ??= `${instance}:${Date.now()}:${createUuid()}`;
      if (options.operationKey) {
        // Eviction drops only automatic identity reuse; explicit operationId remains available.
        if (operationKeys.size >= 256) operationKeys.delete(operationKeys.keys().next().value!);
        operationKeys.set(options.operationKey, operationId);
      }
    }
    if (operationId) headers['X-Pi-N-Operation'] = operationId;
  }
  return { headers, requestId, operationId };
}

export function responseError(body: unknown, httpStatus: number | undefined, requestId: string, operationId?: string): ApiRequestError {
  const envelope = body && typeof body === 'object' ? body as Record<string, unknown> : {};
  const raw = envelope.errorInfo as Partial<ApiErrorInfo> | undefined;
  // SSE has already sent 200 when a Planner turn fails; use the frame's status.
  const status = httpStatus ?? (typeof raw?.status === 'number' ? raw.status : 400);
  const message = typeof raw?.message === 'string' ? raw.message :
    typeof envelope.error === 'string' ? envelope.error : t('后端请求失败 ({0})', status);
  // Only pre-errorInfo backends use these two exact legacy sentinels. Never
  // reinterpret a structured diagnostic, even if its code is absent.
  const code = typeof raw?.code === 'string' ? raw.code :
    !raw && message === 'Run not found' ? 'RUN_NOT_FOUND' :
    !raw && message === 'Unknown command' ? 'UNKNOWN_COMMAND' : 'INVALID_REQUEST';
  const displayMessage = code === 'OPERATION_IN_PROGRESS' ? t('操作仍在处理中，请稍后刷新查看结果。') :
    code === 'OPERATION_OUTCOME_UNKNOWN' ? t('操作结果尚未确认，请刷新检查后再重试。') :
    code === 'IDEMPOTENCY_CONFLICT' ? t('请求与先前提交的操作不一致，请刷新后再试。') :
    code === 'RUN_LOOKUP_BUSY' ? t('会话暂时繁忙，请稍后重试。') :
    code === 'CAPACITY_EXCEEDED' ? t('后端正在处理过多操作，请稍后重试。') : message;
  return new ApiRequestError({ code, status, message, retryable: raw?.retryable === true,
    requestId: typeof raw?.requestId === 'string' ? raw.requestId : requestId }, status, operationId, displayMessage);
}

function waitForRetry(delay: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const cancel = () => { clearTimeout(timer); reject(signal?.reason ?? new DOMException('Cancelled', 'AbortError')); };
    const timer = setTimeout(() => { signal?.removeEventListener('abort', cancel); resolve(); }, delay);
    if (signal?.aborted) cancel();
    else signal?.addEventListener('abort', cancel, { once: true });
  });
}

export async function retryLookupRead<T>(send: () => Promise<T>, signal?: AbortSignal): Promise<T> {
  for (let attempt = 0; ; attempt++) {
    if (signal?.aborted) throw signal.reason ?? new DOMException('Cancelled', 'AbortError');
    try { return await send(); }
    catch (error) {
      if (attempt >= 2 || !(error instanceof ApiRequestError) ||
          error.code !== 'RUN_LOOKUP_BUSY' || !error.retryable) throw error;
      await waitForRetry(100 * (attempt + 1), signal);
    }
  }
}

export async function jsonRequest<T>(command: ApiCommand, body: Record<string, unknown> = {}, options: ApiRequestOptions<T> = {}): Promise<T> {
  const { read, bounded } = requestPolicy(command, body);
  const { headers, requestId, operationId } = requestHeaders(command, body, options);
  let confirmedWrite = false;
  const send = async (signal?: AbortSignal): Promise<T> => {
    let response: Response | undefined;
    let data: unknown;
    try {
      response = await fetchApi(`/api/${command}`, { method: 'POST', headers, cache: 'no-store', body: JSON.stringify(body), signal }, { retrySafe: read });
      observeApiResponse(response);
      data = await response.json();
    } catch (error) {
      if (signal?.aborted) throw signal.reason ?? error;
      // Missing headers and truncated bodies both require a read, never a replay.
      const recovered = !read && operationId ? await recoverOperationResponse(operationId, signal) : null;
      if (signal?.aborted) throw signal.reason ?? error;
      if (recovered instanceof Response) {
        response = recovered;
        data = await recovered.json();
      } else if (recovered) {
        confirmedWrite = true;
        if (!options.recoverProjection || !recovered.projection) throw new CompletedWithoutResultError();
        return options.recoverProjection(recovered, signal);
      } else if (!response) {
        if (error instanceof DesktopBackendError) throw error;
        if (read) throw new ReadTransportError(t('无法连接后端，请在终端运行 npm run backend。'), { cause: error });
        throw new Error(t('请求连接中断，操作结果尚未确认，请刷新检查后再重试。'), { cause: error });
      } else if (read && !response.ok) throw responseError(null, response.status, requestId);
      else if (read && error instanceof TypeError) throw new ReadTransportError(t('无法连接后端，请在终端运行 npm run backend。'), { cause: error });
      else throw new Error(isTauriDesktop()
        ? t('桌面后端未返回有效响应 ({0})，请重试或重启应用。', response.status)
        : t('后端未返回有效响应 ({0})，请确认终端中的后端已启动。', response.status));
    }
    if (!data || typeof data !== 'object' || Array.isArray(data)) throw new Error('Invalid API response envelope');
    const envelope = data as Record<string, unknown>;
    if (!response.ok || envelope.error) throw responseError(data, response.status, requestId, operationId);
    if (!Object.hasOwn(envelope, 'result')) throw new Error('Invalid API response envelope');
    confirmedWrite = !read;
    const result = options.validate ? options.validate(envelope.result) : envelope.result as T;
    if (response.headers.get('x-pi-n-replayed') === '1' && options.revalidateReplay) {
      return options.revalidateReplay(result, signal);
    }
    return result;
  };
  const work = read ? (signal?: AbortSignal) => retryLookupRead(() => send(signal), signal) : send;
  try {
    const timeoutMs = options.timeoutMs === undefined ? (bounded ? 15_000 : null) : options.timeoutMs;
    return timeoutMs === null ? await work(options.signal) : await withRequestTimeout(work, timeoutMs,
      options.timeoutMessage ?? (read ? t('后端响应超时，请稍后重试。') : t('操作请求超时，请刷新确认结果后再重试。')), options.signal);
  } catch (cause) {
    // A deadline, a truncated response or an invalid projection during
    // read-back cannot undo the write. Preserve explicit caller cancellation.
    const error = confirmedWrite && !options.signal?.aborted && !(cause instanceof CompletedWithoutResultError)
      ? new CompletedWithoutResultError(cause) : cause;
    if (error instanceof Error && Object.isExtensible(error)) Object.assign(error, {
      ...(error instanceof ApiRequestError ? {} : { requestId, operationId }),
      outcomeUnknown: !read && !confirmedWrite && (!(error instanceof ApiRequestError) ||
        ["OPERATION_OUTCOME_UNKNOWN", "OPERATION_IN_PROGRESS"].includes(error.code)),
    });
    throw error;
  }
}

/** A missing/expired receipt proves nothing about whether a write committed. */
export async function recoverOperationResponse(
  operationId: string, signal?: AbortSignal, whilePending?: (runId?: string) => Promise<void>,
): Promise<Response | OperationOutcome | null> {
  let failures = 0;
  for (;;) {
    let receipt: OperationStatus;
    try {
      receipt = await jsonRequest<OperationStatus>(
        'operation_status', { operationId }, { signal, timeoutMs: 2_000 });
    } catch (error) {
      // The same brief outage can affect both the stream and its receipt read.
      // Only the Planner follows pending work. Other writes still probe once.
      if (!whilePending || signal?.aborted || !isTransientReadError(error) || failures >= 2) return null;
      await waitForRetry(250 * 2 ** failures++, signal);
      continue;
    }
    failures = 0;
    if (signal?.aborted || (receipt?.operationId && receipt.operationId !== operationId)) return null;
    if (receipt?.state === 'pending' && whilePending) {
      const runId = receipt.operationId === operationId ? receipt.pendingRunId : undefined;
      await whilePending(typeof runId === 'string' && runId ? runId : undefined);
      await waitForRetry(1500, signal);
      continue;
    }
    if (receipt?.state !== 'completed') return null;
    let response = receipt.response;
    if (!response && receipt.operationId === operationId && receipt.outcome) {
      const outcome = receipt.outcome;
      if (outcome.status === 200 && !outcome.errorInfo) return outcome;
      if (outcome.status >= 400 && outcome.errorInfo) {
        response = { status: outcome.status, body: { error: outcome.errorInfo.message,
          errorInfo: outcome.errorInfo, runId: outcome.runId, planningId: outcome.planningId } };
      }
    }
    if (!response || !Number.isInteger(response.status) || response.status < 200 || response.status > 599) return null;
    try {
      return new Response(JSON.stringify(response.body), { status: response.status,
        headers: { 'Content-Type': 'application/json', 'X-Pi-N-Replayed': '1' } });
    } catch { return null; }
  }
}
