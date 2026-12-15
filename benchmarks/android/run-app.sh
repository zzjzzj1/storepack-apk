#!/system/bin/sh
# Replay the published pair order for one device and case. The work directory
# must contain trials.csv, base.apk, base.apk.zst, store.apkr and the binaries.
set -eu
umask 077
cd "$1"
export LD_LIBRARY_PATH="$PWD"
device=$2
case_id=$3
test -f base.apk
size=$(stat -c %s base.apk)
./sync-inputs base.apk.zst store.apkr
job=$(mktemp -d "$PWD/measure.XXXXXXXX")
trap 'rm -f "$job/order" "$job/out.apk"; rmdir "$job"' EXIT
awk -F, -v d="$device" -v id="$case_id" '
    $1 == d && $2 == id {print $3, $4, $5; n++}
    END {if (n != 28) exit 1}
' trials.csv > "$job/order"

while read -r round cache method; do
    case "$method" in
        zstd) wire=base.apk.zst; mode=zstd; threads=1; budget=0;;
        storepack) wire=store.apkr; mode=stream; threads=4; budget=40;;
        *) exit 2;;
    esac
    printf 'trial %s %s %s\n' "$round" "$cache" "$method"
    state=$(./phone-bench cache "$cache" "$wire")
    printf '%s\n' "$state"
    resident=$(printf '%s' "$state" | sed -n 's/.*"resident_pages":\([0-9]*\).*/\1/p')
    total=$(printf '%s' "$state" | sed -n 's/.*"total_pages":\([0-9]*\).*/\1/p')
    test "$total" -gt 0
    case "$cache" in
        cold) test "$resident" -eq 0;;
        warm) test "$resident" -eq "$total";;
        *) exit 2;;
    esac
    ./phone-bench "$mode" "$wire" "$job/out.apk" "$threads" "$size" "$budget"
    cmp -s base.apk "$job/out.apk" || { echo "APK mismatch" >&2; exit 1; }
    rm "$job/out.apk"
    echo verified
done < "$job/order"
