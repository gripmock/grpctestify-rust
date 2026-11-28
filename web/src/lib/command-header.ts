export function splitHeader(raw: string): [string, string] | null {
  const at = raw.indexOf(':');
  if (at <= 0) return null;
  return [raw.slice(0, at).trim(), raw.slice(at + 1).trim()];
}
