import { afterEach, describe, it, expect, vi } from 'vitest';
import { bytesToBase64, protoKindOf, refusalFor, uploadProto } from './proto-files';

describe('protoKindOf', () => {
  it('tells source from a compiled set, whatever the repo calls it', () => {
    expect(protoKindOf('auth.proto')).toBe('proto');
    expect(protoKindOf('schema.pb')).toBe('descriptor');
    expect(protoKindOf('schema.bin')).toBe('descriptor');
    expect(protoKindOf('schema.desc')).toBe('descriptor');
    expect(protoKindOf('SCHEMA.PROTOSET')).toBe('descriptor');
  });

  it('refuses anything else, including a bare name', () => {
    expect(protoKindOf('notes.txt')).toBeNull();
    expect(protoKindOf('proto')).toBeNull();
    expect(protoKindOf('')).toBeNull();
  });
});

describe('bytesToBase64', () => {
  it('encodes bytes text encoding would mangle', () => {
    expect(bytesToBase64(new Uint8Array([0x0a, 0x00, 0xff, 0x7f, 0x41]))).toBe('CgD/f0E=');
  });

  it('handles an empty file and one longer than a chunk', () => {
    expect(bytesToBase64(new Uint8Array([]))).toBe('');
    const big = new Uint8Array(0x8000 + 5).fill(0x41);
    expect(atob(bytesToBase64(big)).length).toBe(big.length);
  });
});

describe('refusalFor', () => {
  it('names every kind that is accepted', () => {
    const said = refusalFor('notes.txt');
    expect(said).toContain('notes.txt');
    expect(said).toContain('.proto');
    expect(said).toContain('.pb');
  });
});

describe('uploadProto', () => {
  afterEach(() => vi.unstubAllGlobals());

  it('posts a .proto file as text', async () => {
    const fetch = vi.fn().mockResolvedValue(new Response());
    vi.stubGlobal('fetch', fetch);

    await uploadProto(new File(['syntax = "proto3";'], 'schema.proto'), 'proto');

    expect(fetch).toHaveBeenCalledWith('/api/proto-upload', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ filename: 'schema.proto', content: 'syntax = "proto3";' }),
    });
  });

  it('posts a descriptor set as base64', async () => {
    const fetch = vi.fn().mockResolvedValue(new Response());
    vi.stubGlobal('fetch', fetch);

    await uploadProto(new File([new Uint8Array([0x0a, 0x00, 0xff])], 'schema.pb'), 'descriptor');

    expect(fetch).toHaveBeenCalledWith('/api/proto-upload', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ filename: 'schema.pb', encoding: 'base64', content: 'CgD/' }),
    });
  });
});
