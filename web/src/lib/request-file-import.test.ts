import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  importRequestFile,
  mapRequestFileImport,
  type ImportedRequestFile,
} from './request-file-import';

describe('request-file imports', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('maps ordered HTTP and gRPC requests into editable tabs without resolving placeholders', () => {
    const imported = mapRequestFileImport({
      filename: 'requests.http',
      diagnostics: [],
      requests: [
        {
          name: 'list users',
          kind: 'http',
          method: 'GET',
          target: '{{API}}/users',
          headers: [{ name: 'Authorization', value: 'Bearer {{TOKEN}}' }],
          body: null,
          body_is_file: false,
          has_scripts: false,
        },
        {
          name: 'greet',
          kind: 'grpc',
          method: null,
          target: '{{GRPC_ADDRESS}}/example.Greeter/SayHello',
          headers: [{ name: 'x-token', value: '{{TOKEN}}' }],
          body: '{"name":"{{NAME}}"}',
          body_is_file: false,
          has_scripts: true,
        },
        {
          name: 'empty message',
          kind: 'grpc',
          method: null,
          target: 'example.Greeter/Empty',
          headers: [],
          body: null,
          body_is_file: false,
          has_scripts: false,
        },
      ],
    });

    expect(imported.tabs).toEqual([
      {
        label: 'list users',
        endpoint: 'GET {{API}}/users',
        headers: { Authorization: 'Bearer {{TOKEN}}' },
        bodies: [],
      },
      {
        label: 'greet',
        endpoint: '{{GRPC_ADDRESS}}/example.Greeter/SayHello',
        headers: { 'x-token': '{{TOKEN}}' },
        bodies: ['{"name":"{{NAME}}"}'],
      },
      {
        label: 'empty message',
        endpoint: 'example.Greeter/Empty',
        headers: {},
        bodies: ['{}'],
      },
    ]);
    expect(imported.warnings).toEqual(['greet: embedded scripts are not run']);
  });

  it('warns when a request body refers to a file instead of reading that path', () => {
    const imported = mapRequestFileImport({
      filename: 'requests.http',
      diagnostics: [],
      requests: [{
        name: null,
        kind: 'http',
        method: 'POST',
        target: '/users',
        headers: [],
        body: 'payload.json',
        body_is_file: true,
        has_scripts: false,
      }],
    });

    expect(imported.tabs[0]).toMatchObject({
      label: 'requests.http 1',
      endpoint: 'POST /users',
      bodies: [],
    });
    expect(imported.warnings).toEqual([
      'requests.http 1: file-backed request body was not imported',
    ]);
  });

  it('skips unsupported request kinds instead of importing them as gRPC tabs', () => {
    const imported = mapRequestFileImport(JSON.parse(JSON.stringify({
      filename: 'requests.http',
      diagnostics: [],
      requests: [
        {
          name: 'subscription',
          kind: 'websocket',
          method: null,
          target: 'wss://example.test/events',
          headers: [],
          body: null,
          body_is_file: false,
          has_scripts: false,
        },
        {
          name: 'query',
          kind: 'graphql',
          method: 'POST',
          target: 'https://example.test/graphql',
          headers: [],
          body: '{"query":"{ users { id } }"}',
          body_is_file: false,
          has_scripts: false,
        },
        {
          name: 'list users',
          kind: 'http',
          method: 'GET',
          target: 'https://example.test/users',
          headers: [],
          body: null,
          body_is_file: false,
          has_scripts: false,
        },
      ],
    })) as ImportedRequestFile);

    expect(imported.tabs).toEqual([{
      label: 'list users',
      endpoint: 'GET https://example.test/users',
      headers: {},
      bodies: [],
    }]);
    expect(imported.warnings).toEqual([
      'subscription: websocket requests are not supported in playground tabs',
      'query: graphql requests are not supported in playground tabs',
    ]);
  });

  it('explains unsupported kinds when no request can be imported', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValue({
      ok: true,
      json: async () => ({
        filename: 'requests.http',
        diagnostics: [],
        requests: [{
          name: 'subscription',
          kind: 'websocket',
          method: null,
          target: 'wss://example.test/events',
          headers: [],
          body: null,
          body_is_file: false,
          has_scripts: false,
        }],
      }),
    }));

    await expect(importRequestFile({
      name: 'requests.http',
      text: async () => '',
    })).rejects.toThrow('subscription: websocket requests are not supported in playground tabs');
  });

  it('rejects repeated header names the playground cannot represent without losing values', () => {
    expect(() => mapRequestFileImport({
      filename: 'requests.http',
      diagnostics: [],
      requests: [{
        name: null,
        kind: 'http',
        method: 'GET',
        target: '/users',
        headers: [
          { name: 'X-Token', value: 'first' },
          { name: 'x-token', value: 'second' },
        ],
        body: null,
        body_is_file: false,
        has_scripts: false,
      }],
    })).toThrow('requests.http 1: repeated header "x-token" cannot be represented in a playground tab');
  });
});
