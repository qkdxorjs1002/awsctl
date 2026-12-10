# Troubleshooting

[Documentation](../README.md) | [한국어](troubleshooting.ko.md)

The interface supports English and Korean. Check the notice at the top of the screen: it lasts **5 seconds**, and any key dismisses it while still performing that key's normal action.

## Display language

On macOS, awsctl selects the first supported language, English or Korean, from the preferred language list in **System Settings > General > Language & Region**. If none is supported or detection fails, it uses English. Shell `LANG`, `LC_ALL`, and `LC_MESSAGES` values do not override the macOS setting. Quit and reopen awsctl after changing the list: language selection happens once at startup.

AWS CLI output, operating-system error text, and user-defined profile names may remain in their original language. Display language does not change the ASCII input policy or keyboard input-source restoration described below.

## AWS CLI and authentication errors

First confirm that the same terminal can run AWS CLI v2:

```sh
aws --version
```

| Symptom | Next step |
| --- | --- |
| AWS CLI missing or unsupported | Install AWS CLI v2 and ensure `aws` is on `PATH` |
| Console CLI version error | Use AWS CLI v2.32.0 or later |
| Profile not found | Check the profile name and the config/credentials file overrides; `R` reloads the list |
| `Reauthenticate` | For SSO or Console, press `Enter` to log in again. For another credential provider, complete its required authentication and retry with `r` |
| Credential error | Check the selected profile's credential source, including expiry or incomplete configuration, then press `r` |
| Network error or timeout | Check connectivity, proxy, and TLS settings, then press `r` |
| Login cancelled | `Ctrl+C` returns to the list; select the profile and press `Enter` to retry |

A network failure does not by itself mean that login expired. awsctl separates recognized connectivity and reauthentication errors, but unfamiliar AWS CLI failures may appear as a generic error.

For a generic failure, run the same STS request in the same shell with the same profile and file overrides. Replace the example name with your selected profile:

```sh
aws sts get-caller-identity --profile example-profile --output json --no-cli-pager
```

Inspect AWS CLI's error locally to distinguish configuration, credential-provider, authentication, and network failures. Do not share credentials or tokens; redact account IDs and ARNs if sharing diagnostic output. awsctl does not automatically change the parent shell's profile variables.

## Profile edits or deletion are blocked

If the files changed after loading, cancel the editor or confirmation with `Esc`, press `R` to reload, and try again. A profile referenced by `source_profile`, or one containing credentials directly in config, cannot be deleted. Name and authentication fields may also be locked to protect existing credentials or references.

The first deletion of a config-backed profile keeps its shared credentials. A remaining `Keys only` row is expected. Deleting that row's local credentials requires a separate confirmation and creates no credentials backup. See [Manage profiles](profiles.md) before proceeding.

## Screen restoration and iTerm2

awsctl uses the terminal's alternate screen. On exit or before handing the terminal to AWS login, it clears its own screen and restores the shell screen without clearing the existing shell scrollback.

If iTerm2 saves app frames to scrollback or does not restore the expected screen, go to **Settings > Profiles > Terminal** and turn **both** of these options off:

- `Save lines to scrollback in alternate screen mode`
- `Disable save/restore alternate screen`

See [iTerm2's terminal settings reference](https://iterm2.com/documentation-preferences-profiles-terminal.html) for these options.

## Input, colors, and small windows

On local macOS terminals, awsctl keeps the system's ASCII keyboard layout active on shortcut screens while the terminal has focus. In a text field, you can choose the input source. awsctl restores the previous layout when you enter a text field, pass control to an AWS login or EC2 shell, or exit, if awsctl's layout is still active. It pauses automatic switching when the terminal loses focus. SSH-launched and CI sessions use the environment's input source. For fields that expect ASCII values, use an ASCII keyboard layout.

If colors are absent, check whether `NO_COLOR` is set. awsctl respects it; the status labels remain available.

On narrow screens, the table prioritizes account ID and status over authentication type. At smaller widths, read the account in the detail pane or widen the terminal. Use `↑` / `↓` to move through long lists and `Home` / `End` for the first or last row. A vertical scrollbar shows the list position when rows extend beyond the viewport.

Related: [Installation](../getting-started/installation.md) · [Manage profiles](profiles.md) · [Authentication and status](authentication-status.md)
