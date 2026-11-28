# Install

Install `grpctestify` v1.11.0 for your operating system, then check that the
executable is on your `PATH`.

## macOS

### Homebrew

The Homebrew cask supports Intel and Apple Silicon:

```bash
brew install --cask gripmock/tap/grpctestify
```

### Release archive

Download `grpctestify-macos-amd64.tar.gz` for Intel or
`grpctestify-macos-arm64.tar.gz` for Apple Silicon from the
[v1.11.0 release](https://github.com/gripmock/grpctestify-rust/releases/tag/v1.11.0).
Extract the archive and place `grpctestify` in a directory on your `PATH`.
The release includes `checksums.txt` for verifying downloaded assets.

## Linux

The release provides GNU/Linux x86-64 and ARM64 archives. It also provides
x86-64 `.deb` and `.rpm` packages.

### Debian or Ubuntu (x86-64)

Download `grpctestify_1.11.0_amd64.deb` from the
[v1.11.0 release](https://github.com/gripmock/grpctestify-rust/releases/tag/v1.11.0),
then install it:

```bash
sudo apt install ./grpctestify_1.11.0_amd64.deb
```

### RPM-based distributions (x86-64)

Download `grpctestify-1.11.0-1.x86_64.rpm` from the release, then install it
with your distribution's package manager. For example:

```bash
sudo dnf install ./grpctestify-1.11.0-1.x86_64.rpm
```

### Other supported Linux targets

For x86-64 or ARM64 systems, download the matching
`grpctestify-linux-amd64.tar.gz` or `grpctestify-linux-arm64.tar.gz` archive.
Extract it and place `grpctestify` in a directory on your `PATH`.

## Windows

Download and extract `grpctestify-windows-amd64.zip` for x86-64 or
`grpctestify-windows-arm64.zip` for ARM64 from the
[v1.11.0 release](https://github.com/gripmock/grpctestify-rust/releases/tag/v1.11.0).
Place `grpctestify.exe` in a directory on `PATH`.

## Install with Cargo

Cargo can install the v1.11.0 package on supported Rust targets. It requires
Rust 1.100 or newer:

```bash
cargo install grpctestify --version 1.11.0
```

## Verify

Open a new terminal if you changed `PATH`, then run:

```bash
grpctestify --version
grpctestify --help
```

If the shell reports that `grpctestify` cannot be found, confirm the install
directory is on `PATH`. If you installed from a release archive, verify that
you extracted the correct operating-system and architecture asset. The release
page's `checksums.txt` can be used to check an archive before extraction.

Continue to [your first test](first-test), or configure the
[MCP server](../features/mcp).
