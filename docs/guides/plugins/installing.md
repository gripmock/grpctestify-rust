# Installing and Managing Plugins

Install a reviewed official plugin by its short catalogue name, or install a third-party `.rhai` plugin from
an explicit Git source. Git fetching is built in; no external `git` executable is used.

```bash
grpctestify plugins update                                 # refresh official catalogue
grpctestify plugins search json
grpctestify plugins info json-key
grpctestify plugins install json-key                       # official, project-local
grpctestify plugins install -g json-key                    # official, user-global
grpctestify plugins install github.com/owner/repo          # explicit third-party source
```

The first official install downloads the catalogue if no local copy exists. `search` and `info` use the local
copy; run `plugins update` to refresh it. The cache is stored under the user grpctestify state directory
(`~/.grpctestify/plugins/catalog.yaml`, or the directory selected by `GRPCTESTIFY_HOME`).

## Source syntax

```text
host/owner/repo[/subpath][@spec]
```

- `https://` prefix and a trailing `.git` are both accepted and stripped.
- `/subpath` points at a directory inside the repo if the `.rhai` files aren't at the root (non-recursive —
  only files directly in that directory are picked up, same as the hand-authored convention directories).
- `@spec` selects a version — see below.

```bash
grpctestify plugins install gitlab.com/owner/repo@v1.2.0
grpctestify plugins install github.com/owner/repo/plugins-dir@main
```

## `@spec` resolution

| Form | Meaning |
| --- | --- |
| (omitted) | The highest `vX.Y.Z`/`X.Y.Z` tag, or the default branch if the repo has no such tags |
| `@v1.2.3`, `@main`, `@abc1234` | **Exact literal ref** — matched as-is, never range-interpreted |
| `@^1.2.0`, `@~1.2.0`, `@>=1.0.0` | A semver range, matched against tag names |

A bare version like `@v1.2.3` is **exact**, not a caret range — this follows Cargo's git-dependency
`tag = "..."` behavior, not npm's bare-version-means-caret default. There's no registry here to make
"usually safe" a reasonable assumption, so reproducibility wins: what you pin is exactly what you get.

## What gets installed

Files land under `<plugins-dir>/installed/<host>/<owner>/<repo>/`, kept apart from hand-authored scripts
directly under `<plugins-dir>`. A hand-authored plugin always wins over an installed one of the same name
in the same tier.

A lockfile (`plugins.lock.yaml`, next to `plugins/`) records the requested spec, the resolved tag (if any),
the resolved commit, origin, and a SHA-256 per file. A checksum detects local drift or content that differs
from the catalogue; it is **not** a signature and does not authenticate the publisher. Official status means
the entry was included in the reviewed catalogue, not that cryptographic publisher verification occurred.
For third-party sources, the explicit install command is the client's choice to fetch that source.

Every install and changed upgrade prints the source, resolved commit, version (if any), and full file list.
Once installed, a script runs inside the same Rhai sandbox as a hand-authored plugin (no `eval`, `import`,
network, or filesystem access; operation and size limits). The ordinary one-time script trust confirmation
still applies before execution — see [Trusting a script](custom-scripts#trusting-a-script).

Catalogue search/info work from the cache; listing and removing installed plugins do not require network
access. Installing or upgrading still fetches the plugin source.

## Optional repo-side manifest

A repo can drop a `grpctestify-plugin.yaml` in the installed directory (or `/subpath`) to add a bit of
metadata — entirely optional, nothing breaks without it:

```yaml
description: Validates ISO 8601 date strings
grpctestify: ">=1.8"
files:
  - date_check.rhai
  - helpers/shared.rhai
```

- `description` — shown after install/update and in `plugins list`.
- `grpctestify` — a compat range (same `semver::VersionReq` syntax as `@spec` ranges) checked against the
  running `grpctestify` version. Informational only — a mismatch prints a warning, it never blocks the install.
- `files` — an explicit list of `.rhai` files to install (paths relative to the repo root, or to `/subpath`
  if one was given), overriding the default same-directory-only scan. Lets a repo point at nested files, or
  exclude ones (tests, examples) that shouldn't ship. Every listed path must exist and end in `.rhai`, or the
  install fails with a clear error — same trust posture as any other install-time check here.

There's deliberately no `version:` field — the git tag (or commit, for an untagged ref) already is the
version, same reasoning as `@spec` resolution above. A `grpctestify-plugin.yaml` that fails to parse is
treated as if it were absent (a warning is printed, install falls back to the default scan) — a mistake
in someone else's optional manifest shouldn't block your install.

## Managing installed plugins

```bash
grpctestify plugins list [--all]            # --all shows both tiers
grpctestify plugins upgrade [name] [-g]     # omit name to upgrade every plugin in the selected tier
grpctestify plugins remove <name> [-g]      # official short name or source key from `list`
```

`plugins update` refreshes only the catalogue. The previous behavior of `plugins update [name] [-g]` moved
to `plugins upgrade [name] [-g]`; update scripts and shell aliases accordingly. Official upgrades use the
current cached catalogue entry and verify its pinned commit and file hashes. Third-party upgrades follow the
requested source/ref recorded in the lockfile. An unchanged commit is left untouched. If the catalogue is
unavailable, `plugins update` keeps the last valid cache; official upgrades require a cache, while removal
and listing remain local operations.

## Official catalogue format

The reviewed catalogue lives in `github.com/gripmock/grpctestify-plugins/catalog.yaml`. Each entry pins a
GitHub repository in the `gripmock` organization, a tag/ref, the full commit, and the SHA-256 of every Rhai
file:

```yaml
schema_version: 1
plugins:
  - name: json-key
    description: Extract a value from a JSON object
    repository: github.com/gripmock/json-key
    subpath: plugins
    version: v1.2.3
    commit: 0123456789abcdef0123456789abcdef01234567
    files:
      - path: json_key.rhai
        sha256: e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855
```

`subpath` is optional; `files` must be non-empty and paths must be relative `.rhai` files. SHA-256 detects
content that differs from this catalogue entry; without signatures, it does not cryptographically
authenticate the catalogue or publisher.

## Related

- [Plugin System overview](index)
- [Custom assertion plugins](custom-scripts)
- [Reporter plugins](reporters)
