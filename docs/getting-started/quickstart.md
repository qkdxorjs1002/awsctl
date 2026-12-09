# Quick start

[Documentation](../README.md) · [한국어](quickstart.ko.md)

Complete [installation](installation.md), then open awsctl in a terminal:

```sh
awsctl
```

The interface automatically selects English or Korean from your macOS preferred languages. Search and text editing accept ASCII letters, numbers, punctuation, and spaces in either language. See [Display language and input](installation.md#display-language-and-input) for language selection and restart behavior.

## Find a profile

awsctl reads local AWS CLI profiles. If the list is empty, press `a` to add a profile; see [Profile settings](../guides/profiles.md) for supported settings and file paths.

1. Press `/` and type a profile name or account ID.
2. Use `↑` / `↓` to highlight a profile or account ID in the dropdown, then `Enter` to apply it. Press `Enter` with no highlighted suggestion to apply the text you typed. `Esc` closes the dropdown.
3. Select a profile with `↑` / `↓`. Press `Esc` in the list to clear the filter.

The header shows the shell profile from `AWS_DEFAULT_PROFILE`, then `AWS_PROFILE`, falling back to `default`. Selecting a row chooses the target for app actions; it does not change your shell environment or set `AWS_PROFILE`.

## Authenticate and check status

Press `Enter` on the selected profile. SSO and Console profiles start their AWS CLI login flow; other types check identity with STS. During login, AWS CLI uses the terminal for authentication. Complete the prompted steps, or press `Ctrl+C` to cancel authentication and return to awsctl.

After a successful login, awsctl checks the identity with STS. Press `r` to check the selected profile again, or `R` to refresh all profiles. Cached results appear first and checks continue in the background while you browse. See [Authentication and status](../guides/authentication-status.md) for status meanings and cache details.

## Shortcuts

Keys below apply while browsing the profile list unless stated otherwise.

| Key | Action |
| --- | --- |
| `/` | Search profile names or account IDs. |
| `↑` / `↓`, `Home` / `End` | Select a profile, or jump to the first / last visible profile. |
| `Enter` | Start SSO or Console login; check STS identity for other profile types. |
| `r`, `R` | Check the selected profile, or all profiles, with STS. |
| `a`, `e` | Add or edit profile settings. |
| `d` | Review deletion of the selected profile's local settings or stored credentials. |
| `o`, `c` | Open the SSO Start URL when available, or the AWS console. |
| `i`, `t` | List EC2 instances for the selected profile, or view all tunnels. [EC2 access](../guides/ec2-access.md) |
| `Esc` | Return from search to the list; cancel editing or deletion confirmation; clear the filter in the list. |
| `q` | Quit from the profile list. |

In the editor, `Tab` / `Shift+Tab` moves between fields and `Enter` saves. Deletion confirmation starts on Cancel; inspect the target file, section, and backup information before confirming. See [Profile settings](../guides/profiles.md) for deletion safeguards and credentials removal without a backup.

## Finish

Press `q` from the list. If tunnels are active, choose **Quit** to close them and exit. awsctl restores the original shell screen. See [Troubleshooting](../guides/troubleshooting.md) for terminal settings and macOS input source behavior.

## Related pages

[Installation](installation.md) · [Profile settings](../guides/profiles.md) · [Authentication and status](../guides/authentication-status.md) · [Troubleshooting](../guides/troubleshooting.md)
