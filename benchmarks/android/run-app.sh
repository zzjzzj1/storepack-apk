#!/system/bin/sh
# Repeat the recorded order for one app. Each variant has its own inputs and driver.
set -eu
umask 077
cd "$1"
device=$2
case_id=$3
case "$device" in vivo|oneplus) ;; *) exit 2 ;; esac
case "$case_id" in ''|*[!0-9]*) exit 2 ;; esac
for dir in original stored; do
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
awk -F, -v d="$device" -v id="$case_id" '
    $1 == d && $2 == id {
        if ($5 != n % 3 + 1 || $7 !~ /^(original|stored)$/) exit 1
        if ($5 == 1) { cache = $4; variant = $7 }
        if ($3 != int(count[$7] / 6) + 1 || $7 != variant || $4 != cache) exit 1
        if ($4 !~ /^(cold|warm)$/ || $6 !~ /^(zstd|file|stream)$/) exit 1
        method[$5] = $6
        if ($5 == 3) {
            if (method[1] == method[2] || method[2] == method[3] || method[1] == method[3]) exit 1
            print variant, cache, method[1], method[2], method[3]
        }
        count[$7]++
        n++
    }
    END {if (n != 72 || count["original"] != 36 || count["stored"] != 36) exit 1}
' trials.csv > "$order"
while read -r variant cache a b c; do
    (cd "$variant" && sh round.sh "$(stat -c %s base.apk)" "$cache" "$a" "$b" "$c")
done < "$order"
