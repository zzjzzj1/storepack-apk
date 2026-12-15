#!/system/bin/sh
# Run in a dedicated directory containing the test driver, three inputs and trials.csv.
set -eu
umask 077
cd "$1"
device=$2
case_id=$3
case "$device" in redmi|oneplus) ;; *) exit 2 ;; esac
case "$case_id" in ''|*[!0-9]*) exit 2 ;; esac
for name in zstd.apk storepack.apk refresh.tmp; do
    if test -e "$name" || test -L "$name"; then
        echo "Output already exists: $name" >&2
        exit 3
    fi
done

size=$(stat -c %s base.apk)
./sync-inputs base.apk base.apk.zst store.apkr
order=$(mktemp "$PWD/order.XXXXXXXX")
trap 'rm -f "$order"' EXIT
# Each line selects one cache mode and three method names in the recorded order.
awk -F, -v d="$device" -v id="$case_id" '
    $1 == d && $2 == id {
        if ($5 != n % 3 + 1 || $3 != int(n / 6) + 1) exit 1
        if ($5 == 1) cache = $4
        if ($4 != cache || $4 !~ /^(cold|warm)$/ || $6 !~ /^(zstd|file|stream)$/) exit 1
        method[$5] = $6
        if ($5 == 3) {
            if (method[1] == method[2] || method[2] == method[3] || method[1] == method[3]) exit 1
            print cache, method[1], method[2], method[3]
        }
        n++
    }
    END {if (n != 36) exit 1}
' trials.csv > "$order"
while read -r cache a b c; do
    sh round.sh "$size" "$cache" "$a" "$b" "$c"
done < "$order"
