# Playground (`grpctestify play`)

Web UI for interactive calls. Use it to explore APIs, build requests, and save them as test files for
CI — `.gctf` for gRPC, [`.httf`](reference/http-files) for HTTP, and
[`.apif`](reference/apif-files) for a chain that crosses the two. The connection chip carries the
switch: **what this calls · gRPC | HTTP**.

## Quick Start

```bash
# Current directory
grpctestify play

# Specific project
grpctestify play --dir /path/to/project
```

Opens at `http://localhost:4755`.

## `play --init`

Creates `.grpctestify/` in your project:

```text
.grpctestify/
├── settings.json          # project defaults (address, protocol, active env)
├── .env.example           # env template — share with team
├── .gitignore             # keeps *.local, history/, shares/ and reports/ out of git
├── collections/           # .gctf, .httf and .apif files — commit these
├── history/               # call log (NDJSON), one file per session
└── shares/                # request links made from the workbench, with an expiry
```

`reports/` appears beside them the first time a run is asked for one.

You add your own per-environment files next to these — `.env.staging`, `.env.prod`, etc. — and select
the active one in `settings.json`. A `.env.<name>.local` is yours alone: `init` writes none, the
`.gitignore` covers `*.local`, and the workbench puts a value there rather than in the shared file
when the shared file named the variable and left it empty.

The active environment is what `{{NAME}}` resolves from, for `grpctestify run` in CI and for a run
started in the workbench alike. `.env.<name>.local` is layered over `.env.<name>`, and a `--data` row
or a fixture's `EXTRACT` wins over both — they are the narrower answer.

## What it solves

- **grpcurl one-liners you lose** → Saved `.gctf` files in git
- **Secrets in terminal history** → `.env.*.local` gitignored
- **No env separation** → `.env.staging`, `.env.prod` with `{{VAR}}` syntax
- **"How did I call that endpoint?"** → History panel + NDJSON file
- **Manual JSON construction** → Reflect + Auto-fill from proto schema

## Three verbs, and what each one reads

- **Execute** sends what the editors hold right now, over the file's own connection where it has one.
  It makes a call; it does not check anything.
- **Run** reads the file from disk and runs it the way `grpctestify run` does — `OPTIONS`, retries,
  `ASSERTS`, `EXTRACT`, real streaming. Unsaved edits are not in it, and the workbench says so before
  running.
- **Run from the collection rail** also reads files from disk. Choose **this file**, **this folder**
  (files beside the active file), or **everything** (all files currently shown in the rail). Unsaved
  changes to those files are not included. The run menu also selects which report formats to write.

## Basic workflow

```bash
cd my-grpc-service
grpctestify play --init          # create .grpctestify/
grpctestify play                 # start UI
# → call APIs, save requests as .gctf
# → .gctf files land in .grpctestify/collections/
git add .grpctestify/
git commit -m "add endpoint tests"
# → CI runs: grpctestify .grpctestify/collections/
```

## Import a request file

From the playground's Import panel, select a `.http` or `.rest` file, or drop one into the window.
Each supported request becomes an editable, unsaved tab in source order; named requests keep their
names. `{{NAME}}` placeholders remain intact and use the active playground environment when the call
runs.

Pre-request and response scripts are never executed; the workbench warns that they were left inert.
File-backed request bodies are not read from disk and are reported as not imported. Parse errors show
their source line and column. Repeated header names are rejected because a playground call can hold
only one value per header. The playground holds at most 50 tabs, and an import that would exceed that
limit is rejected without changing the tabs already open.

## Reports

A collection run writes the formats picked in the run menu into `.grpctestify/reports/<run id>/` —
one folder per run, with the last 20 kept. The workbench offers report files for download while they
remain there. Allure results are a directory; the workbench gives its path for `allure serve`.
`grpctestify run --log-format` writes the same report formats from the command line.

## History

The History panel separates calls held in this browser from the project history recorded by the
workbench. Browser history stays in that browser's storage; clearing it does not delete project
history. In project mode, calls are also appended to `.grpctestify/history/` as one NDJSON file per
session. Project history is shared with other workbench sessions for that project, and sensitive
credential header values are redacted there.

## Sharing a request

A share writes the request to `.grpctestify/shares/` on the machine running the workbench and hands
back a link to it. Anyone who can reach that server and has the link can read it, until it expires —
7 days by default, 30 at most. On a workbench bound to a network address (see
[On the network](#on-the-network)) the reader needs its token as well: the link alone opens the page
and nothing in it. Credentials are left out unless they are ticked in the dialog, and the
names of what was left out travel so the other side knows what to supply.

## On the network

By default the workbench binds to loopback and is a local tool: no token, and requests whose `Host`
header is not a loopback name are rejected, so a page on another site cannot reach it through your
own DNS.

`--host 0.0.0.0` (or another non-loopback address) exposes the workbench on the network. Anyone
with its token can use the project features available through the UI and API, including its
collections, environment values, and outbound calls. In that mode, API requests require a bearer
token:

```bash
GRPCTESTIFY_PLAY_TOKEN=$(openssl rand -hex 16) grpctestify play --host 0.0.0.0
```

Without `GRPCTESTIFY_PLAY_TOKEN` it generates one at startup and prints it as part of the link:

```text
🎨 grpctestify play v1.11.0
   ➜  http://0.0.0.0:4755/?token=16e551d9-19a2-46a7-a612-5e19f55457ce
   set GRPCTESTIFY_PLAY_TOKEN to keep one across restarts
```

Open that link once: the page keeps the token for the browser session, sends it as
`Authorization: Bearer …` on every request, and takes it back out of the address bar so it is not
left in a bookmark or a screenshot. API calls send it in the authorization header; a run's event
stream cannot carry a header, so its URL carries `?token=…` instead. The server accepts either.

The token protects API requests; the page and its static assets are not a substitute for access
control. The connection is plain HTTP, so use the workbench only on a trusted network or behind a
proxy that terminates TLS. Treat the token as a credential.
