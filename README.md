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

앱을 열면 저장된 상태를 먼저 보여 주고, 마지막 결과가 없거나 유효 시간이 지난 프로필을 백그라운드에서 최대 16개 동시에 확인합니다. 먼저 끝난 결과부터 바로 표시하고, 빈 실행 자리에 다음 프로필을 시작합니다. 화면에서 검색하거나 행을 선택해도 전체 목록 조회는 계속됩니다. 앱을 열어 둔 동안 캐시가 만료된 프로필도 자동으로 다시 확인합니다.

AWS 오렌지와 짙은 남색 중심의 다크 테마를 사용합니다. 갱신 중은 파란색, 확인 완료는 녹색, 재인증은 노란색, 오류는 붉은색으로 목록과 상세에 표시합니다. 캐시가 있어도 갱신 중 표시를 우선하며, 만료된 결과는 확인 완료로 표시하지 않습니다. `NO_COLOR`가 설정된 환경에서는 터미널 색상이 생략됩니다.

프로필 목록의 계정 ID는 STS로 확인한 계정을 우선 표시하고, 없으면 설정된 SSO 계정 ID를 사용합니다. 알 수 없는 계정은 `—`로 표시합니다. 설정된 계정 ID와 STS로 확인한 계정 ID 모두 검색할 수 있습니다. 좁은 화면에서는 유형보다 계정 ID와 상태를 먼저 보여 주며, 더 작은 창에서는 상세에서 계정을 확인할 수 있습니다.

확인 결과는 기본적으로 `~/.cache/awsctl/status-v1.json`에 저장됩니다. `XDG_CACHE_HOME`이 지정된 경우 그 아래 `awsctl`을 사용합니다. 성공은 5분, 재인증과 오류는 1분 동안 재사용합니다. 캐시에는 확인 상태, 시각과 확인된 AWS 계정·ARN이 들어갑니다.

| 키 | 동작 |
| --- | --- |
| `/`, `↑` / `↓` | 이름이나 계정 ID 검색, 프로필 선택 |
| `Enter`, `r` | 프로필 유형에 맞게 로그인 또는 STS 확인, 상태 새로 확인 |
| `R` | 모든 프로필의 상태 새로 확인 |
| `a`, `e`, `d` | 프로필 설정 추가, 편집, 삭제 · 키만 남은 프로필은 로컬 키 삭제 |
| `o`, `c` | SSO Start URL, AWS 콘솔 열기 |
| `Esc`, `q` | 열린 입력 또는 확인 닫기, 목록에서 종료 |

브라우저 인증 중에는 AWS CLI가 터미널을 사용합니다. `Ctrl+C`를 누르면 인증을 취소하고 프로필 화면으로 돌아갑니다. 로그인에 성공하면 STS에서 인증 주체를 다시 확인합니다.

설정 파일은 `AWS_CONFIG_FILE`과 `AWS_SHARED_CREDENTIALS_FILE`을 따릅니다. 기본 경로는 `~/.aws/config`와 `~/.aws/credentials`입니다. 설정 변경 시 기존 config의 백업을 같은 폴더에 `.awsctl-backup-` 접미사로 남깁니다.

설정이 있는 프로필에서 `d`를 누르면 선택한 config 섹션만 삭제합니다. credentials의 키는 보존되며, 해당 프로필은 목록에 `키만 보존`으로 남습니다. 이 프로필에서 다시 `d`를 누르면 credentials의 해당 섹션을 **백업 없이 삭제**할 수 있습니다. 처음부터 credentials에만 있는 프로필도 같은 방법으로 삭제합니다. 확인창에는 대상 파일과 섹션, 백업 여부가 표시되며 기본 선택은 취소입니다. 이 작업은 로컬 파일에만 적용되고 AWS IAM 액세스 키를 폐기하지 않습니다.

다른 프로필이 `source_profile`로 참조하거나 config 안에 자격 증명이 있는 프로필은 삭제를 막습니다. 확인 중 파일이나 키가 변경되면 삭제를 중단합니다. 다른 프로필과 공유 SSO 세션, 주석과 줄바꿈은 보존합니다.

## 빌드와 릴리스

```sh
cargo test --locked
cargo build --release --locked
./target/release/awsctl --version
```

`Cargo.toml`의 버전과 일치하는 `vX.Y.Z` 태그를 푸시하면 GitHub Actions가 Apple Silicon 바이너리와 `checksums.txt`를 공개 GitHub Release에 게시합니다. 같은 워크플로에서 공개 다운로드의 해시와 아키텍처를 확인하고 임시 Homebrew Tap으로 설치를 검증합니다.

자동 실행이 누락되면 `gh workflow run CI --ref main`으로 CI를 시작할 수 있습니다. 릴리스는 기존 태그를 지정해 `gh workflow run Release --ref vX.Y.Z`로 시작합니다. 태그와 패키지 버전은 일치해야 합니다.

안정 버전의 Formula 갱신에는 qkdxorjs1002/homebrew-tap의 쓰기 가능한 전용 SSH 배포 키가 필요합니다. 비밀 키는 awsctl 저장소의 HOMEBREW_TAP_DEPLOY_KEY Actions 시크릿에 저장합니다. Release의 공개 다운로드와 임시 Tap 설치 검증이 성공하면 Formula/awsctl.rb를 자동으로 갱신합니다.
