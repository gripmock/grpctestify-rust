import { defineConfig } from 'vitepress'

export default defineConfig({
  title: 'gRPC Testify',
  description: 'Write and run repeatable gRPC integration tests with grpctestify.',
  ignoreDeadLinks: false,

  base: '/grpctestify-rust/',
  
  head: [
    ['link', { rel: 'icon', type: 'image/svg+xml', href: '/grpctestify-rust/icon.svg' }],
    ['meta', { name: 'theme-color', content: '#667eea' }],
    ['meta', { property: 'og:type', content: 'website' }],
    ['meta', { property: 'og:site_name', content: 'gRPC Testify' }]
  ],

  themeConfig: {
    logo: {
      light: '/icon.svg',
      dark: '/icon.svg'
    },

    siteTitle: 'gRPC Testify',

    nav: [
      { text: 'Home', link: '/' },
      { text: 'Overview', link: '/guides/why' },
      { text: 'Guides', link: '/guides/' },
      { text: 'Install', link: '/guides/getting-started/installation' },
      { text: 'Start', link: '/guides/getting-started/first-test' },
      { text: 'Scenarios', link: '/guides/scenarios/' },
      { text: 'Reference', link: '/guides/reference/api/' }
    ],

    sidebar: {
      '/guides/': [
        {
          text: 'Overview',
          items: [
            { text: 'Guides', link: '/guides/' },
            { text: 'Why grpctestify', link: '/guides/why' },
            { text: 'Choose a scenario', link: '/guides/scenarios/' }
          ]
        },
        {
          text: 'Install and start',
          items: [
            { text: 'Installation', link: '/guides/getting-started/installation' },
            { text: 'First Test', link: '/guides/getting-started/first-test' },
            { text: 'Basic Concepts', link: '/guides/getting-started/basic-concepts' }
          ]
        },
        {
          text: 'Scenario guides',
          items: [
            { text: 'Scenario selection', link: '/guides/scenarios/' },
            { text: 'Scenario cookbook', link: '/guides/scenarios/cookbook' },
            { text: 'Streaming', link: '/guides/features/streaming' },
            { text: 'TLS and mTLS', link: '/guides/features/tls' },
            { text: 'HTTP files (.httf)', link: '/guides/reference/http-files' },
            { text: 'Mixed files (.apif)', link: '/guides/reference/apif-files' }
          ]
        },
        {
          text: 'Feature how-tos',
          items: [
            { text: 'Playground', link: '/guides/playground' },
            { text: 'Data sources', link: '/guides/bench-sources' },
            { text: 'Benchmark tuning', link: '/guides/bench-tuning' },
            { text: 'Query', link: '/guides/query' },
            { text: 'Indexes', link: '/guides/features/indexes' },
            { text: 'Failure replay', link: '/guides/features/failure-replay' },
            { text: 'Mutation testing', link: '/guides/features/mutation-testing' },
            { text: 'MCP', link: '/guides/features/mcp' },
            { text: 'LSP', link: '/guides/features/lsp' },
            { text: 'Plugin system', link: '/guides/plugins/' },
            { text: 'Custom scripts', link: '/guides/plugins/custom-scripts' },
            { text: 'Installing plugins', link: '/guides/plugins/installing' },
            { text: 'Reporter plugins', link: '/guides/plugins/reporters' },
            { text: 'Script standard library', link: '/guides/plugins/stdlib' },
            { text: 'Troubleshooting', link: '/guides/troubleshooting' }
          ]
        },
        {
          text: 'Reference',
          items: [
            { text: 'API reference', link: '/guides/reference/api/' },
            { text: 'Test files', link: '/guides/reference/api/test-files' },
            { text: 'Assertions', link: '/guides/reference/api/assertions' },
            { text: 'Command Line', link: '/guides/reference/api/command-line' },
            { text: 'Output Forms', link: '/guides/reference/api/output-forms' },
            { text: 'Report Formats', link: '/guides/reference/api/report-formats' },
            { text: 'Coverage', link: '/guides/reference/api/coverage' },
            { text: 'HTTP request files', link: '/guides/reference/http-files' },
            {
              text: 'HTTP Client CLI compatibility',
              link: '/guides/reference/http-client-cli-compatibility'
            },
            { text: 'Mixed files (.apif)', link: '/guides/reference/apif-files' },
            { text: 'Section reference', link: '/guides/reference/sections/' },
            { text: 'META', link: '/guides/reference/sections/meta' },
            { text: 'ADDRESS', link: '/guides/reference/sections/address' },
            { text: 'ENDPOINT', link: '/guides/reference/sections/endpoint' },
            { text: 'REQUEST', link: '/guides/reference/sections/request' },
            { text: 'RESPONSE', link: '/guides/reference/sections/response' },
            { text: 'ERROR', link: '/guides/reference/sections/error' },
            { text: 'ASSERTS', link: '/guides/reference/sections/asserts' },
            { text: 'EXTRACT', link: '/guides/reference/sections/extract' },
            { text: 'REQUEST_HEADERS', link: '/guides/reference/sections/request-headers' },
            { text: 'TLS', link: '/guides/reference/sections/tls' },
            { text: 'PROTO', link: '/guides/reference/sections/proto' },
            { text: 'OPTIONS', link: '/guides/reference/sections/options' },
            { text: 'BENCH', link: '/guides/reference/sections/bench' },
            { text: 'DATASET', link: '/guides/reference/sections/dataset' },
            { text: 'Attributes', link: '/guides/reference/sections/attributes' }
          ]
        }
      ]
    },

    socialLinks: [
      { icon: 'github', link: 'https://github.com/gripmock/grpctestify-rust' },
    ],

    footer: {
      message: 'Released under the MIT License.',
      copyright: 'Copyright © 2025 gRPC Testify Contributors'
    },

    search: {
      provider: 'local',
      options: {
        locales: {
          root: {
            translations: {
              button: {
                buttonText: 'Search documentation...',
                buttonAriaLabel: 'Search documentation'
              },
              modal: {
                noResultsText: 'No results for',
                resetButtonTitle: 'Clear search',
                footer: {
                  selectText: 'to select',
                  navigateText: 'to navigate',
                  closeText: 'to close'
                }
              }
            }
          }
        }
      }
    },

    editLink: {
      pattern: 'https://github.com/gripmock/grpctestify-rust/edit/master/docs/:path',
      text: 'Edit this page on GitHub'
    },

    lastUpdated: {
      text: 'Last updated',
      formatOptions: {
        dateStyle: 'full',
        timeStyle: 'medium'
      }
    },

    docFooter: {
      prev: 'Previous page',
      next: 'Next page'
    },

    outline: {
      level: [2, 3],
      label: 'On this page'
    },

    aside: true,

    main: {
      padding: 'var(--vp-layout-top-height, 0px) 0 0 0'
    }
  },

  markdown: {
    theme: {
      light: 'github-light',
      dark: 'github-dark'
    },
    lineNumbers: true,
    languageAlias: {
      rhai: 'plaintext',
      apif: 'plaintext',
      httf: 'plaintext'
    },
    config: (md) => {
      const defaultFence = md.renderer.rules.fence
      md.renderer.rules.fence = (tokens, idx, options, env, slf) => {
        const token = tokens[idx]
        if (token && typeof token.info === 'string') {
          const info = token.info.trim()
          if (info.startsWith('gctf')) {
            token.info = info.replace(/^gctf\b/, 'php')
          }
        }
        return defaultFence
          ? defaultFence(tokens, idx, options, env, slf)
          : slf.renderToken(tokens, idx, options)
      }

      const defaultCodeInline = md.renderer.rules.code_inline
      md.renderer.rules.code_inline = (tokens, idx, options, env, slf) => {
        const token = tokens[idx]
        token.attrSet('v-pre', '')
        return defaultCodeInline
          ? defaultCodeInline(tokens, idx, options, env, slf)
          : slf.renderToken(tokens, idx, options)
      }
    }
  },

  vite: {
    css: {
      preprocessorOptions: {
        scss: {
          additionalData: `@import "./styles/variables.scss";`
        }
      }
    }
  }
})
