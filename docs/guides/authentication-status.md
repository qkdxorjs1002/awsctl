# Authentication and status

[Documentation](../README.md) | [한국어](authentication-status.ko.md)

awsctl checks profiles with AWS CLI's `sts get-caller-identity`. The interface supports English and Korean; this guide uses the English labels. Selecting a profile does not change the current shell's environment variables.

## Check or log in

Apply these keys to the selected row in the profile list:

| Key | SSO | Console | Existing credentials |
| --- | --- | --- | --- |
| `Enter` | AWS CLI SSO login | AWS CLI Console login | STS check |
| `r` | STS check | STS check | STS check |
| `R` | Reload files and check all profiles | Reload files and check all profiles | Reload files and check all profiles |

AWS CLI v2 must be on `PATH`; Console login requires v2.32.0 or later. During login, AWS CLI uses the terminal and browser. `Ctrl+C` cancels login and returns to the profile screen. After a successful login, awsctl checks the selected profile with STS again and also refreshes profiles sharing its SSO session.

`o` opens an SSO profile's Start URL. `c` opens an AWS console URL. Opening these browser pages does not replace the STS check.

The header shows the shell profile, resolved in this order: `AWS_DEFAULT_PROFILE`, `AWS_PROFILE`, then `default`. Choosing a different row or logging in does not automatically set either variable in the parent shell.

## Background refresh

On startup, awsctl displays saved results first, then checks profiles with missing or expired results. It runs up to **16 checks concurrently**, displays results as they finish, and fills each available slot with the next queued profile. Searching and changing the selected row do not stop checks of the full list.

Expired results are queued again while the app remains open. `r` prioritizes the selected profile; `R` requests checks for the entire list even if results are still fresh.

| Status label | Color | Meaning |
| --- | --- | --- |
| `Refreshing` | Blue | Check queued or running; takes priority over the cached status |
| `Verified` | Green | STS succeeded and the result is still fresh |
| `Reauthenticate` | Yellow | Authentication needs refreshing or interactive authentication is required |
| `Error` | Red | Check failed, for example because of credentials or connectivity |
| `Expired`, `Unchecked` | Muted | Saved result expired, or no result is available |

Saved identity details can remain visible while refreshing, but an expired result is not shown as a confirmed success. Setting `NO_COLOR` suppresses terminal colors; use the labels to distinguish states.

## Account display and cache

The account ID returned by STS takes priority over the configured SSO account ID. If neither is available, the list shows `—`. Search accepts the profile name, configured account ID, and STS account ID. On narrow screens, account ID and status take priority over authentication type; use the detail pane when the account column no longer fits.

The cache is stored at `~/.cache/awsctl/status-v1.json`, or `$XDG_CACHE_HOME/awsctl/status-v1.json` when `XDG_CACHE_HOME` is an absolute path.

| Result | Reuse period |
| --- | --- |
| Successful STS check | 5 minutes |
| Reauthentication or error | 1 minute |

The cache contains status, check time, and the verified AWS account ID and ARN, along with source-file metadata used to separate configuration scopes. It does not store access keys, secret keys, or session tokens. Account IDs and ARNs are still identity information, so consider them when sharing a cache file.

Related: [Quickstart](../getting-started/quickstart.md) · [Manage profiles](profiles.md) · [Troubleshooting](troubleshooting.md)
