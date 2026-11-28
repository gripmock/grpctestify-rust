import { describe, expect, it } from 'vitest';
import { splitHeader } from './command-header';

describe('splitHeader', () => {
  it('splits at the first colon and trims both sides', () => {
    expect(splitHeader(' Authorization : Bearer: token ')).toEqual(['Authorization', 'Bearer: token']);
  });

  it('rejects a missing colon and preserves an empty trimmed name', () => {
    expect(splitHeader('authorization')).toBeNull();
    expect(splitHeader(' : value')).toEqual(['', 'value']);
  });
});
