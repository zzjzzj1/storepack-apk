#!/system/bin/sh
set -eu
root=$1
jobs=$2
trace_prefix=$3
cd "$root"
tracepid=
trap 'test -z "$tracepid" || kill -INT "$tracepid" 2>/dev/null || :' EXIT
tab=$(printf '\t')
# Each jobs.tsv record gives the two-digit sample ID, installed reference APK
# path, output size in bytes, and the rotation offset used in the timing pass.
while IFS="$tab" read -r id ref expected offset; do
    case_dir="$root/app-$id"
    test ! -f "$case_dir/resource.ok" || continue
    test -r "$ref" && test "$(stat -c %s "$ref")" = "$expected"
    trace="/data/misc/perfetto-traces/$trace_prefix-$id.pftrace"
    printf 'START %s %s\n' "$id" "$(date -Iseconds)"
    # Feed the config through stdin. The Android Perfetto consumer writes in
    # its system-provided trace directory until the capture has closed.
    tracepid=$(cat "$root/resource-trace.pbtxt" | perfetto --background-wait --txt -c - -o "$trace")
    case "$tracepid" in ''|*[!0-9]*) echo 'Invalid Perfetto PID' >&2; exit 1;; esac
    rc=0
    sh "$root/run-app.sh" "$case_dir" "$ref" "$expected" "$offset" ./profile-bench > "$case_dir/resource.log" 2>&1 || rc=$?
    kill -INT "$tracepid"
    for n in $(seq 1 200); do
        test ! -e "/proc/$tracepid" && break
        sleep .1
    done
    test ! -e "/proc/$tracepid"
    tracepid=
    test -s "$trace"
    mv "$trace" "$case_dir/sched.pftrace"
    if test "$rc" -ne 0; then tail -6 "$case_dir/resource.log" >&2; exit "$rc"; fi
    test "$(tail -1 "$case_dir/resource.log")" = complete
    printf 'ok\n' > "$case_dir/resource.ok"
    printf 'DONE %s %s\n' "$id" "$(date -Iseconds)"
done < "$jobs"
echo complete
