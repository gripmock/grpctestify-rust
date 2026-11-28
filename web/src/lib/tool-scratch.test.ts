import { describe, it, expect } from 'vitest';
import { keep, keptValue } from './tool-scratch';

describe('what the drawer keeps', () => {
  it('answers with what was kept, not with the initial value again', () => {
    expect(keptValue('test.expr', () => '.')).toBe('.');
    keep('test.expr', '.items | length');
    expect(keptValue('test.expr', () => '.')).toBe('.items | length');
  });

  it('keeps a value that is falsey, rather than seeding over it', () => {
    keep('test.flags', '');
    expect(keptValue('test.flags', () => 'i')).toBe('');
  });

  it('keeps one key apart from another', () => {
    keep('test.left', '.a');
    keep('test.right', 'tok-');
    expect(keptValue('test.left', () => '')).toBe('.a');
    expect(keptValue('test.right', () => '')).toBe('tok-');
  });
});
