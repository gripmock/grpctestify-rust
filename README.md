# gRPC Testify (Rust)

<img align="right" width="150" height="150"
  src="https://github.com/user-attachments/assets/d331a8db-4f4c-4296-950c-86b91ea5540a"
  alt="gRPC Testify logo">

[![Coverage Status](https://coveralls.io/repos/github/gripmock/grpctestify-rust/badge.svg?branch=master)](https://coveralls.io/github/gripmock/grpctestify-rust?branch=master)
[![Release](https://img.shields.io/github/v/release/gripmock/grpctestify-rust?logo=github)](https://github.com/gripmock/grpctestify-rust/releases/latest)
[![Documentation](https://img.shields.io/badge/Docs-VitePress-646CFF?logo=vitepress)](https://gripmock.github.io/grpctestify-rust/)
[![License: MIT](https://img.shields.io/badge/License-MIT-yellow.svg)](https://opensource.org/licenses/MIT)

`grpctestify` v1.11.0 runs repeatable API tests against a running gRPC service.
Tests are plain-text `.gctf` files that describe requests and expected
responses, errors, or assertions. The same files run locally and in CI.

Use it when you need to verify service behavior through real gRPC calls. It is
not a unit-test framework and does not start the service under test.

## Why use grpctestify for gRPC tests?

- Keep requests and expectations in reviewable test files instead of writing
  one-off client code for each case.
- Check unary and streaming RPCs, response fields, metadata, and expected gRPC
  errors.
- Validate test files before sending requests, then run them against a service
  you control.

## Quick start

1. [Install grpctestify](docs/guides/getting-started/installation.md).
2. Start the gRPC service the test will call.
3. Validate and run a test:

   ```bash
   grpctestify check path/to/test.gctf
   grpctestify run path/to/test.gctf
   ```

The test file contains the endpoint, request, and expected behavior. Follow
[Your First Test](docs/guides/getting-started/first-test.md) for a runnable
example with a local test server.

## Supported test files

- `.gctf` — gRPC requests, expected responses or errors, and assertions
- `.httf` — HTTP requests and checks
- `.apif` — workflows that combine gRPC and HTTP
- `.http` and `.rest` — a documented subset of HTTP Client CLI request files

See the [scenario guide](docs/guides/scenarios/index.md) to choose a format.

## Documentation

- [Installation](docs/guides/getting-started/installation.md)
- [Your First Test](docs/guides/getting-started/first-test.md)
- [Why grpctestify](docs/guides/why.md)
- [Test-file formats and scenarios](docs/guides/scenarios/index.md)
- [Full documentation site](https://gripmock.github.io/grpctestify-rust/)

## Contributing

Report issues or open pull requests on
[GitHub](https://github.com/gripmock/grpctestify-rust/issues).

For playground changes, run its checks and rebuild the Rust binary:

```bash
cd web
npm ci
npm run check
npm run build
cd ..
cargo build
```

The binary embeds `web/dist`, including in debug builds. Rebuild it after
changing the frontend; it does not load the frontend from a development server.

## License

[MIT](LICENSE)
