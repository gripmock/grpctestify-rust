import type { Tab } from './types';
import { MAX_TABS, useStore } from './store';

export interface ImportedRequestFile {
  filename: string;
  diagnostics: { line: number; column: number; message: string }[];
  requests: {
    name: string | null;
    kind: 'http' | 'grpc' | 'graphql' | 'websocket';
    method: string | null;
    target: string;
    headers: { name: string; value: string }[];
    body: string | null;
    body_is_file: boolean;
    has_scripts: boolean;
  }[];
}

export type ImportedRequestTab = Pick<Tab, 'label' | 'endpoint' | 'headers' | 'bodies'>;

export function isRequestFileName(name: string): boolean {
  return /\.(http|rest)$/i.test(name);
}

export function mapRequestFileImport(file: ImportedRequestFile): {
  tabs: ImportedRequestTab[];
  warnings: string[];
} {
  const warnings: string[] = [];
  const tabs = file.requests.flatMap((request, index) => {
    const label = request.name?.trim() || `${file.filename} ${index + 1}`;
    if (request.kind !== 'http' && request.kind !== 'grpc') {
      warnings.push(`${label}: ${request.kind} requests are not supported in playground tabs`);
      return [];
    }

    const headerNames = new Set<string>();
    for (const { name } of request.headers) {
      const normalized = name.toLowerCase();
      if (headerNames.has(normalized)) {
        throw new Error(`${label}: repeated header "${normalized}" cannot be represented in a playground tab`);
      }
      headerNames.add(normalized);
    }
    if (request.body_is_file) warnings.push(`${label}: file-backed request body was not imported`);
    if (request.has_scripts) warnings.push(`${label}: embedded scripts are not run`);

    return [{
      label,
      endpoint: request.kind === 'http' && request.method
        ? `${request.method} ${request.target}`
        : request.target,
      headers: Object.fromEntries(request.headers.map(({ name, value }) => [name, value])),
      bodies: request.body !== null && !request.body_is_file
        ? [request.body]
        : request.kind === 'grpc' && !request.body_is_file ? ['{}'] : [],
    }];
  });
  return { tabs, warnings };
}

export async function importRequestFile(file: Pick<File, 'name' | 'text'>): Promise<{
  count: number;
  warnings: string[];
}> {
  if (!isRequestFileName(file.name)) {
    throw new Error('Choose a .http or .rest request file');
  }
  const source = await file.text();
  const response = await fetch('/api/import-request-file', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ filename: file.name, source }),
  });
  const imported = await response.json() as ImportedRequestFile & { error?: string };
  if (!response.ok || imported.error) {
    throw new Error(imported.error || `The workbench could not read ${file.name} (${response.status})`);
  }
  if (imported.diagnostics.length > 0) {
    throw new Error(imported.diagnostics
      .map(diagnostic => `${file.name}:${diagnostic.line}:${diagnostic.column} ${diagnostic.message}`)
      .join('\n'));
  }

  const mapped = mapRequestFileImport(imported);
  if (mapped.tabs.length === 0) {
    throw new Error(mapped.warnings.length > 0
      ? mapped.warnings.join('\n')
      : `${file.name}: no supported requests found`);
  }
  const available = MAX_TABS - useStore.getState().tabs.length;
  if (!useStore.getState().addTabs(mapped.tabs)) {
    throw new Error(`Cannot import ${mapped.tabs.length} requests: ${available} tab slots available (50-tab limit)`);
  }
  return { count: mapped.tabs.length, warnings: mapped.warnings };
}
