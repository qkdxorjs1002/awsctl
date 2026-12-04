# Installation

[Documentation](../README.md) · [한국어](installation.ko.md)

## Requirements

- macOS on Apple Silicon (arm64), the current release platform.
- A terminal and Homebrew for the installation below.
- AWS CLI v2 on `PATH` for authentication and STS checks. Console login requires v2.32.0 or newer.

Install AWS CLI using the [AWS installation guide](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html). See the [AWS Console login guide](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sign-in.html) for that authentication method.

Check your environment:

```sh
uname -m
aws --version
```

On Apple Silicon, `uname -m` should report `arm64`.

## Install with Homebrew

```sh
brew install qkdxorjs1002/tap/awsctl
awsctl --version
```

If Homebrew requests formula trust, run the following command, then repeat the installation:

```sh
brew trust --formula qkdxorjs1002/tap/awsctl
```

## Update or remove

```sh
brew update
brew upgrade qkdxorjs1002/tap/awsctl
awsctl --version
```

To remove the Homebrew package:

```sh
brew uninstall awsctl
```

Release downloads are available on [GitHub Releases](https://github.com/qkdxorjs1002/awsctl/releases). Build and release details are in [Contributing and releases](../development/contributing.md).

## Verify and continue

```sh
awsctl --help
awsctl
```

Follow the [quick start](quickstart.md) to search your profiles and complete authentication.

## Display language and input

On macOS, awsctl reads the preferred languages in **System Settings > General > Language & Region** and selects the first supported language in that list: English or Korean. Unsupported languages are skipped. If neither is present or system language detection fails, it uses English. `LANG`, `LC_ALL`, and `LC_MESSAGES` do not override the macOS preference.

The language is selected once at startup. Quit and reopen awsctl after changing your preferred languages. AWS CLI output, operating-system error text, and user-defined profile names are external data and may remain in their original language.

UI language and keyboard input source are separate. Search and text editing accept ASCII letters, numbers, punctuation, and spaces in either language. The existing macOS input-source switching and restoration behavior is described in [Troubleshooting](../guides/troubleshooting.md#input-colors-and-small-windows).

## Related pages

[Quick start](quickstart.md) · [Profile settings](../guides/profiles.md) · [Troubleshooting](../guides/troubleshooting.md)
