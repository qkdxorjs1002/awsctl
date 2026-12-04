# Contributing

[Documentation home](../README.md) · English | [한국어](contributing.ko.md)

This guide covers local development and the release process for maintainers. Read `Cargo.toml` for the package version of your checkout. Documentation-only changes do not require a version bump or a release tag.

## Development environment

Use stable Rust with the `rustfmt` and `clippy` components. The crate uses Rust edition 2024. Published binaries and the Homebrew formula currently target **macOS Apple Silicon (`arm64`)**; CI and Release run on `macos-15` and check the architecture explicitly. A source build on another platform is not a published distribution target.

```sh
git clone https://github.com/qkdxorjs1002/awsctl.git
cd awsctl
rustup toolchain install stable --profile minimal --component rustfmt --component clippy
rustup default stable
cargo build --locked
cargo run --locked -- --help
cargo run --locked -- --version
```

AWS CLI v2 is needed for authentication and STS operations, not for these help/version checks or the unit tests. Console login requires AWS CLI v2.32.0 or later. See [Installation](../getting-started/installation.md) for runtime setup.

## Source map

| File | Responsibility |
| --- | --- |
| `src/main.rs` | CLI arguments, terminal lifecycle, application events, and coordination between profiles, checks, and UI |
| `src/profile.rs` | AWS config/credentials parsing, profile classification, edits, backups, locking, and removal safeguards |
| `src/aws.rs` | AWS CLI version checks, authentication and STS subprocesses, cancellation/timeouts, and browser URLs |
| `src/status_cache.rs` | Status serialization, freshness, source-file scope, and cache persistence |
| `src/status_refresh.rs` | Background check queue, cancellation, and the 16-check concurrency limit |
| `src/ui.rs` | Terminal rendering, search, selection, editors, and confirmation dialogs |
| `src/locale.rs` | English/Korean selection from system preferences, shared translations, and formatting |
| `src/keyboard.rs` | macOS input-source switching and restoration; compiled only on macOS |
| `.github/workflows/ci.yml` | Formatting, lint, tests, release build, and architecture/version smoke checks |
| `.github/workflows/release.yml` | Tag validation, packaging, publication, public download verification, and Homebrew updates |
| `scripts/render_formula.rb` | Stable-release formula generation and comparison with the current tap version |

Tests live alongside their modules under `#[cfg(test)]`.

## Language behavior

On macOS, the first supported language in the system preferred language list selects English or Korean. Unsupported entries are skipped; no supported entry or detection failure falls back to English. `LANG`, `LC_ALL`, and `LC_MESSAGES` do not override macOS preferences. Language is selected once per process, so reopen awsctl after changing system preferences.

For source builds on other platforms, locale selection falls back to the first nonempty value in `LC_ALL` → `LC_MESSAGES` → `LANG`; unsupported or missing locale values use English. This source fallback does not change the macOS arm64 distribution target.

UI language is independent of `src/keyboard.rs`: search and editing remain ASCII, and input-source switching and restoration remain in effect on local macOS terminals. AWS CLI output, OS error text, and user profile names can remain in their original language. Keep both translations and their behavior checks aligned when changing user-facing messages.

## Use isolated fixtures

Use synthetic data and temporary files for development and tests. Do not use real AWS credentials or access your real `~/.aws` directory for testing. Existing tests use temporary directories and synthetic identities; extend those patterns. For authentication behavior, use controlled fixtures or a stubbed AWS subprocess instead of a real login or STS call.

To open an empty development UI without loading your normal AWS files or status cache, run this from the repository root in an interactive terminal:

```sh
fixture_dir=$(mktemp -d)
mkdir -p "$fixture_dir/cache"
: > "$fixture_dir/config"
: > "$fixture_dir/credentials"
AWS_CONFIG_FILE="$fixture_dir/config" \
AWS_SHARED_CREDENTIALS_FILE="$fixture_dir/credentials" \
XDG_CACHE_HOME="$fixture_dir/cache" \
cargo run --locked
```

Keep this fixture empty for a UI startup check. Adding profiles can trigger automatic background STS checks; use a stubbed AWS CLI before testing populated fixtures or authentication actions. After exiting, remove the temporary fixture when no longer needed:

```sh
rm -r "$fixture_dir"
```

Do not attach real config/credentials files, backups, tokens, access keys, account IDs, ARNs, or status caches to commits, issues, logs, or screenshots. Cache results can contain account IDs and ARNs even when no access key is present. Use clearly synthetic identities in shared examples.

## Validate a change

Run the same checks used by CI:

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

On macOS Apple Silicon, check the release binary's architecture and package version as CI does (`jq` is required for this command):

```sh
test "$(uname -m)" = arm64
version=$(cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name == "awsctl") | .version')
test "$(lipo -archs target/release/awsctl)" = arm64
test "$(./target/release/awsctl --version)" = "awsctl $version"
```

Describe the changed behavior and the checks you ran in a pull request. For documentation changes, verify relative links, examples, and English/Korean consistency. The repository currently has no `LICENSE` file; this guide does not establish a license.

## Release a new version

These steps require maintainer access to push release tags and manage GitHub Actions and the tap. They are not required for routine contributions or documentation edits.

1. Update the package version in `Cargo.toml` and regenerate the root package entry in `Cargo.lock` with `cargo check`. Review both files so the `awsctl` versions match and unrelated dependency changes are excluded. Run the validation commands above and merge the release commit into the default branch.
2. Confirm CI passed for that exact commit. CI performs checks for pull requests and pushes to the repository's default branch. Push events on other branches can create runs whose check job is skipped.
3. Create and push a **new** `vX.Y.Z` tag pointing to the validated release commit. The tag must match the Cargo package version exactly. For example, replace `X.Y.Z` below with the version you prepared:

   ```sh
   release_version=X.Y.Z
   git tag "v$release_version"
   git push origin "v$release_version"
   ```

   Confirm `HEAD` is the validated release commit before tagging. Never move an existing release tag or overwrite published assets; ship a new version for changed binaries.
4. Follow the Release workflow through publication, verification, and the tap update. A successful upload alone is not the end of the release process.

The automated sequence is:

| Stage | What the workflow checks or changes |
| --- | --- |
| CI | Formatting, Clippy, tests, locked release build, `arm64`, and `--version` |
| Release: `release` | Tag/package agreement, tests, build, archive contents, checksums, remote tag commit, then public GitHub Release publication |
| Release: `verify` | Downloads the public `awsctl_darwin_arm64.tar.gz` and `checksums.txt`, verifies SHA-256, archive contents, executable, `arm64`, and version |
| Release: temporary tap | For stable releases, generates a formula, installs it from a temporary tap, runs `brew test`, and checks the installed version |
| Release: `homebrew` | After both previous jobs succeed, updates only `Formula/awsctl.rb` in `qkdxorjs1002/homebrew-tap` |

Prerelease tags with a SemVer suffix are accepted by Release when they match the package version. They receive public download verification but skip the temporary tap and production tap update. `scripts/render_formula.rb` accepts stable versions only.

### Tap access and retries

Configure a dedicated SSH deploy key with write access in **`qkdxorjs1002/homebrew-tap` → Settings → Deploy keys**: register its public key there and enable write access. Store the corresponding private key in **`qkdxorjs1002/awsctl` → Settings → Secrets and variables → Actions**, as the repository secret **`HOMEBREW_TAP_DEPLOY_KEY`**. Release uses that secret to check out and push to the tap's `main` branch. Do not place key values in documentation, source files, workflow output, or issue discussions.

Retries validate existing release uploads rather than replacing them. A draft can resume missing uploads and recover an unfinished upload; an already published release must have complete assets with valid digests and matching checksums. The public download job rechecks the binary's architecture and version. The tap update skips a newer formula or an identical formula at the same version; differing formula content at the same version fails for review. Do not bypass these checks by deleting published assets or force-moving tags.

### Recover a missing workflow run

A push-triggered run may take time to appear. First inspect recent runs and compare `headSha` with the **full commit SHA** you pushed, so a delayed run does not cause duplicate work:

```sh
git rev-parse HEAD
gh run list --repo qkdxorjs1002/awsctl --workflow CI --limit 20 \
  --json databaseId,event,headSha,status,conclusion,url

git rev-parse 'vX.Y.Z^{commit}'
gh run list --repo qkdxorjs1002/awsctl --workflow Release --limit 20 \
  --json databaseId,event,headSha,status,conclusion,url
```

If the matching run has not appeared after checking again, dispatch the intended workflow explicitly:

```sh
gh workflow run CI --repo qkdxorjs1002/awsctl --ref main
gh workflow run Release --repo qkdxorjs1002/awsctl --ref vX.Y.Z
```

Replace `vX.Y.Z` with the existing release tag. `CI --ref main` checks the current `main` commit; verify its full SHA is the one you intend to validate. Release must run against the matching tag, not `main`. Inspect the resulting run and failing job before retrying. Manual dispatch still requires the relevant repository permissions and does not bypass tag, asset, or tap checks.

After the stable release and tap jobs succeed, verify the user update path on macOS Apple Silicon:

```sh
brew update
brew upgrade qkdxorjs1002/tap/awsctl
awsctl --version
```

For a fresh installation, follow [Installation](../getting-started/installation.md). Confirm the reported version matches the release you intended to publish.

## Related documentation

- [Documentation home](../README.md)
- [Installation](../getting-started/installation.md)
- [Quickstart](../getting-started/quickstart.md)
- [Profiles](../guides/profiles.md)
- [Authentication status](../guides/authentication-status.md)
- [Troubleshooting](../guides/troubleshooting.md)
