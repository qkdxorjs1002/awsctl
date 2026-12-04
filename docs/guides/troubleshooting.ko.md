# 문제 해결

[문서 홈](../README.ko.md) | [English](troubleshooting.md)

현재 화면의 메시지는 한국어입니다. 화면 상단 알림은 **5초간** 표시됩니다. 아무 키나 누르면 알림이 사라지며, 누른 키의 원래 동작도 실행됩니다.

## AWS CLI와 인증 오류

먼저 같은 터미널에서 AWS CLI v2를 실행할 수 있는지 확인합니다.

```sh
aws --version
```

| 증상 | 확인할 내용 |
| --- | --- |
| AWS CLI 없음 또는 지원하지 않는 버전 | AWS CLI v2를 설치하고 `PATH`에서 `aws`를 실행할 수 있는지 확인 |
| Console CLI 버전 오류 | AWS CLI v2.32.0 이상 사용 |
| 프로필을 찾을 수 없음 | 프로필 이름과 config·credentials 경로 지정 확인. `R`로 목록 다시 읽기 |
| `재인증` | SSO·Console은 `Enter`로 다시 로그인. 그 외 자격 증명 공급자는 필요한 인증을 마친 뒤 `r`로 재확인 |
| 자격 증명 오류 | 선택한 프로필의 자격 증명 공급원, 만료·불완전한 설정을 확인한 뒤 `r` 실행 |
| 네트워크 오류 또는 시간 초과 | 네트워크 연결, 프록시, TLS 설정을 확인한 뒤 `r` 실행 |
| 로그인 취소 | `Ctrl+C`로 목록에 복귀. 프로필을 선택하고 `Enter`로 재시도 |

네트워크 실패만으로 로그인 만료를 뜻하지는 않습니다. awsctl은 인식 가능한 연결 오류와 재인증 오류를 구분하지만, 익숙하지 않은 AWS CLI 실패는 일반 오류로 표시할 수 있습니다.

일반 오류는 같은 셸에서 같은 프로필과 파일 경로 지정을 사용해 STS 요청을 실행하여 확인합니다. 아래 예시 이름을 선택한 프로필 이름으로 바꿉니다.

```sh
aws sts get-caller-identity --profile example-profile --output json --no-cli-pager
```

AWS CLI 오류를 로컬에서 확인해 설정, 자격 증명 공급자, 인증, 네트워크 문제를 구분합니다. 자격 증명이나 토큰은 공유하지 않으며, 진단 출력을 공유한다면 계정 ID와 ARN을 가립니다. awsctl은 부모 셸의 프로필 환경변수를 자동으로 바꾸지 않습니다.

## 프로필 편집이나 삭제가 차단될 때

읽어 온 뒤 파일이 바뀌었다면 `Esc`로 편집기나 확인창을 닫고 `R`로 목록을 다시 읽은 뒤 재시도합니다. 다른 프로필이 `source_profile`로 참조하거나 config에 자격 증명이 직접 들어 있는 프로필은 삭제할 수 없습니다. 기존 자격 증명이나 참조를 보호하기 위해 이름·인증 유형 필드가 잠길 수도 있습니다.

config가 있는 프로필을 처음 삭제할 때는 공유 credentials를 보존합니다. 따라서 `키만 보존` 행이 남는 것은 정상입니다. 이 행의 로컬 키를 삭제하려면 별도 확인이 필요하며 credentials 백업은 만들지 않습니다. 진행하기 전에 [프로필 관리](profiles.ko.md)를 확인합니다.

## 화면 복원과 iTerm2

awsctl은 터미널의 대체 화면을 사용합니다. 종료하거나 AWS 로그인에 터미널을 넘기기 전에 앱 화면을 지우고 셸 화면을 복원합니다. 기존 셸 스크롤 이력은 지우지 않습니다.

iTerm2에서 앱 화면이 이력에 저장되거나 예상한 화면으로 복원되지 않으면 **Settings > Profiles > Terminal**에서 다음 **두 옵션을 모두 끕니다.**

- `Save lines to scrollback in alternate screen mode`
- `Disable save/restore alternate screen`

각 옵션은 [iTerm2 터미널 설정 문서](https://iterm2.com/documentation-preferences-profiles-terminal.html)에서 확인할 수 있습니다.

## 입력, 색상과 작은 창

macOS 로컬 터미널에서는 앱을 열거나 포커스를 되찾을 때 시스템의 ASCII 입력 소스로 전환합니다. 종료하거나 AWS 로그인으로 넘어갈 때 선택했던 ASCII 입력 소스가 여전히 활성 상태이면 이전 입력 소스를 복원합니다. SSH·CI 세션에서는 자동 전환하지 않습니다. 검색과 편집에는 ASCII 영문, 숫자, 기호와 공백을 입력할 수 있습니다. 입력이 되지 않으면 직접 ASCII 입력 소스로 바꿔 봅니다.

색상이 없다면 `NO_COLOR` 설정을 확인합니다. awsctl은 이 설정을 따르며, 색상이 없어도 상태 문구로 구분할 수 있습니다.

좁은 화면에서는 인증 유형보다 계정 ID와 상태를 우선 표시합니다. 더 좁아지면 상세 영역에서 계정을 확인하거나 터미널을 넓힙니다. 긴 목록은 `↑` / `↓`로 이동하고 `Home` / `End`로 첫 행·마지막 행을 선택합니다. 화면에 다 담기지 않는 목록은 세로 스크롤바로 현재 위치를 표시합니다.

관련 문서: [설치](../getting-started/installation.ko.md) · [프로필 관리](profiles.ko.md) · [인증과 상태](authentication-status.ko.md)
