import { describe, expect, it } from 'vitest'
import { readdirSync, statSync } from 'node:fs'
import { resolve } from 'node:path'
import registry from './monaco-language-registry.json'
import { bodyLanguage } from './format'
import { ensureGctfLanguage } from './gctf-language'

const builtInLanguages = ['gctf', 'json', 'plaintext']
const grammarDirectory = resolve('node_modules/monaco-editor/esm/vs/languages/definitions')

describe('Monaco language registry', () => {
  it('keeps every editor language backed by a grammar or a built-in registration', () => {
    const coveredLanguages = new Set([...registry.grammarIds, ...builtInLanguages])
    expect(registry.editorLanguageIds.filter(id => !coveredLanguages.has(id))).toEqual([])
    expect(registry.grammarIds.filter(id => !registry.editorLanguageIds.includes(id))).toEqual([])
    const bodyLanguages = [
      bodyLanguage({ 'content-type': 'text/html' }, false),
      bodyLanguage({ 'content-type': 'application/xml' }, false),
      bodyLanguage({ 'content-type': 'text/css' }, false),
      bodyLanguage({ 'content-type': 'application/javascript' }, false),
      bodyLanguage({ 'content-type': 'application/json' }, false),
      bodyLanguage({}, true),
      bodyLanguage({}, false),
    ]
    expect(bodyLanguages.every(id => registry.editorLanguageIds.includes(id))).toBe(true)
  })

  it('keeps registered grammars available and excludes every other grammar', () => {
    const availableGrammars = readdirSync(grammarDirectory)
      .filter(name => statSync(resolve(grammarDirectory, name)).isDirectory())
    const missing = registry.grammarIds.filter(id => !availableGrammars.includes(id))
    const stubbed = availableGrammars.filter(id => !registry.grammarIds.includes(id))

    expect(missing).toEqual([])
    expect(stubbed.filter(id => registry.editorLanguageIds.includes(id))).toEqual([])
  })

  it('registers the custom syntax used by scenario and assertion files', () => {
    const registered: string[] = []
    let tokenizer: { tokenizer: { root: [RegExp, string][] } } | undefined
    const monaco = {
      languages: {
        getLanguages: () => [],
        register: ({ id }: { id: string }) => registered.push(id),
        setMonarchTokensProvider: (_id: string, value: typeof tokenizer) => { tokenizer = value },
        registerCompletionItemProvider: () => undefined,
        registerHoverProvider: () => undefined,
      },
    }

    ensureGctfLanguage(monaco)

    expect(registered).toEqual(['gctf'])
    expect(tokenizer?.tokenizer.root.some(([pattern, token]) => pattern.test('--- ASSERT ---') && token === 'keyword')).toBe(true)
    expect(tokenizer?.tokenizer.root.some(([pattern, token]) => pattern.test('{{account.id}}') && token === 'variable')).toBe(true)
    expect(tokenizer?.tokenizer.root.some(([pattern, token]) => pattern.test('@orders.Get') && token === 'function')).toBe(true)
  })
})
