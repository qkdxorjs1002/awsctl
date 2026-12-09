# awsctl

**AWS CLI 프로필을 찾고, 인증 상태를 확인하고, 로컬 설정을 관리하세요.**

awsctl은 프로필 검색, 인증 상태 확인, 프로필 편집을 한 터미널 화면에서 제공하는 도구입니다.

![예시 프로필을 보여 주는 awsctl 터미널 화면](docs/assets/awsctl-overview.png)

*합성 프로필로 렌더링한 화면 예시이며 실제 사용자 세션·계정이 아닙니다.*

[English](README.md) · **한국어**

[![릴리스](https://img.shields.io/github/v/release/qkdxorjs1002/awsctl)](https://github.com/qkdxorjs1002/awsctl/releases) [![CI](https://github.com/qkdxorjs1002/awsctl/actions/workflows/ci.yml/badge.svg)](https://github.com/qkdxorjs1002/awsctl/actions/workflows/ci.yml) [![플랫폼: macOS Apple Silicon](https://img.shields.io/badge/platform-macOS%20Apple%20Silicon-blue)](docs/getting-started/installation.ko.md)

[빠른 시작](#빠른-시작) · [설치](#설치) · [문서](docs/README.ko.md)

## 왜 awsctl인가요?

- **원하는 프로필을 찾습니다.** 프로필 이름이나 AWS 계정 ID로 검색하고 선택한 프로필의 상세 정보를 확인합니다.
- **인증 상태를 확인합니다.** SSO·Console 로그인, STS 인증 주체 조회, 개별·전체 상태 갱신을 제공합니다.
- **로컬 설정을 관리합니다.** 프로필을 추가·편집하고 삭제 전 확인창에서 대상을 확인합니다. config 백업과 키의 무백업 삭제는 [프로필 설정](docs/guides/profiles.ko.md)에서 설명합니다.
- **작업 중에도 상태를 살펴봅니다.** 캐시된 결과를 먼저 보여 주고 백그라운드 조회와 진행 표시를 제공합니다.
- **EC2에 접속합니다.** 현재 터미널에서 SSM·SSH 셸을 열고 백그라운드 포트 포워딩을 관리할 수 있습니다. [EC2 접속](docs/guides/ec2-access.ko.md)

## 설치

현재 릴리스는 **macOS Apple Silicon(arm64)**용입니다. Homebrew로 설치합니다.

```sh
brew install qkdxorjs1002/tap/awsctl
awsctl --version
```

인증과 STS 조회에는 `PATH`에 설치된 AWS CLI v2가 필요합니다. Console 로그인에는 v2.32.0 이상이 필요합니다. 필수 환경, Formula 신뢰, 업데이트는 [설치 가이드](docs/getting-started/installation.ko.md)를 참고하세요.

<a id="사용"></a>

## 빠른 시작

```sh
awsctl
```

1. `/`로 이름이나 계정 ID를 검색하고 `Enter`로 목록에 돌아옵니다.
2. `↑` / `↓`로 프로필을 선택합니다. `Enter`를 누르면 SSO·Console 프로필은 로그인하고, 그 외 유형은 STS에서 인증 주체를 확인합니다.
3. `r`로 선택한 프로필, `R`로 전체 프로필의 상태를 갱신합니다. `q`로 종료합니다.

macOS의 선호 언어에 따라 한국어 또는 영어 화면을 자동으로 선택합니다. 검색과 편집에는 ASCII 문자를 입력할 수 있습니다. 선택한 행은 단축키의 적용 대상이며, 선택해도 셸의 `AWS_PROFILE`은 설정되지 않습니다. 전체 단축키와 첫 인증 흐름은 [빠른 시작 가이드](docs/getting-started/quickstart.ko.md)를 참고하세요.

## 문서

[문서 홈](docs/README.ko.md)에서 목적에 맞는 페이지를 찾거나 아래 가이드로 이동하세요.

- [프로필 설정](docs/guides/profiles.ko.md) — 파일, 편집, 백업, 삭제.
- [인증과 상태](docs/guides/authentication-status.ko.md) — 로그인, STS, 갱신, 캐시.
- [EC2 접속](docs/guides/ec2-access.ko.md) — SSM·SSH 셸, 로컬 포트 포워딩, 터널 종료.
- [문제 해결](docs/guides/troubleshooting.ko.md) — 터미널 화면, 입력, 인증 문제.

## 빌드와 릴리스

빌드 명령, 검증, 배포 절차는 [개발·릴리스 가이드](docs/development/contributing.ko.md)를 참고하세요.
