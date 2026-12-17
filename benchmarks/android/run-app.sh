#!/system/bin/sh
# Repeat the recorded order for one app. Each variant has its own inputs and driver.
set -eu
umask 077
cd "$1"
device=$2
case_id=$3
case "$device" in redmi|vivo|oneplus) ;; *) exit 2 ;; esac
case "$case_id" in ''|*[!0-9]*) exit 2 ;; esac
# The working directory contains the selected mode's trials.csv and store.apkr files.
mode=${4:-o2}
case "$mode" in
    o1) variants=original ;;
    o2) variants="original stored" ;;
    *) exit 2 ;;
esac
for dir in $variants; do
    for name in zstd.apk storepack.apk refresh.tmp; do
        if test -e "$dir/$name" || test -L "$dir/$name"; then
            echo "Output already exists: $dir/$name" >&2
            exit 3
        fi
    done
    (cd "$dir" && ./sync-inputs base.apk base.apk.zst store.apkr)
done
order=$(mktemp "$PWD/order.XXXXXXXX")
trap 'rm -f "$order"' EXIT
# The first seven columns contain no quoted commas.
awk -F, -v d="$device" -v id="$case_id" -v mode="$mode" '
    NR == 1 && ((mode == "o2" && $7 != "variant") || (mode == "o1" && $7 != "threads")) { exit 1 }
    $1 == d && $2 == id {
        input = mode == "o1" ? "original" : $7
        if ($5 != n % 3 + 1 || input !~ /^(original|stored)$/) exit 1
        if ($5 == 1) { cache = $4; variant = input }
        if ($3 != int(count[input] / 6) + 1 || input != variant || $4 != cache) exit 1
        if ($4 !~ /^(cold|warm)$/ || $6 !~ /^(zstd|file|stream)$/) exit 1
        method[$5] = $6
        if ($5 == 3) {
            if (method[1] == method[2] || method[2] == method[3] || method[1] == method[3]) exit 1
            print variant, cache, method[1], method[2], method[3]
        }
        count[input]++
        n++
    }
    END {
        if (count["original"] != 36 || count["stored"] != (mode == "o1" ? 0 : 36)) exit 1
    }
' trials.csv > "$order"
while read -r variant cache a b c; do
    (cd "$variant" && sh round.sh "$(stat -c %s base.apk)" "$cache" "$a" "$b" "$c")
done < "$order"
