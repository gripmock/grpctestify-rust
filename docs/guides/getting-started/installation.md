# Install

Install the latest `grpctestify` release for your operating system, then check
that the executable is on your `PATH`.

## Install scripts

The Unix installer supports Linux, macOS, and FreeBSD amd64. It detects the
architecture and Linux libc, verifies the downloaded archive against
`checksums.txt`, and installs to `$HOME/.local/bin` by default:

```bash
curl -fsSLo setup.sh https://raw.githubusercontent.com/gripmock/grpctestify-rust/master/setup.sh
sh setup.sh
```

Choose another install directory with `sh setup.sh --install-dir "$HOME/bin"`.
Add the install directory to `PATH` if it is not already there.

On Windows, download and run the PowerShell installer. It supports x64 and
ARM64, verifies the archive checksum, and adds its default user install
directory to the user `PATH`:

```powershell
Invoke-WebRequest https://raw.githubusercontent.com/gripmock/grpctestify-rust/master/setup.ps1 -OutFile .\setup.ps1
Unblock-File .\setup.ps1
.\setup.ps1
```

Choose another directory with `.\setup.ps1 -InstallDir "$HOME\bin"`; pass
`-NoPathUpdate` to leave the user `PATH` unchanged.

## macOS

### Homebrew

The Homebrew cask supports Intel and Apple Silicon:

```bash
brew install --cask gripmock/tap/grpctestify
```

### Release archive

Download `grpctestify-macos-amd64.tar.gz` for Intel or
`grpctestify-macos-arm64.tar.gz` for Apple Silicon from the
[latest release](https://github.com/gripmock/grpctestify-rust/releases/latest).
Extract the archive and place `grpctestify` in a directory on your `PATH`.
The release includes `checksums.txt` for verifying downloaded assets.

## Linux

The release provides GNU/Linux archives for x86-64 and ARM64, targeting glibc
2.17 or newer. It also provides musl archives for Alpine and other musl-based
systems, plus `.deb` and `.rpm` packages for x86-64 and ARM64.

### Debian or Ubuntu

Download the `.deb` package matching your architecture from the
[latest release](https://github.com/gripmock/grpctestify-rust/releases/latest),
then install the downloaded file:

```bash
sudo apt install ./grpctestify_*.deb
```

### RPM-based distributions

Download the `.rpm` package matching your architecture from the
[latest release](https://github.com/gripmock/grpctestify-rust/releases/latest),
then install it with your distribution's package manager. For example:

```bash
sudo dnf install ./grpctestify-*.rpm
```

### Other Linux systems

For glibc-based x86-64 or ARM64 systems, download
`grpctestify-linux-amd64.tar.gz` or `grpctestify-linux-arm64.tar.gz`.
For Alpine or another musl-based system, use the matching archive with the
`-musl` suffix. Extract the archive and place `grpctestify` in a directory on
your `PATH`.

## Windows

Download and extract `grpctestify-windows-amd64.zip` for x86-64 or
`grpctestify-windows-arm64.zip` for ARM64 from the
[latest release](https://github.com/gripmock/grpctestify-rust/releases/latest).
Place `grpctestify.exe` in a directory on `PATH`.

## Install with Cargo

Cargo can install the package on supported Rust targets. It requires Rust 1.100
or newer:

```bash
cargo install grpctestify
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
