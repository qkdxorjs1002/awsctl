# EC2 접속

[문서 홈](../README.ko.md) · [English](ec2-access.md)

## 인스턴스 찾기와 셸 접속

1. 프로필을 선택하고 `i`를 누릅니다. 프로필에 리전이 설정돼 있으면 해당 리전을 사용하고, 없으면 입력을 요청합니다. EC2 화면 상단에서 프로필, AWS 계정 ID, 리전을 확인할 수 있습니다.
2. `g`로 리전을 변경하고, `r`로 새로고침하고, `/`로 인스턴스 이름이나 ID를 검색합니다. SSM 상태를 조회하지 못하면 EC2 목록은 그대로 표시하고 SSM 상태는 **미확인**으로 표시합니다.
3. 인스턴스를 선택하고 `Enter`를 누릅니다. `←` / `→`로 SSM 또는 SSH를 선택합니다. SSH는 호스트, `사용자@호스트`, SSH 설정에 등록한 별칭을 입력할 수 있습니다. `Enter`로 접속하면 현재 터미널에서 셸이 열립니다. 셸에서 `exit`를 실행하면 이전 EC2 화면으로 돌아옵니다.

## 백그라운드 포트 포워딩

인스턴스를 선택하고 `f`를 누른 뒤 연결 방식을 선택합니다. `Tab`으로 입력 항목 사이를 이동합니다.

| 방식 | 연결 대상 |
| --- | --- |
| **SSM · 인스턴스 포트** | 선택한 인스턴스의 포트 |
| **SSM · 원격 호스트** | 선택한 인스턴스에서 접근 가능한 호스트나 IP의 포트 |
| **SSH** | 입력한 SSH 접속 주소에서 접근 가능한 호스트나 IP의 포트. SSH 서버 자체의 루프백에서 실행 중인 서비스에 연결할 때는 원격 호스트에 `127.0.0.1`을 입력합니다. |

로컬 포트와 원격 포트를 입력한 뒤 `Enter`를 눌러 경로를 확인합니다. `Enter`를 한 번 더 누르면 연결을 시작하고, `Esc`를 누르면 입력 화면으로 돌아갑니다. 로컬 접속 주소는 루프백으로 제한됩니다. SSH로 연결한 터널은 로컬 클라이언트에서 `127.0.0.1:<포트>`로 접속합니다.

프로필 목록이나 EC2 목록에서 `t`를 누르면 전체 터널을 확인할 수 있습니다. 터널마다 독립적으로 연결되므로 연결 중에도 다른 터널을 시작하거나, 프로필을 전환하거나, 셸을 열 수 있습니다. **열림**은 로컬 포트가 준비된 상태입니다. 대상 서비스 응답은 해당 서비스의 클라이언트로 확인하세요. `Enter`로 상세 정보를 열고 `x`로 선택한 터널을 닫습니다.

`q`를 눌러 종료합니다. 활성 터널이 있으면 닫힐 개수가 표시되며 기본 선택은 **취소**입니다. **종료**를 선택하면 연결 중인 터널까지 모두 닫습니다. 로컬 터널을 닫은 후 AWS의 SSM 세션 종료 여부를 확인할 수 없으면 awsctl이 알려 줍니다.

## 필요 환경

- **인스턴스 조회**에는 AWS CLI v2와 해당 계정의 인증 정보가 필요합니다. 인스턴스 목록에는 `ec2:DescribeInstances`, SSM 상태 조회에는 `ssm:DescribeInstanceInformation` 권한을 사용합니다. [AWS CLI SSM 레퍼런스](https://docs.aws.amazon.com/cli/latest/reference/ssm/describe-instance-information.html)
- **SSM 접속**에는 로컬 Session Manager 플러그인이 필요합니다. 대상 인스턴스는 Systems Manager 관리 대상으로 등록돼 있어야 합니다. 프로필에는 대상 인스턴스와 사용하는 세션 문서에 대한 `ssm:StartSession` 권한, 해당 세션에 대한 `ssm:TerminateSession` 권한이 필요합니다. 인스턴스 포트 포워딩은 SSM Agent 2.3.672.0 이상, 원격 호스트 포워딩은 3.1.1374.0 이상이 필요합니다. 인스턴스에서도 해당 원격 호스트에 접근할 수 있어야 합니다. [Session Manager 사전 요구 사항](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-prerequisites.html) · [세션 시작](https://docs.aws.amazon.com/systems-manager/latest/userguide/session-manager-working-with-sessions-start.html)
- **SSH 접속**에는 OpenSSH와 대상에 접근할 수 있는 네트워크 경로가 필요합니다. 백그라운드 터널은 대상에 직접 접속하며, `known_hosts`에 등록한 호스트 키와 대화형 입력 없이 완료할 수 있는 인증을 사용합니다. 예를 들어 키를 `ssh-agent`에 등록해 둘 수 있습니다. 대화형 셸은 점프 호스트를 포함한 기존 OpenSSH 설정을 사용합니다. [OpenSSH 클라이언트 설정](https://man.openbsd.org/ssh_config)
