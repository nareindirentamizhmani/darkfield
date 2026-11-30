#!/bin/zsh
# guard.sh MAX_MB MAX_SECS cmd [args...]
# Runs cmd and kills it (and every process it started, e.g. cargo's test binaries) if their combined
# resident memory exceeds MAX_MB or the run exceeds MAX_SECS. macOS has no `timeout` and ignores
# `ulimit -v`, so this is the only reliable limit. Exit: the command's own code, 137 on a kill.
# Example: scripts/guard.sh 4000 600 cargo test --release
set -u
max_kb=$(( $1 * 1024 )); max_s=$2; shift 2
"$@" &
root=$!
tree() { local p=$1; echo $p; for c in $(pgrep -P $p 2>/dev/null); do tree $c; done; }
start=$SECONDS
while kill -0 $root 2>/dev/null; do
  pids=($(tree $root))
  kb=$(ps -o rss= -p ${(j:,:)pids} 2>/dev/null | awk '{s+=$1} END {print s+0}')
  why=""
  (( kb > max_kb )) && why="memory $(( kb / 1024 )) MB > $(( max_kb / 1024 )) MB"
  (( SECONDS - start > max_s )) && why="time $(( SECONDS - start )) s > ${max_s} s"
  if [[ -n $why ]]; then
    echo "guard.sh: KILLED ($why): $*" >&2
    for p in ${(Oa)pids}; do kill -9 $p 2>/dev/null; done
    wait $root 2>/dev/null
    exit 137
  fi
  sleep 0.25
done
wait $root
