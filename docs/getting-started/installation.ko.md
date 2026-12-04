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

현재 화면은 한국어입니다. 검색과 텍스트 편집에는 영문, 숫자, ASCII 기호와 공백을 입력할 수 있습니다. [빠른 시작](quickstart.ko.md)에서 프로필 검색과 인증 흐름을 확인하세요.

## 관련 문서

[빠른 시작](quickstart.ko.md) · [프로필 설정](../guides/profiles.ko.md) · [문제 해결](../guides/troubleshooting.ko.md)
