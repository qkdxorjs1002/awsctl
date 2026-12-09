# awsctl

**Find your AWS CLI profiles. Check authentication. Manage local settings.**

awsctl brings profile search, authentication status, and profile editing into one terminal interface.

![awsctl terminal interface with example profiles](docs/assets/awsctl-overview-en.png)

*Example screen rendered with synthetic profiles. It shows no real user session or accounts.*

**English** · [한국어](README.ko.md)

[![Release](https://img.shields.io/github/v/release/qkdxorjs1002/awsctl)](https://github.com/qkdxorjs1002/awsctl/releases) [![CI](https://github.com/qkdxorjs1002/awsctl/actions/workflows/ci.yml/badge.svg)](https://github.com/qkdxorjs1002/awsctl/actions/workflows/ci.yml) [![Platform: macOS Apple Silicon](https://img.shields.io/badge/platform-macOS%20Apple%20Silicon-blue)](docs/getting-started/installation.md)

[Quick start](#quick-start) · [Installation](#installation) · [Documentation](docs/README.md)

## Why awsctl?

- **Find the right profile.** Search by profile name or AWS account ID and inspect the selected profile.
- **Check authentication.** Sign in with SSO or Console login, check STS identity, and refresh one profile or the full list.
- **Manage local settings.** Add and edit profiles, and review each deletion in a confirmation dialog. [Profile management](docs/guides/profiles.md) explains config backups and credentials removal without a backup.
- **See status while you work.** Cached results appear first, with background checks and visible progress.
- **Connect to EC2.** Open an SSM or SSH shell in the current terminal or manage background port forwarding. [EC2 access](docs/guides/ec2-access.md)

<a id="설치"></a>

## Installation

The current release targets **macOS Apple Silicon (arm64)**. Install with Homebrew:

```sh
brew install qkdxorjs1002/tap/awsctl
awsctl --version
```

Authentication and STS checks require AWS CLI v2 on `PATH`. Console login requires v2.32.0 or newer. See [installation](docs/getting-started/installation.md) for prerequisites, formula trust, and updates.

<a id="사용"></a>

## Quick start

```sh
awsctl
```

1. Press `/` to search by name or account ID, then `Enter` to return to the list.
2. Select a profile with `↑` / `↓`. Press `Enter` to sign in for SSO or Console profiles, or check STS identity for other types.
3. Press `r` to refresh the selected profile, `R` to refresh all profiles, or `q` to quit.

The interface automatically selects English or Korean from your macOS preferred languages. Search and editing accept ASCII characters. Selecting a row applies actions to that profile; it does not set your shell's `AWS_PROFILE`. See the [quick start](docs/getting-started/quickstart.md) for all shortcuts and the first authentication flow.

## Documentation

Start at the [documentation home](docs/README.md), or go directly to:

- [Profile settings](docs/guides/profiles.md) — files, editing, backups, and deletion.
- [Authentication and status](docs/guides/authentication-status.md) — sign-in, STS, refresh, and caching.
- [EC2 access](docs/guides/ec2-access.md) — SSM and SSH shells, local port forwarding, and tunnel shutdown.
- [Troubleshooting](docs/guides/troubleshooting.md) — terminal display, input, and authentication issues.

<a id="빌드와-릴리스"></a>

## Development

See [contributing and releases](docs/development/contributing.md) for build commands, verification, and publishing.
