#!/system/bin/sh
# Replay the recorded method order for one device, app, input and mode.
# Place the matching base.apk, store.apkr, base.apk.zst and driver in a fresh directory.
set -eu
umask 077
if [ "$#" -ne 5 ]; then
    echo "Usage: sh run-app.sh DIR DEVICE ID VARIANT MODE" >&2
    exit 2
fi
cd "$1"
device=$2
app=$3
variant=$4
mode=$5
case "$device" in redmi|vivo|oneplus) ;; *) exit 2 ;; esac
case "$app" in ''|*[!0-9]*) exit 2 ;; esac
case "$variant/$mode" in
    original/o1|original/o2|original/o3|stored/o2|stored/o3) ;;
    *) exit 2 ;;
esac
for name in zstd.apk storepack.apk refresh.tmp; do
    if test -e "$name" || test -L "$name"; then
        echo "Output already exists: $name" >&2
        exit 3
    fi
done
order=$(mktemp "$PWD/order.XXXXXXXX")
trap 'rm -f "$order"' EXIT
# The first nine columns in trials.csv contain no quoted commas.
awk -F, -v d="$device" -v id="$app" -v v="$variant" -v m="$mode" '
    NR == 1 && ($1 != "device" || $2 != "id" || $4 != "variant" || $5 != "mode" ||
                $6 != "round" || $7 != "cache" || $8 != "order" || $9 != "method") { exit 1 }
    $1 == d && $2 == id && $4 == v && $5 == m {
        if ($6 != int(n / 3) + 1 || $7 != "warm" || $8 != n % 3 + 1) exit 1
        if ($9 !~ /^(zstd|file|stream)$/) exit 1
        method[$8] = $9
        if ($8 == 3) {
            if (method[1] == method[2] || method[2] == method[3] || method[1] == method[3]) exit 1
            if (++seen[method[1],method[2],method[3]] != 1) exit 1
            print method[1], method[2], method[3]
        }
        n++
    }
    END { if (n != 18) exit 1 }
' trials.csv > "$order"
./sync-inputs base.apk base.apk.zst store.apkr
size=$(stat -c %s base.apk)
while read -r a b c; do
    sh round.sh "$size" warm "$a" "$b" "$c"
done < "$order"
