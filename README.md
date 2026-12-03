# awsctl

[GitHub](https://github.com/qkdxorjs1002/awsctl) · [Releases](https://github.com/qkdxorjs1002/awsctl/releases)

`awsctl`은 터미널에서 AWS CLI 프로필을 검색하고 인증 상태를 확인하며 프로필 설정을 관리하는 도구입니다.

## 설치

첫 macOS Apple Silicon 릴리스는 TAPL에 사용되는 Homebrew Tap에서 설치할 수 있습니다.

```sh
brew install qkdxorjs1002/tap/awsctl
awsctl --version
```

Homebrew에서 Formula 신뢰를 요청하면 `brew trust --formula qkdxorjs1002/tap/awsctl`을 실행한 뒤 설치합니다. 인증과 STS 조회에는 `PATH`에 설치된 AWS CLI v2가 필요합니다. Console 로그인은 AWS CLI v2.32.0부터 지원합니다. [AWS CLI 설치](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html) · [Console 로그인](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sign-in.html)

## 사용

터미널에서 `awsctl`을 실행합니다. 표의 선택 행에 단축키를 적용합니다. 화면 상단에는 현재 셸의 프로필이 표시됩니다.

종료하거나 AWS 로그인 화면으로 이동할 때 앱 화면을 지우고 원래 셸 화면을 복원합니다. 기존 셸 스크롤 이력은 지우지 않습니다. iTerm2에서 앱 화면이 이력에 저장된다면 Settings > Profiles > Terminal의 `Save lines to scrollback in alternate screen mode`와 `Disable save/restore alternate screen`을 해제합니다. [iTerm2 화면 설정](https://iterm2.com/documentation-preferences-profiles-terminal.html)

macOS 로컬 터미널에서는 awsctl을 열거나 포커스를 되찾을 때 시스템의 ASCII 입력 소스로 전환합니다. 종료 또는 AWS 로그인 화면으로 이동할 때 이전 입력 소스를 복원합니다. 검색과 편집에는 영문, 숫자, ASCII 기호와 공백을 입력할 수 있습니다.

앱을 열면 저장된 상태를 먼저 보여 주고, 마지막 결과가 없거나 유효 시간이 지난 프로필을 백그라운드에서 최대 4개씩 확인합니다. 화면에서 검색하거나 행을 선택해도 전체 목록 조회는 계속됩니다. 추가 인증이 필요한 프로필은 재인증으로 표시합니다.

확인 결과는 기본적으로 `~/.cache/awsctl/status-v1.json`에 저장됩니다. `XDG_CACHE_HOME`이 지정된 경우 그 아래 `awsctl`을 사용합니다. 성공은 5분, 재인증과 오류는 1분 동안 재사용합니다. 캐시에는 확인 상태, 시각과 확인된 AWS 계정·ARN이 들어갑니다.

| 키 | 동작 |
| --- | --- |
| `/`, `↑` / `↓` | 이름이나 계정 ID 검색, 프로필 선택 |
| `Enter`, `r` | 프로필 유형에 맞게 로그인 또는 STS 확인, 상태 새로 확인 |
| `R` | 모든 프로필의 상태 새로 확인 |
| `a`, `e`, `d` | 프로필 설정 추가, 편집, 삭제 |
| `o`, `c` | SSO Start URL, AWS 콘솔 열기 |
| `Esc`, `q` | 열린 입력 또는 확인 닫기, 목록에서 종료 |

브라우저 인증 중에는 AWS CLI가 터미널을 사용합니다. `Ctrl+C`를 누르면 인증을 취소하고 프로필 화면으로 돌아갑니다. 로그인에 성공하면 STS에서 인증 주체를 다시 확인합니다.

설정 파일은 `AWS_CONFIG_FILE`과 `AWS_SHARED_CREDENTIALS_FILE`을 따릅니다. 기본 경로는 `~/.aws/config`와 `~/.aws/credentials`입니다. 설정 변경 시 기존 config의 백업을 같은 폴더에 `.awsctl-backup-` 접미사로 남깁니다. 삭제는 선택한 config 섹션에 적용합니다. 보존된 credentials 항목은 목록에서 계속 사용할 수 있습니다.

## 빌드와 릴리스

```sh
cargo test --locked
cargo build --release --locked
./target/release/awsctl --version
```

`Cargo.toml`의 버전과 일치하는 `vX.Y.Z` 태그를 푸시하면 GitHub Actions가 Apple Silicon 바이너리와 `checksums.txt`를 공개 GitHub Release에 게시합니다. 같은 워크플로에서 공개 다운로드의 해시와 아키텍처를 확인하고 임시 Homebrew Tap으로 설치를 검증합니다.

안정 버전의 Formula 갱신에는 qkdxorjs1002/homebrew-tap의 쓰기 가능한 전용 SSH 배포 키가 필요합니다. 비밀 키는 awsctl 저장소의 HOMEBREW_TAP_DEPLOY_KEY Actions 시크릿에 저장합니다. Release의 공개 다운로드와 임시 Tap 설치 검증이 성공하면 Formula/awsctl.rb를 자동으로 갱신합니다.
