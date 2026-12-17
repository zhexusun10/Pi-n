import { jsonRequest } from './apiClient';

export interface AcpSettings {
  enabled: boolean;
  trustProject: boolean;
  maxWorkers: number;
  idleMinutes: number;
}

export interface AcpView {
  settings: AcpSettings;
  stats: { connections: number; workers: number; busy: number; rss: number };
  config: { providerInstances: { 'pi-n': {
    displayName: string;
    accentColor: string;
    config: { commandPath: string; commandArgs: string[] };
  } } };
}

export type T3SetupResult =
  | { status: 'added' | 'exists' | 'disabled'; instanceId: string }
  | { status: 'acp_off' | 'missing' | 'invalid' | 'conflict' | 'changed' | 'failed' };

export function addToT3() {
  return jsonRequest<T3SetupResult>('provider_auth', { version: 1, operation: 'add_to_t3' });
}

export function readAcpSettings(signal?: AbortSignal) {
  return jsonRequest<AcpView>('provider_auth', { version: 1, operation: 'acp_settings' }, { signal });
}

export function changeAcpSettings(change: Partial<AcpSettings>) {
  return jsonRequest<AcpView>('provider_auth', { version: 1, operation: 'configure_acp', change }, {
    revalidateReplay: (_, signal) => readAcpSettings(signal),
  });
}
