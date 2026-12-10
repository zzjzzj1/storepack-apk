#!/system/bin/sh
set -eu

root=$1
reference=$2
expected=$3
offset=$4
decoder=${5:-./phone-bench}
cd "$root"
export LD_LIBRARY_PATH="$root"
test -r "$reference"
test "$(stat -c %s "$reference")" = "$expected"
test ! -e restored.apk
./sync-inputs v4.apkr base.apk.zst

snapshot() {
    printf 'state round=%s ' "$1"
    dumpsys battery | grep 'temperature:' | tr -d '\n'
    printf ' '
    dumpsys thermalservice | grep 'Thermal Status' | head -1
}

printf 'environment arch=%s ref_bytes=%s fs=%s\n' "$(uname -m)" "$expected" "$(stat -f -c %T .)"
snapshot start
for round in 0 1 2 3 4 5 6; do
    for step in 0 1 2 3; do
        case $(( (round + step + offset) % 4 )) in
            0) cache=warm; mode=v4; threads=4; wire=v4.apkr;;
            1) cache=cold; mode=zstd; threads=1; wire=base.apk.zst;;
            2) cache=warm; mode=zstd; threads=1; wire=base.apk.zst;;
            3) cache=cold; mode=v4; threads=4; wire=v4.apkr;;
        esac
        printf 'trial %d %s %s %d\n' "$round" "$cache" "$mode" "$threads"
        ./phone-bench cache "$cache" "$wire"
        "$decoder" "$mode" "$wire" restored.apk "$threads" "$expected"
        if ! cmp -s "$reference" restored.apk; then
            echo 'ERROR: output differs from installed APK' >&2
            exit 1
        fi
        printf 'verified\n'
        rm restored.apk
        sleep 0.5
    done
done
snapshot end
printf 'complete\n'
