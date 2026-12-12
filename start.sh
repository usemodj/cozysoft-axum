#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
root=$PWD
mkdir -p target
umask 077
exec 9>target/cozysoft-server.lock
flock -x 9

pid_file=target/cozysoft-server.pid
log_file=target/cozysoft-server.log

process_start_time() {
    local stat
    [[ -r /proc/$1/stat ]] || return 1
    IFS= read -r stat < "/proc/$1/stat" || return 1
    stat=${stat##*) }
    set -- $stat
    [[ $# -ge 20 && $1 != Z ]] || return 1
    printf '%s\n' "${20}"
}

if [[ -f $pid_file ]]; then
    read -r pid started < "$pid_file" || true
    if [[ ${pid:-} =~ ^[1-9][0-9]*$ && ${started:-} =~ ^[0-9]+$ ]] &&
        [[ $(process_start_time "$pid" || true) == "$started" ]]; then
        echo "서버가 이미 실행 중입니다. PID: $pid"
        exit 1
    fi
    rm -- "$pid_file"
fi

cargo build --release --target-dir "$root/target"
nohup "$root/target/release/cozysoft-axum" </dev/null >>"$log_file" 2>&1 9>&- &
pid=$!
started=$(process_start_time "$pid") || {
    echo "서버를 시작하지 못했습니다. 로그를 확인하세요: $root/$log_file" >&2
    exit 1
}
if ! printf '%s %s\n' "$pid" "$started" > "$pid_file"; then
    kill -TERM "$pid"
    echo "PID 파일을 저장하지 못해 서버를 종료했습니다." >&2
    exit 1
fi

sleep 1
if [[ $(process_start_time "$pid" || true) != "$started" ]]; then
    rm -- "$pid_file"
    echo "서버가 시작 직후 종료되었습니다. 로그를 확인하세요: $root/$log_file" >&2
    exit 1
fi

echo "서버 프로세스를 시작했습니다. PID: $pid"
echo "로그: $root/$log_file"
