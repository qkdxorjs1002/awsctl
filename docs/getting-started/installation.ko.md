# 설치

[문서 홈](../README.ko.md) · [English](installation.md)

## 필수 환경

- 현재 릴리스 플랫폼인 macOS Apple Silicon(arm64).
- 아래 설치 방법에 필요한 터미널과 Homebrew.
- 인증·STS 조회에 필요한 AWS CLI v2. `PATH`에서 실행할 수 있어야 하며 Console 로그인에는 v2.32.0 이상이 필요합니다.

AWS CLI는 [AWS 설치 가이드](https://docs.aws.amazon.com/cli/latest/userguide/getting-started-install.html)에 따라 설치하세요. Console 인증 방식은 [AWS Console 로그인 가이드](https://docs.aws.amazon.com/cli/latest/userguide/cli-configure-sign-in.html)를 참고하세요.

환경을 확인합니다.

```sh
uname -m
aws --version
```

Apple Silicon에서는 `uname -m` 결과가 `arm64`여야 합니다.

## Homebrew로 설치

```sh
brew install qkdxorjs1002/tap/awsctl
awsctl --version
```

Homebrew에서 Formula 신뢰를 요청하면 아래 명령을 실행한 뒤 설치를 다시 시도합니다.

```sh
brew trust --formula qkdxorjs1002/tap/awsctl
```

## 업데이트와 제거

```sh
brew update
brew upgrade qkdxorjs1002/tap/awsctl
awsctl --version
```

Homebrew 패키지를 제거하려면 다음 명령을 실행합니다.

```sh
brew uninstall awsctl
```

배포 파일은 [GitHub Releases](https://github.com/qkdxorjs1002/awsctl/releases)에서 확인할 수 있습니다. 빌드와 배포 절차는 [개발·릴리스 가이드](../development/contributing.ko.md)에 있습니다.

## 확인하고 시작하기

```sh
awsctl --help
awsctl
```

[빠른 시작](quickstart.ko.md)에서 프로필 검색과 인증 흐름을 확인하세요.

## 표시 언어와 입력

macOS에서는 **시스템 설정 > 일반 > 언어 및 지역**의 선호 언어 목록을 읽고, 위에서부터 처음 만나는 지원 언어인 한국어 또는 영어를 선택합니다. 지원하지 않는 언어는 건너뜁니다. 두 언어가 모두 없거나 시스템 언어 확인에 실패하면 영어를 사용합니다. `LANG`, `LC_ALL`, `LC_MESSAGES`는 macOS의 선호 언어를 덮어쓰지 않습니다.

언어는 실행할 때 한 번 선택합니다. 선호 언어를 바꿨다면 awsctl을 종료하고 다시 실행합니다. AWS CLI 출력, 운영체제 오류 원문, 사용자가 지정한 프로필 이름은 외부 데이터이므로 원래 언어로 남을 수 있습니다.

화면 언어와 키보드 입력 소스는 별개입니다. 어떤 화면 언어에서든 검색과 텍스트 편집에는 ASCII 영문, 숫자, 기호와 공백을 입력할 수 있습니다. 기존 macOS 입력 소스 전환·복원 동작은 [문제 해결](../guides/troubleshooting.ko.md#입력-색상과-작은-창)을 참고하세요.

## 관련 문서

[빠른 시작](quickstart.ko.md) · [프로필 설정](../guides/profiles.ko.md) · [문제 해결](../guides/troubleshooting.ko.md)
