import { afterEach, describe, expect, it, vi } from 'vitest';
import { act } from 'react';
import { ImportPanel } from './ImportPanel';
import { ToastProvider } from 'luvo/ui/ToastContext';
import { useStore } from '../../lib/store';
import { mount } from 'luvo/test/render';

const panel = <ToastProvider><ImportPanel /></ToastProvider>;
const settle = () => new Promise(r => setTimeout(r, 20));

describe('a grpcurl line the workbench could not read', () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it('says so in the workbench’s words, or with the status it gave', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({ ok: false, status: 502, statusText: 'Bad Gateway', json: async () => { throw new Error('no body'); } })));
    const ui = mount(panel);
    ui.type('textarea', 'grpcurl -plaintext localhost:4770 a.A/One');
    ui.click(ui.all('button').find(b => b.textContent?.trim() === 'Import')!);
    await settle();
    expect(ui.get('.assert.is-fail').textContent).toContain('The workbench could not read that command (502 Bad Gateway)');
    ui.unmount();
  });
});

describe('the command a request for an import brings along', () => {
  it('fills the box, and fills it again for the next request', () => {
    useStore.setState({ importIntent: 0, importPrefill: null });
    const ui = mount(panel);
    expect((ui.get('textarea') as HTMLTextAreaElement).value).toBe('');
    ui.type('textarea', 'curl https://x');
    act(() => { useStore.getState().requestImport('grpcurl -plaintext localhost:4770 a.A/One'); });
    expect((ui.get('textarea') as HTMLTextAreaElement).value).toBe('grpcurl -plaintext localhost:4770 a.A/One');
    ui.unmount();
  });
});

describe('request-file imports', () => {
  afterEach(() => { vi.unstubAllGlobals(); });

  it('turns each selected request into an ordered tab batch', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({
      ok: true,
      json: async () => ({
        filename: 'users.http',
        diagnostics: [],
        requests: [
          { name: 'users', kind: 'http', method: 'GET', target: '/users', headers: [], body: null, body_is_file: false, has_scripts: false },
          { name: 'create user', kind: 'http', method: 'POST', target: '/users', headers: [], body: '{"name":"{{NAME}}"}', body_is_file: false, has_scripts: false },
        ],
      }),
    })));
    const ui = mount(panel);
    const file = new File(['GET /users'], 'users.http');
    const input = ui.get('input[type="file"]') as HTMLInputElement;
    Object.defineProperty(input, 'files', { configurable: true, value: [file] });
    act(() => { input.dispatchEvent(new Event('change', { bubbles: true })); });

    await vi.waitFor(() => {
      expect(useStore.getState().tabs.slice(-2).map(tab => ({
        label: tab.label,
        endpoint: tab.endpoint,
        bodies: tab.bodies,
      }))).toEqual([
        { label: 'users', endpoint: 'GET /users', bodies: [] },
        { label: 'create user', endpoint: 'POST /users', bodies: ['{"name":"{{NAME}}"}'] },
      ]);
    });
    ui.unmount();
  });

  it('shows parser diagnostics without changing open tabs', async () => {
    vi.stubGlobal('fetch', vi.fn(async () => ({
      ok: true,
      json: async () => ({
        filename: 'broken.http',
        diagnostics: [{ line: 2, column: 1, message: 'Malformed header' }],
        requests: [],
      }),
    })));
    const before = useStore.getState().tabs;
    const ui = mount(panel);
    const input = ui.get('input[type="file"]') as HTMLInputElement;
    Object.defineProperty(input, 'files', {
      configurable: true,
      value: [new File(['GET /users'], 'broken.http')],
    });
    act(() => { input.dispatchEvent(new Event('change', { bubbles: true })); });

    await vi.waitFor(() => {
      expect(ui.get('.assert.is-fail').textContent).toContain('broken.http:2:1 Malformed header');
    });
    expect(useStore.getState().tabs).toBe(before);
    ui.unmount();
  });
});
