# Manage profiles

[Documentation](../README.md) | [한국어](profiles.ko.md)

awsctl reads the AWS CLI config and shared credentials files. The interface supports English and Korean and selects its language from your macOS preferred languages. This guide uses the English labels.

## Files and profile types

| File | Override | Default |
| --- | --- | --- |
| Config | `AWS_CONFIG_FILE` | `~/.aws/config` |
| Shared credentials | `AWS_SHARED_CREDENTIALS_FILE` | `~/.aws/credentials` |

Both files contribute profiles to the list. A profile present only in credentials is shown as `Keys only`. The editor writes config settings; it does not provide an access key or secret key entry form.

Press `a` to add a profile or select a profile and press `e` to edit it.

| Authentication type | Settings |
| --- | --- |
| SSO | Profile name, default region, SSO session, 12-digit AWS account ID, and permission set name |
| Console | Profile name and default region; use `Enter` from the list to authenticate with AWS CLI |
| `Existing keys` | Profile name and default region; AWS CLI continues to resolve the existing credential configuration |

The existing credentials type also covers configurations such as role assumption or a credential provider. The editor does not expose all AWS CLI settings. Existing provider settings can prevent changing to a conflicting authentication type.

## SSO sessions

For SSO, choose an existing shared `sso-session`, create a new session, or use legacy profile-local SSO settings.

- An existing session supplies its Start URL and SSO region. Reusing it does not edit that shared session.
- A new session requires a unique session name, an HTTPS Start URL, and an SSO region. awsctl adds a separate `sso-session` section.
- Legacy settings store the Start URL and SSO region in the profile section.

The default region and SSO region are separate settings. For example, `ap-northeast-2` can be a default region, and `https://example.awsapps.com/start` is an example Start URL. Use your organization's actual values when editing.

## Editor keys and restrictions

Authentication type and SSO session use dropdowns. Default and SSO regions suggest region codes, and awsctl suggests account IDs, compatible permission sets, and Start URLs from profiles and sessions already loaded. You can also type a value directly.

| Key | Action |
| --- | --- |
| `Tab` | Fill the highlighted suggestion or move to the next editable field |
| `Shift+Tab` | Previous editable field |
| `↑`, `↓` | Open and navigate suggestions. In fields with no suggestions, move between fields |
| `←`, `→` | Change authentication type or SSO session; move the cursor in text fields |
| `Home`, `End` | Move to the beginning or end of a text field |
| `Backspace`, `Delete` | Delete text |
| `Ctrl+U` | Clear the current text field |
| `Enter` | Fill the highlighted suggestion or save the form |
| `Esc` | Close the dropdown or cancel editing |

Search and editor input accept ASCII letters, digits, symbols, and spaces. Names may be locked when they belong to the current shell profile, are referenced through `source_profile`, or have stored credentials. Stored credentials also lock the authentication type. Settings in shared credentials that would override a config edit can cause the save to be rejected.

When changing an existing config, awsctl saves a backup alongside it with an `.awsctl-backup-` suffix. Changes preserve other profiles, unrelated settings, shared SSO sessions, comments, and line endings. If config or credentials changed since loading, the save is stopped; press `Esc`, then `R` to reload the list before trying again.

## Delete config, then local credentials

Select a profile and press `d`. The confirmation shows the target file, section, and whether a backup will be created. **Cancel is selected by default.** Use `Tab` or `←` / `→` to change the choice and `Enter` to apply it; `Esc` or `n` cancels.

1. If the profile has a config section, the first deletion removes only that section and backs up the existing config. Credentials remain untouched. If credentials remain, the profile stays in the list as `Keys only`.
2. Select that remaining profile and press `d` again to delete its credentials section **without a backup**. A profile that started with credentials only follows this same credentials-deletion flow.

These operations affect local files only. **Deleting local credentials does not revoke an AWS IAM access key.**

awsctl blocks removal if another profile uses the name as `source_profile`, or if the config section itself contains credentials. A file or credential change during confirmation stops deletion. Other profiles, shared SSO sessions, comments, and line endings are preserved.

Related: [Quickstart](../getting-started/quickstart.md) · [Authentication and status](authentication-status.md) · [Troubleshooting](troubleshooting.md)
