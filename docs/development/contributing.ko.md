# 기여 가이드

[문서 홈](../README.ko.md) · [English](contributing.md) | 한국어

로컬 개발 방법과 유지보수 담당자의 릴리스 절차를 설명합니다. 체크아웃한 코드의 패키지 버전은 `Cargo.toml`에서 확인합니다. 문서만 수정할 때는 버전을 올리거나 릴리스 태그를 만들 필요가 없습니다.

## 개발 환경

stable Rust와 `rustfmt`, `clippy` 컴포넌트를 사용합니다. 크레이트의 Rust edition은 2024입니다. 현재 배포 바이너리와 Homebrew Formula의 대상은 **macOS Apple Silicon(`arm64`)**입니다. CI와 Release는 `macos-15`에서 실행하며 아키텍처를 직접 검사합니다. 다른 플랫폼에서 소스를 빌드하더라도 해당 플랫폼용 배포 파일을 제공한다는 뜻은 아닙니다.

```sh
git clone https://github.com/qkdxorjs1002/awsctl.git
cd awsctl
rustup toolchain install stable --profile minimal --component rustfmt --component clippy
rustup default stable
cargo build --locked
cargo run --locked -- --help
cargo run --locked -- --version
```

AWS CLI v2는 인증과 STS 조회에 필요합니다. 위의 도움말·버전 확인이나 단위 테스트에는 필요하지 않습니다. Console 로그인에는 AWS CLI v2.32.0 이상이 필요합니다. 실행 환경 설정은 [설치](../getting-started/installation.ko.md)를 참고하세요.

## 소스 구조

| 파일 | 담당 기능 |
| --- | --- |
| `src/main.rs` | CLI 인자, 터미널 시작·복원, 앱 이벤트, 프로필·상태 확인·UI 연결 |
| `src/profile.rs` | AWS config/credentials 파싱, 프로필 분류, 편집, 백업, 잠금, 삭제 보호 |
| `src/aws.rs` | AWS CLI 버전 확인, 인증·STS 하위 프로세스, 취소·시간 제한, 브라우저 URL |
| `src/status_cache.rs` | 상태 직렬화, 유효 시간, 원본 파일 범위, 캐시 저장 |
| `src/status_refresh.rs` | 백그라운드 확인 대기열, 취소, 최대 16개 동시 확인 |
| `src/ui.rs` | 터미널 렌더링, 검색, 선택, 편집 화면, 확인창 |
| `src/locale.rs` | 시스템 선호 언어에 따른 한국어·영어 선택, 공통 번역과 서식 |
| `src/keyboard.rs` | macOS 입력 소스 전환과 복원. macOS에서만 컴파일 |
| `.github/workflows/ci.yml` | 포맷, 린트, 테스트, 릴리스 빌드, 아키텍처·버전 스모크 검사 |
| `.github/workflows/release.yml` | 태그 검증, 패키징, 게시, 공개 다운로드 검증, Homebrew 갱신 |
| `scripts/render_formula.rb` | 안정 버전 Formula 생성, 현재 Tap 버전과 비교 |

테스트는 각 모듈의 `#[cfg(test)]` 아래에 있습니다.

## 언어 동작

macOS에서는 시스템 선호 언어 목록에서 처음 만나는 지원 언어로 한국어 또는 영어를 선택합니다. 지원하지 않는 항목은 건너뛰고, 지원 언어가 없거나 확인에 실패하면 영어를 사용합니다. `LANG`, `LC_ALL`, `LC_MESSAGES`는 macOS의 선호 언어를 덮어쓰지 않습니다. 언어는 프로세스마다 한 번 선택하므로 시스템 설정을 바꾼 뒤에는 awsctl을 다시 실행합니다.

다른 플랫폼에서 소스를 빌드하면 `LC_ALL` → `LC_MESSAGES` → `LANG` 순서로 처음 발견한 비어 있지 않은 값으로 언어를 선택합니다. 지원하지 않는 값이거나 모두 없으면 영어를 사용합니다. 이 소스 빌드용 대체 동작이 macOS arm64 배포 대상을 바꾸지는 않습니다.

화면 언어는 `src/keyboard.rs`와 별개입니다. 검색·편집은 계속 ASCII만 입력받으며, macOS 로컬 터미널의 입력 소스 전환·복원도 유지됩니다. AWS CLI 출력, 운영체제 오류 원문, 사용자 프로필 이름은 원래 언어로 남을 수 있습니다. 사용자 메시지를 바꿀 때는 두 언어의 번역과 동작 검증을 함께 맞춥니다.

## 격리된 fixture 사용

개발과 테스트에는 가상 데이터와 임시 파일을 사용합니다. 실제 AWS 자격 증명이나 실제 `~/.aws` 디렉터리를 테스트에 사용하지 마세요. 기존 테스트처럼 임시 디렉터리와 가상 인증 주체를 사용합니다. 인증 동작을 확인할 때도 실제 로그인이나 STS 호출 대신 제어 가능한 fixture나 AWS 하위 프로세스 스텁을 사용합니다.

기존 AWS 파일과 상태 캐시를 읽지 않고 빈 개발 UI를 열려면, 저장소 루트의 대화형 터미널에서 실행합니다.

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

UI 시작만 확인할 때는 fixture를 빈 상태로 유지합니다. 프로필을 추가하면 백그라운드 STS 확인이 자동으로 시작될 수 있습니다. 프로필이 있는 fixture나 인증 동작을 테스트하기 전에 AWS CLI를 스텁으로 대체하세요. 앱을 종료한 뒤 임시 fixture가 더 필요하지 않으면 삭제합니다.

```sh
rm -r "$fixture_dir"
```

실제 config/credentials 파일, 백업, 토큰, 액세스 키, 계정 ID, ARN, 상태 캐시를 커밋·이슈·로그·스크린샷에 첨부하지 마세요. 액세스 키가 없는 캐시에도 계정 ID와 ARN이 들어갈 수 있습니다. 공유하는 예제에는 가상 데이터임을 알 수 있는 값을 사용합니다.

## 변경 검증

CI와 같은 검사를 실행합니다.

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

macOS Apple Silicon에서는 CI처럼 릴리스 바이너리의 아키텍처와 패키지 버전도 확인합니다. 다음 명령에는 `jq`가 필요합니다.

```sh
test "$(uname -m)" = arm64
version=$(cargo metadata --locked --no-deps --format-version 1 |
  jq -er '.packages[] | select(.name == "awsctl") | .version')
test "$(lipo -archs target/release/awsctl)" = arm64
test "$(./target/release/awsctl --version)" = "awsctl $version"
```

풀 리퀘스트에는 바뀐 동작과 실행한 검사를 적습니다. 문서를 수정했다면 상대 링크, 예제, 영문·한국어 문서의 내용 일치 여부를 확인합니다. 현재 저장소에는 `LICENSE` 파일이 없으며, 이 가이드가 라이선스를 정하지는 않습니다.

## 새 버전 릴리스

릴리스 태그를 푸시하고 GitHub Actions와 Tap을 관리할 수 있는 유지보수 권한이 필요한 절차입니다. 일반 기여나 문서 수정에는 필요하지 않습니다.

1. `Cargo.toml`의 패키지 버전을 수정하고 `cargo check`로 `Cargo.lock`의 루트 패키지 항목을 갱신합니다. 두 파일의 `awsctl` 버전이 같고 관련 없는 의존성 변경이 없는지 검토합니다. 위 검증 명령을 실행한 뒤 릴리스 커밋을 기본 브랜치에 병합합니다.
2. 해당 커밋의 CI가 성공했는지 확인합니다. CI 검사는 풀 리퀘스트와 저장소 기본 브랜치의 push에서 실행됩니다. 다른 브랜치의 push도 실행 목록에 나타날 수 있지만 검사 작업은 건너뜁니다.
3. 검증된 릴리스 커밋에 **새** `vX.Y.Z` 태그를 만들고 푸시합니다. 태그는 Cargo 패키지 버전과 정확히 같아야 합니다. 다음 예제의 `X.Y.Z`를 준비한 버전으로 바꿉니다.

   ```sh
   release_version=X.Y.Z
   git tag "v$release_version"
   git push origin "v$release_version"
   ```

   태그를 만들기 전에 `HEAD`가 검증한 릴리스 커밋인지 확인합니다. 기존 릴리스 태그를 옮기거나 게시된 자산을 덮어쓰지 마세요. 바이너리가 달라졌다면 새 버전으로 배포합니다.
4. Release 워크플로의 게시, 검증, Tap 갱신까지 확인합니다. 업로드 성공만으로 릴리스 절차가 끝난 것은 아닙니다.

자동화는 다음 순서로 진행됩니다.

| 단계 | 검사하거나 변경하는 내용 |
| --- | --- |
| CI | 포맷, Clippy, 테스트, 잠금 파일을 따르는 릴리스 빌드, `arm64`, `--version` |
| Release: `release` | 태그·패키지 버전 일치, 테스트, 빌드, 아카이브 내용, 체크섬, 원격 태그 커밋을 확인한 뒤 공개 GitHub Release 게시 |
| Release: `verify` | 공개 `awsctl_darwin_arm64.tar.gz`와 `checksums.txt` 다운로드, SHA-256·아카이브 내용·실행 파일·`arm64`·버전 검증 |
| Release: 임시 Tap | 안정 버전이면 Formula를 생성하고 임시 Tap에서 설치한 뒤 `brew test`와 설치 버전 확인 |
| Release: `homebrew` | 앞의 두 작업이 모두 성공하면 `qkdxorjs1002/homebrew-tap`의 `Formula/awsctl.rb`만 갱신 |

패키지 버전과 일치하는 SemVer 사전 릴리스 접미사 태그도 Release에서 허용합니다. 사전 릴리스는 공개 다운로드까지 검증하고 임시 Tap 설치와 정식 Tap 갱신은 건너뜁니다. `scripts/render_formula.rb`는 안정 버전만 받습니다.

### Tap 권한과 재실행

**`qkdxorjs1002/homebrew-tap` → Settings → Deploy keys**에 전용 SSH 배포 키의 공개 키를 등록하고 쓰기 권한을 허용합니다. 대응하는 비밀 키는 **`qkdxorjs1002/awsctl` → Settings → Secrets and variables → Actions**에 저장소 시크릿 **`HOMEBREW_TAP_DEPLOY_KEY`**로 저장합니다. Release는 이 시크릿으로 Tap의 `main` 브랜치를 체크아웃하고 변경을 푸시합니다. 키 값은 문서, 소스 파일, 워크플로 출력, 이슈에 남기지 마세요.

재실행은 기존 릴리스 자산을 교체하지 않고 검증합니다. 초안에서는 누락된 업로드를 이어서 처리하거나 미완료 업로드를 복구할 수 있습니다. 이미 공개된 릴리스는 자산이 완전히 업로드되어 있고 다이제스트와 체크섬이 유효해야 합니다. 공개 다운로드 작업에서 바이너리 아키텍처와 버전을 다시 확인합니다. Tap에 더 새 버전이 있거나 같은 버전의 동일한 Formula가 있으면 갱신을 건너뜁니다. 같은 버전인데 Formula 내용이 다르면 검토할 수 있도록 실패합니다. 게시된 자산을 삭제하거나 태그를 강제로 옮겨 이 검사를 우회하지 마세요.

### 누락된 워크플로 실행 복구

push로 시작되는 실행은 목록에 늦게 나타날 수 있습니다. 지연된 실행과 중복되지 않도록 먼저 최근 실행을 조회하고 `headSha`를 푸시한 **전체 커밋 SHA**와 비교합니다.

```sh
git rev-parse HEAD
gh run list --repo qkdxorjs1002/awsctl --workflow CI --limit 20 \
  --json databaseId,event,headSha,status,conclusion,url

git rev-parse 'vX.Y.Z^{commit}'
gh run list --repo qkdxorjs1002/awsctl --workflow Release --limit 20 \
  --json databaseId,event,headSha,status,conclusion,url
```

다시 확인해도 일치하는 실행이 나타나지 않으면 대상 워크플로를 명시해서 실행합니다.

```sh
gh workflow run CI --repo qkdxorjs1002/awsctl --ref main
gh workflow run Release --repo qkdxorjs1002/awsctl --ref vX.Y.Z
```

`vX.Y.Z`는 기존 릴리스 태그로 바꿉니다. `CI --ref main`은 현재 `main` 커밋을 검사하므로 전체 SHA가 검증하려는 커밋인지 확인합니다. Release는 `main`이 아니라 버전이 일치하는 태그에서 실행해야 합니다. 재실행 전에 생성된 실행과 실패한 작업을 확인합니다. 수동 실행에도 해당 저장소 권한이 필요하며 태그·자산·Tap 검사를 우회하지 않습니다.

안정 버전 릴리스와 Tap 작업이 성공한 뒤 macOS Apple Silicon에서 사용자 업데이트 경로를 확인합니다.

```sh
brew update
brew upgrade qkdxorjs1002/tap/awsctl
awsctl --version
```

처음 설치한다면 [설치](../getting-started/installation.ko.md)를 따릅니다. 출력된 버전이 배포하려던 릴리스와 일치하는지 확인합니다.

## 관련 문서

- [문서 홈](../README.ko.md)
- [설치](../getting-started/installation.ko.md)
- [빠른 시작](../getting-started/quickstart.ko.md)
- [프로필 관리](../guides/profiles.ko.md)
- [인증 상태](../guides/authentication-status.ko.md)
- [문제 해결](../guides/troubleshooting.ko.md)
