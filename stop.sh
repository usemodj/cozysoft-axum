#!/usr/bin/env bash
set -euo pipefail

cd -- "$(dirname -- "${BASH_SOURCE[0]}")"
mkdir -p target
umask 077
exec 9>target/cozysoft-server.lock
flock -x 9

pid_file=target/cozysoft-server.pid

process_start_time() {
    local stat
    [[ -r /proc/$1/stat ]] || return 1
    IFS= read -r stat < "/proc/$1/stat" || return 1
    stat=${stat##*) }
    set -- $stat
    [[ $# -ge 20 && $1 != Z ]] || return 1
    printf '%s\n' "${20}"
}

if [[ ! -f $pid_file ]]; then
    echo "스크립트로 실행한 서버가 없습니다."
    exit 0
fi

read -r pid started < "$pid_file" || true
if [[ ! ${pid:-} =~ ^[1-9][0-9]*$ || ! ${started:-} =~ ^[0-9]+$ ]] ||
    [[ $(process_start_time "$pid" || true) != "$started" ]]; then
    rm -- "$pid_file"
    echo "실행 중인 서버가 없어 오래된 PID 파일을 삭제했습니다."
    exit 0
fi

kill -TERM "$pid"
for ((i = 0; i < 10; i++)); do
    if [[ $(process_start_time "$pid" || true) != "$started" ]]; then
        rm -- "$pid_file"
        echo "서버를 정지했습니다."
        exit 0
    fi
    sleep 1
done
if [[ $(process_start_time "$pid" || true) != "$started" ]]; then
    rm -- "$pid_file"
    echo "서버를 정지했습니다."
    exit 0
fi

echo "서버가 10초 이내에 종료되지 않았습니다. PID: $pid" >&2
exit 1
