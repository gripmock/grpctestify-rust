# Why grpctestify

grpctestify began as a small shell runner for tests written in a plain-text
format.

As the format and runner grew, the project moved to Rust. The format stayed
plain text: each test remains a file that can be read, reviewed, and run again.

## Why the format works

Each `.gctf` file keeps the endpoint, request, and expected behavior together.
The test is readable in code review and can be run again locally or in CI
without rewriting a client for every case. grpctestify sends requests to a
service that is already running; it does not replace unit tests or start the
service.

Use it to check service behavior through gRPC or HTTP calls, including
streaming RPCs, response fields, metadata, and expected errors. Start with
[your first test](getting-started/first-test) or choose a format in the
[scenario guide](scenarios/).
