#!/system/bin/sh
# Run a precomputed balanced schedule on the phone. Each row is
# round, position, cache state, method; output is line buffered by each child.
set -eu
root=$1
app=$2
reference=$3
expected=$4
trace=$5
cd "$app"
export LD_LIBRARY_PATH="$root/lib05"
test "$(stat -c %s "$reference")" = "$expected"
"$root/sync-inputs" zstd.wire sp04.wire sp05.wire
thermal_status() {
    dumpsys thermalservice | grep -m1 'Thermal Status:' | awk '{print $3}'
}
snapshot() {
    temp=$(dumpsys battery | awk '/temperature:/ {print $2; exit}')
    thermal=$(thermal_status)
    printf 'state %s %s %s\n' "$1" "$temp" "$thermal"
    test "$thermal" = 0
}
# Wait before starting a capture if the device is already throttling.
while test "$(thermal_status)" != 0; do
    echo cooling
    sleep 5
done
tracepid=
trap 'test -z "$tracepid" || kill -INT "$tracepid" 2>/dev/null || :' EXIT
tracepid=$(cat "$root/resource-trace.pbtxt" | perfetto --background-wait --txt -c - -o "$trace")
case "$tracepid" in ''|*[!0-9]*) exit 2;; esac
last_round=none
while read -r round pos cache method; do
    if test "$round" != "$last_round"; then
        snapshot "$round" || { echo thermal_retry; exit 3; }
        last_round=$round
    fi
    case "$method" in
        sp04) lib=lib04; mode=stream; threads=4; budget=32;;
        sp05) lib=lib05; mode=stream; threads=0; budget=0;;
        zstd) lib=lib05; mode=zstd; threads=1; budget=0;;
        *) exit 2;;
    esac
    export LD_LIBRARY_PATH="$root/$lib"
    echo "trial $round $pos $cache $method"
    "$root/bench" cache "$cache" "$method.wire"
    "$root/bench" "$mode" "$method.wire" out.apk "$threads" "$expected" "$budget"
    if ! cmp -s "$reference" out.apk; then
        echo "ERROR: APK byte comparison failed for $method in round $round"
        exit 1
    fi
    rm out.apk
    echo verified
done < plan.tsv
snapshot end || { echo thermal_retry; exit 3; }
kill -INT "$tracepid"
for i in $(seq 1 200); do test -e "/proc/$tracepid" || break; sleep .1; done
test ! -e "/proc/$tracepid"
tracepid=
test -s "$trace"
echo complete
