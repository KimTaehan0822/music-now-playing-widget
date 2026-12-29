# Rust로 다시 만들기 구현 계획

> 실행 방식: 사용자 지시로 이 세션에서 바로 구현한다(superpowers:executing-plans).

**목표:** 같은 기능의 위젯을 Rust로 만들어 exe를 3~4MB로 줄이고, 자원 사용량을 C# 버전과 비교한다.
**설계:** `docs/superpowers/specs/2026-12-29-rust-rewrite-design.md`
**구조:** `crates/music-now-playing`(곡 감지) + 맨 위 프로그램(웹 서버·설정·트레이). 일반 스레드만 사용.
**라이브러리:** `windows`, `serde`, `serde_json`, 빌드용 `winresource`

## 공통 조건
- `wwwroot`, `app.ico`는 한 글자도 바꾸지 않는다.
- C 런타임은 exe에 포함(`+crt-static`). exe가 5MB를 넘으면 원인을 찾는다.
- 켜져 있는 v0.3.1과 OBS는 건드리지 않는다. 실행 확인은 `MNPW_DATA_DIR`과 다른 포트로 한다.
- 기존 C# 테스트의 검사 항목을 같은 이름 뜻으로 모두 옮긴다.

## 놓치기 쉬운 경우 (해당 작업에 테스트 추가)
1. 한글 사용자 폴더 → OBS 주소가 `%EA..`로 올바르게 바뀐다. (작업 2)
2. 요청이 조각나서 도착 → 정상 처리한다. (작업 3)
3. `Host`가 `localhost:<포트>`가 아님 → 400. (작업 3)
4. 읽지 않는 화면이 있어도 다른 화면은 계속 받는다. (작업 3)
5. OBS가 연결된 채 `다시 시작` → 새 프로그램이 포트를 다시 연다. (작업 4)

## 작업 1: 곡 감지 라이브러리
**파일:** `Cargo.toml`, `.cargo/config.toml`, `crates/music-now-playing/{Cargo.toml,README.md,examples/print.rs,src/*.rs}`
**내놓는 것:**
- `NowPlaying`(camelCase JSON, `Default`가 빈 값), `Palette { background, accent, text }`, `AlbumArt { bytes, content_type, version, palette }`
- `TitleProgram { name, artist_first }`, `enum Event { Song(NowPlaying), AppSeen(String) }`
- `Watcher::start(is_enabled, on_event) -> Result<Watcher>`, `current()`, `art()`, `refresh()`, `set_title_programs(Vec<TitleProgram>)`
- `running_programs() -> Vec<String>`, `names::matches(program, app_id) -> bool`, `hash8(parts) -> String`
- [ ] 이름 비교, 제목 해석, 침묵 3초, 소리 판단, 곡 고르기, 색 추출 테스트를 옮기고 구현
- [ ] `cargo test -p music-now-playing` 통과, 예제로 실제 곡 출력
- [ ] 커밋

## 작업 2: 설정, 자동 실행, 위젯 파일
**파일:** `src/settings.rs`, `src/startup.rs`, `src/widget_files.rs`, `src/assets.rs`
**내놓는 것:** `Settings`, `SettingsHost::{open, get, merge, remember, apps, on_change}`, `migrate`, `StartupEntry::{new, is_enabled, set, repair}`, `widget_files::{build, config_js, extract, file_url}`
- [ ] 기존 테스트 + 문자열 포트, 저장 실패 테스트를 옮기고 구현
- [ ] `cargo test` 통과, 커밋

## 작업 3: 웹 서버
**파일:** `src/http.rs`
**내놓는 것:** `Server::start(port, Routes) -> io::Result<Server>`, `Server::send(event, json)`
- [ ] 기존 테스트 + 위 2·3·4번, 16KB 머리글, 1MB 본문 테스트
- [ ] 전용 점유(`SO_EXCLUSIVEADDRUSE`)로 포트 충돌 감지, `::1`은 IPv6가 꺼진 PC에서만 생략
- [ ] `cargo test` 통과, 커밋

## 작업 4: 트레이와 시작 과정
**파일:** `src/tray.rs`, `src/main.rs`, `src/lang.rs`, `build.rs`
- [ ] 메뉴 4개, 더블클릭, 복사 알림, 탐색기 재시작 대응, 중복 실행 방지, 포트 충돌 안내
- [ ] 별도 설정 폴더로 실행해 위 5번 확인, 커밋

## 작업 5: C# 버전과 비교
- [ ] 두 버전을 각각 다른 포트로 켜고 같은 요청의 응답 비교, 같은 이미지의 색 비교
- [ ] 같은 조건에서 exe·zip 크기, 전용 메모리, 작업 메모리, CPU 시간, 스레드·핸들 수 비교(대기, 재생, 창 제목 방식)

## 작업 6: 마무리
- [ ] `scripts/package.ps1`, `licenses`, README 3개의 라이선스 부분 갱신
- [ ] 실제 OBS 확인까지 끝난 뒤 C# 코드 삭제(사용자 확인 후)
